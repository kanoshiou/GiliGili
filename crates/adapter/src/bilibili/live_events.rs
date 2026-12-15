use std::{
    collections::HashSet,
    io::Read,
    num::NonZeroU64,
    str::FromStr,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use app_core::live_events::{
    DanmakuMedal, DanmakuReport, DanmakuSender, Events, LiveDanmaku, LiveEvent, LiveEvents, SuperChat,
};
use async_channel::{Receiver, Sender};
use flate2::read::ZlibDecoder;
use futures_util::{SinkExt, StreamExt};
use http::{HeaderValue, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use tokio::{
    net::TcpStream,
    runtime,
    time::{Instant, interval, sleep, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};
use url::Host;

use super::{Api, LIVE_API, LIVE_SITE, RequestError, USER_AGENT, danmaku::picture_url};

const AUTH: u32 = 7;
const AUTH_REPLY: u32 = 8;
const HEARTBEAT: u32 = 2;
const HEARTBEAT_REPLY: u32 = 3;
const NOTIFICATION: u32 = 5;
const HEADER_BYTES: usize = 16;
const MAX_FRAME_BYTES: usize = 1024 * 1024;
const MAX_INFLATED_BYTES: usize = 4 * 1024 * 1024;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(8);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const MIN_RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
impl LiveEvents for Api {
    fn live_events(
        &self,
        room: NonZeroU64,
        user: Option<NonZeroU64>,
        cookie: Option<HeaderValue>,
    ) -> Receiver<Events> {
        let (sender, receiver) = async_channel::bounded(128);
        let stream = EventStream {
            api: self.clone(),
            room,
            user,
            cookie,
            sender: sender.clone(),
        };
        let started = thread::Builder::new()
            .name("bilibili-live-events".into())
            .spawn(move || {
                let Ok(runtime) = runtime::Builder::new_current_thread().enable_all().build() else {
                    let _ = stream.sender.try_send(Err(unavailable_worker()));
                    return;
                };
                runtime.block_on(async {
                    tokio::select! {
                        _ = stream.sender.closed() => {}
                        _ = async { tokio::join!(stream.load_super_chats(), stream.reconnect()) } => {}
                    }
                });
                runtime.shutdown_background();
            });
        if started.is_err() {
            let _ = sender.try_send(Err(unavailable_worker()));
        }
        receiver
    }
}

struct EventStream {
    api: Api,
    room: NonZeroU64,
    user: Option<NonZeroU64>,
    cookie: Option<HeaderValue>,
    sender: Sender<Events>,
}

impl EventStream {
    async fn load_super_chats(&self) {
        let api = self.api.clone();
        let room = self.room.to_string();
        let cookie = self.cookie.clone();
        let list = tokio::task::spawn_blocking(move || {
            api.authenticated_get::<SuperChatList>(
                LIVE_API,
                "/av/v1/SuperChat/getMessageList",
                &format!("{LIVE_SITE}/{room}"),
                &[("room_id", &room)],
                cookie.as_ref(),
            )
        })
        .await;
        let Ok(Ok(list)) = list else { return };
        let now = SystemTime::now();
        for chat in list
            .list
            .into_iter()
            .flatten()
            .filter_map(|chat| super_chat(&chat))
            .filter(|chat| chat.expires_at > now)
        {
            if self.sender.send(Ok(LiveEvent::SuperChat(chat))).await.is_err() {
                break;
            }
        }
    }

    async fn reconnect(&self) {
        let mut delay = MIN_RETRY_DELAY;
        loop {
            let error = match self.connect().await {
                Ok(mut socket) => {
                    delay = MIN_RETRY_DELAY;
                    self.listen(&mut socket).await
                }
                Err(error) => error,
            };
            let permanent = !error.can_retry();
            if self.sender.send(Err(error)).await.is_err() || permanent {
                return;
            }
            sleep(delay).await;
            delay = (delay * 2).min(MAX_RETRY_DELAY);
        }
    }

    async fn connect(&self) -> Result<Socket, RequestError> {
        let api = self.api.clone();
        let room = self.room;
        let cookie = self.cookie.clone();
        let info = tokio::task::spawn_blocking(move || {
            let signed = api.sign_wbi_query(
                [("id", room.to_string()), ("web_location", "444.8".into())],
                cookie.as_ref(),
            )?;
            let query: Vec<_> = signed.iter().map(|(key, value)| (*key, value.as_str())).collect();
            api.authenticated_get::<EventInfo>(
                LIVE_API,
                "/xlive/web-room/v1/index/getDanmuInfo",
                &format!("{LIVE_SITE}/{room}"),
                &query,
                cookie.as_ref(),
            )
        })
        .await
        .map_err(|_| unavailable_worker())??;
        let auth = serde_json::to_vec(&Auth {
            roomid: room,
            uid: self.user.map_or(0, NonZeroU64::get),
            protover: 2,
            platform: "web",
            auth_type: 2,
            key: &info.token,
        })
        .map_err(|_| RequestError::Unavailable("无法构造直播弹幕认证数据。".into()))?;

        let mut seen = HashSet::new();
        for address in info.host_list.into_iter().filter_map(EventHost::address) {
            if !seen.insert(address.clone()) {
                continue;
            }
            if let Ok(Some(socket)) = timeout(SOCKET_TIMEOUT, self.authenticate(&address, &auth)).await {
                return Ok(socket);
            }
        }
        Err(RequestError::Retryable("暂时无法连接直播弹幕。".into()))
    }

    async fn authenticate(&self, address: &str, auth: &[u8]) -> Option<Socket> {
        let mut request = address.into_client_request().ok()?;
        request
            .headers_mut()
            .insert(header::ORIGIN, HeaderValue::from_static(LIVE_SITE));
        request
            .headers_mut()
            .insert(header::USER_AGENT, HeaderValue::from_static(USER_AGENT));
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME_BYTES))
            .max_frame_size(Some(MAX_FRAME_BYTES));
        let (mut socket, _) = connect_async_with_config(request, Some(config), false).await.ok()?;
        socket.send(packet(AUTH, auth)).await.ok()?;
        while let Some(Ok(message)) = socket.next().await {
            match message {
                Message::Binary(payload) => {
                    let reply = Packets(&payload).find(|packet| {
                        matches!((packet.version, packet.operation), (0 | 1, AUTH_REPLY))
                    });
                    let Some(reply) = reply else { continue };
                    if serde_json::from_slice::<AuthReply>(reply.body).ok()?.code != 0 {
                        return None;
                    }
                    self.receive(&payload).await;
                    return Some(socket);
                }
                Message::Close(_) => return None,
                _ => {}
            }
        }
        None
    }

    async fn listen(&self, socket: &mut Socket) -> RequestError {
        let mut heartbeat = interval(HEARTBEAT_INTERVAL);
        let mut last_reply = Instant::now();
        loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    if last_reply.elapsed() >= HEARTBEAT_INTERVAL * 2
                        || !matches!(timeout(SOCKET_TIMEOUT, socket.send(packet(HEARTBEAT, &[]))).await, Ok(Ok(())))
                    {
                        break;
                    }
                }
                message = socket.next() => match message {
                    Some(Ok(Message::Binary(payload))) => {
                        if self.receive(&payload).await {
                            last_reply = Instant::now();
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
        }
        RequestError::Retryable("直播弹幕连接已断开，正在重连。".into())
    }

    async fn receive(&self, bytes: &[u8]) -> bool {
        let mut heartbeat = false;
        for signal in signals(bytes) {
            match signal {
                Signal::Heartbeat => heartbeat = true,
                Signal::Notification(event @ LiveEvent::Danmaku(_)) => {
                    let _ = self.sender.try_send(Ok(event));
                }
                Signal::Notification(event @ LiveEvent::SuperChat(_)) => {
                    if self.sender.send(Ok(event)).await.is_err() {
                        break;
                    }
                }
            }
        }
        heartbeat
    }
}

fn unavailable_worker() -> RequestError {
    RequestError::Unavailable("无法启动直播弹幕连接。".into())
}

#[derive(Deserialize)]
struct EventInfo {
    token: String,
    host_list: Vec<EventHost>,
}

#[derive(Deserialize)]
struct EventHost {
    host: Option<String>,
    wss_port: Option<u16>,
}

impl EventHost {
    fn address(self) -> Option<String> {
        let host = self.host?;
        let Host::Domain(host) = Host::parse(&host).ok()? else {
            return None;
        };
        let subdomain = host.strip_suffix(".chat.bilibili.com")?;
        if subdomain.is_empty() || subdomain.split('.').any(str::is_empty) {
            return None;
        }
        let port = self.wss_port.filter(|port| *port != 0)?;
        Some(format!("wss://{host}:{port}/sub"))
    }
}

#[derive(Serialize)]
struct Auth<'a> {
    roomid: NonZeroU64,
    uid: u64,
    protover: u16,
    platform: &'static str,
    #[serde(rename = "type")]
    auth_type: u8,
    key: &'a str,
}

#[derive(Deserialize)]
struct AuthReply {
    code: i32,
}

#[derive(Deserialize)]
struct SuperChatList {
    list: Option<Vec<Box<RawValue>>>,
}

#[derive(Deserialize)]
struct WireSuperChat {
    id: WireNumber<NonZeroU64>,
    end_time: WireNumber<u64>,
    price: u32,
    message: String,
    user_info: SuperChatUser,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireNumber<T> {
    Number(T),
    Text(String),
}

impl<T: FromStr> WireNumber<T> {
    fn into_number(self) -> Option<T> {
        match self {
            Self::Number(value) => Some(value),
            Self::Text(value) => value.parse().ok(),
        }
    }
}

#[derive(Deserialize)]
struct SuperChatUser {
    uname: String,
}

fn super_chat(data: &RawValue) -> Option<SuperChat> {
    let wire: WireSuperChat = serde_json::from_str(data.get()).ok()?;
    Some(SuperChat {
        id: wire.id.into_number()?,
        author: wire.user_info.uname,
        message: wire.message,
        price: wire.price,
        expires_at: UNIX_EPOCH.checked_add(Duration::from_secs(wire.end_time.into_number()?))?,
    })
}

#[derive(Deserialize)]
struct WireNotification<'a> {
    cmd: &'a str,
    #[serde(borrow)]
    info: Option<Vec<&'a RawValue>>,
    #[serde(borrow)]
    data: Option<&'a RawValue>,
}

fn notification(body: &[u8]) -> Option<LiveEvent> {
    let wire: WireNotification<'_> = serde_json::from_slice(body).ok()?;
    match wire.cmd.split(':').next()? {
        "DANMU_MSG" => danmaku(&wire.info?).map(Box::new).map(LiveEvent::Danmaku),
        "SUPER_CHAT_MESSAGE" => super_chat(wire.data?).map(LiveEvent::SuperChat),
        _ => None,
    }
}

fn danmaku(info: &[&RawValue]) -> Option<LiveDanmaku> {
    let text: String = serde_json::from_str(info.get(1)?.get()).ok()?;
    let header = info
        .first()
        .and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok())
        .unwrap_or_default();
    let body = &header[15];
    let user = &body["user"];
    let legacy_user = info
        .get(2)
        .and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok())
        .unwrap_or_default();
    let uid = positive(&user["uid"]);
    let legacy_uid = positive(&legacy_user[0]);
    let sender = uid.or(legacy_uid).map(|uid| {
        let legacy_name = (legacy_uid == Some(uid)).then(|| nonempty(&legacy_user[1])).flatten();
        DanmakuSender {
            uid,
            name: nonempty(&user["base"]["name"])
                .or(legacy_name)
                .unwrap_or_default()
                .into(),
        }
    });
    let medal = (|| {
        let medal = &user["medal"];
        Some(DanmakuMedal {
            name: nonempty(&medal["name"])?.into(),
            level: number(&medal["level"])?,
            lit: number(&medal["is_light"]) == Some(1) || medal["is_light"].as_bool() == Some(true),
        })
    })()
    .or_else(|| {
        let legacy: Value = serde_json::from_str(info.get(3)?.get()).ok()?;
        Some(DanmakuMedal {
            name: nonempty(&legacy[1])?.into(),
            level: number(&legacy[0])?,
            lit: false,
        })
    });
    let extra = match &body["extra"] {
        Value::String(json) => serde_json::from_str(json).unwrap_or_default(),
        Value::Object(_) => body["extra"].clone(),
        _ => Value::Null,
    };
    let check = info
        .get(9)
        .and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok())
        .unwrap_or_default();
    let id = nonempty(&extra["id_str"]).map(str::to_owned);
    let report = (|| {
        sender.as_ref()?;
        Some(DanmakuReport {
            id: id.clone()?,
            signature: nonempty(&check["ct"])?.into(),
            timestamp: positive(&check["ts"])?.get(),
            kind: number(&extra["dm_type"])?,
        })
    })();
    let reply_to = positive(&extra["reply_mid"]).map(|uid| DanmakuSender {
        uid,
        name: nonempty(&extra["reply_uname"]).unwrap_or_default().into(),
    });
    let image = nonempty(&header[13]["url"]).and_then(picture_url);
    let emotes = extra["emots"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(label, value)| {
            (!label.is_empty()).then_some(())?;
            Some((label.clone(), picture_url(nonempty(&value["url"])?)?))
        })
        .collect::<Vec<_>>();
    if text.trim().is_empty() && image.is_none() {
        return None;
    }
    Some(LiveDanmaku {
        text,
        sender,
        medal,
        image,
        emotes,
        id,
        reply_to,
        report,
    })
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn positive(value: &Value) -> Option<NonZeroU64> {
    NonZeroU64::new(number(value)?)
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

fn packet(operation: u32, body: &[u8]) -> Message {
    let mut bytes = Vec::with_capacity(HEADER_BYTES + body.len());
    bytes.extend(((HEADER_BYTES + body.len()) as u32).to_be_bytes());
    bytes.extend((HEADER_BYTES as u16).to_be_bytes());
    bytes.extend(1u16.to_be_bytes());
    bytes.extend(operation.to_be_bytes());
    bytes.extend(1u32.to_be_bytes());
    bytes.extend(body);
    Message::binary(bytes)
}

struct Packet<'a> {
    version: u16,
    operation: u32,
    body: &'a [u8],
}

struct Packets<'a>(&'a [u8]);

impl<'a> Iterator for Packets<'a> {
    type Item = Packet<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = std::mem::take(&mut self.0);
        let header = bytes.first_chunk::<HEADER_BYTES>()?;
        let total = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let header_len = u16::from_be_bytes([header[4], header[5]]) as usize;
        if header_len < HEADER_BYTES {
            return None;
        }
        let body = bytes.get(header_len..total)?;
        self.0 = &bytes[total..];
        Some(Packet {
            version: u16::from_be_bytes([header[6], header[7]]),
            operation: u32::from_be_bytes([header[8], header[9], header[10], header[11]]),
            body,
        })
    }
}

enum Signal {
    Heartbeat,
    Notification(LiveEvent),
}

impl Packet<'_> {
    fn signal(self) -> Option<Signal> {
        match (self.version, self.operation) {
            (0 | 1, HEARTBEAT_REPLY) => Some(Signal::Heartbeat),
            (0 | 1, NOTIFICATION) => notification(self.body).map(Signal::Notification),
            _ => None,
        }
    }
}

fn signals(bytes: &[u8]) -> Vec<Signal> {
    let mut signals = Vec::new();
    let mut remaining = MAX_INFLATED_BYTES;
    for packet in Packets(bytes) {
        if (packet.version, packet.operation) == (2, NOTIFICATION) {
            let mut inflated = Vec::new();
            let decoded = ZlibDecoder::new(packet.body)
                .take(remaining as u64 + 1)
                .read_to_end(&mut inflated);
            if inflated.len() > remaining {
                break;
            }
            remaining -= inflated.len();
            if decoded.is_ok() {
                signals.extend(Packets(&inflated).filter_map(Packet::signal));
            }
        } else {
            signals.extend(packet.signal());
        }
    }
    signals
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::{Compression, write::ZlibEncoder};

    use super::*;

    #[test]
    fn decodes_danmaku_and_super_chat_in_a_compressed_batch() {
        let danmaku =
            packet(NOTIFICATION, br#"{"cmd":"DANMU_MSG:4:0:2:2:2:0","info":[[],"hello",[123]]}"#);
        let mut settings = vec![Value::Null; 16];
        settings[13] = serde_json::json!({"url":"//i0.hdslb.com/emoticon.png"});
        settings[15] = serde_json::json!({
            "user": {"uid":123,"base":{"name":"viewer"},"medal":{"name":"Fan","level":17,"is_light":1}},
            "extra":r#"{"id_str":"1234567890","dm_type":1,"reply_mid":42,"reply_uname":"host"}"#,
        });
        let mut info = vec![Value::Null; 10];
        info[0] = Value::Array(settings);
        info[1] = Value::String("hello host".into());
        info[9] = serde_json::json!({"ts":1700000000,"ct":"server-signature"});
        let rich = packet(
            NOTIFICATION,
            serde_json::json!({"cmd":"DANMU_MSG","info":info})
                .to_string()
                .as_bytes(),
        );
        let chat = packet(
            NOTIFICATION,
            br#"{"cmd":"SUPER_CHAT_MESSAGE","data":{"id":"23","end_time":1700000000,"price":30,"message":"thanks","user_info":{"uname":"viewer"}}}"#,
        );
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&danmaku.into_data()).unwrap();
        encoder.write_all(&rich.into_data()).unwrap();
        encoder.write_all(&chat.into_data()).unwrap();
        let mut compressed = packet(NOTIFICATION, &encoder.finish().unwrap()).into_data().to_vec();
        compressed[7] = 2;
        compressed.extend(packet(HEARTBEAT_REPLY, &[0; 4]).into_data());

        let events = signals(&compressed);
        assert!(matches!(
            events.as_slice(),
            [
                Signal::Notification(LiveEvent::Danmaku(danmaku)),
                Signal::Notification(LiveEvent::Danmaku(rich)),
                Signal::Notification(LiveEvent::SuperChat(chat)),
                Signal::Heartbeat
            ] if danmaku.text == "hello"
                && danmaku.report.is_none()
                && rich.sender == Some(DanmakuSender { uid: NonZeroU64::new(123).unwrap(), name: "viewer".into() })
                && rich.medal == Some(DanmakuMedal { name: "Fan".into(), level: 17, lit: true })
                && rich.image.as_ref().is_some_and(|image| image.as_str() == "https://i0.hdslb.com/emoticon.png")
                && rich.reply_to == Some(DanmakuSender { uid: NonZeroU64::new(42).unwrap(), name: "host".into() })
                && rich.report == Some(DanmakuReport { id: "1234567890".into(), signature: "server-signature".into(), timestamp: 1_700_000_000, kind: 1 })
                && chat == &SuperChat {
                id: NonZeroU64::new(23).unwrap(),
                author: "viewer".into(),
                message: "thanks".into(),
                price: 30,
                expires_at: UNIX_EPOCH + Duration::from_secs(1_700_000_000)
            }
        ));
    }

    #[test]
    fn skips_a_truncated_packet_after_valid_events() {
        let mut bytes = packet(HEARTBEAT_REPLY, &[]).into_data().to_vec();
        bytes.extend(
            &packet(NOTIFICATION, br#"{"cmd":"DANMU_MSG","info":[[],"hello"]}"#).into_data()[..16],
        );
        assert!(matches!(signals(&bytes).as_slice(), [Signal::Heartbeat]));
    }

    #[test]
    fn restricts_websocket_connections_to_bilibili_chat_hosts() {
        let address = |host, port| {
            EventHost {
                host: Some(String::from(host)),
                wss_port: Some(port),
            }
            .address()
        };
        assert_eq!(
            address("broadcastlv.chat.bilibili.com", 2245).as_deref(),
            Some("wss://broadcastlv.chat.bilibili.com:2245/sub")
        );
        for host in [
            "bilibili.com",
            "chat.bilibili.com",
            "chat.bilibili.com.example.org",
            "example.org@broadcastlv.chat.bilibili.com",
        ] {
            assert_eq!(address(host, 2245), None);
        }
        assert_eq!(address("broadcastlv.chat.bilibili.com", 0), None);
    }
}
