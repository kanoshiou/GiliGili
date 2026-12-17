mod bcc;

use std::{num::NonZeroU64, time::Duration};

use app_core::subtitles::{OnlineTrack, SubtitleFormat, Subtitles};
use http::{HeaderValue, header};
use prost::Message;
use serde::Deserialize;
use serde_json::value::RawValue;

use super::{Api, Envelope, RequestError, SITE, http_error, image_url, links::Bvid};
use crate::bilibili::network::ResponseRead;

const DM_VIEW: &str = "https://app.bilibili.com/bilibili.community.service.dm.v1.DM/DmView";
const BODY_LIMIT: u64 = 4 * 1024 * 1024;

impl Api {
    pub(super) fn play_info(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        referer: &str,
        cookie: Option<&HeaderValue>,
        timeout: Option<Duration>,
    ) -> Result<WirePlayInfo, RequestError> {
        let mut request = self.envelope_request(
            "/x/player/v2",
            referer,
            [("bvid", bvid.as_str()), ("cid", &cid.to_string())],
            cookie,
        );
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        let info: WirePlayInfo = Envelope::read(request.call().map_err(http_error)?)?.into_data()?;
        if info.cid != cid {
            return Err(RequestError::Retryable("哔哩哔哩返回了其他分 P 的播放信息。".into()));
        }
        Ok(info)
    }

    fn subtitle_body(&self, track: &OnlineTrack, referer: &str) -> Result<String, RequestError> {
        self.transport
            .get(track.url().as_str())
            .limit(BODY_LIMIT)
            .header(header::REFERER, referer)
            .call()
            .map_err(http_error)?
            .read_text(BODY_LIMIT)
            .map_err(http_error)
    }

    pub(super) fn cached_subtitle(
        &self,
        track: &OnlineTrack,
        referer: &str,
    ) -> Result<String, RequestError> {
        let json = self.subtitle_body(track, referer)?;
        bcc::export_bilibili(&json, SubtitleFormat::WebVtt).map_err(|error| {
            RequestError::InvalidResponse(format!("哔哩哔哩返回的字幕格式无效（{error}）。"))
        })
    }

    fn guest_subtitle_tracks(
        &self,
        aid: NonZeroU64,
        cid: NonZeroU64,
        referer: &str,
    ) -> Result<Vec<OnlineTrack>, RequestError> {
        let request = DmViewRequest { aid: aid.get(), cid: cid.get(), video_type: 1 };
        let encode_error = || RequestError::Unavailable("无法在游客模式下构造字幕请求。".into());
        let length = u32::try_from(request.encoded_len()).map_err(|_| encode_error())?;
        let mut frame = vec![0];
        frame.extend_from_slice(&length.to_be_bytes());
        request.encode(&mut frame).map_err(|error| {
            eprintln!("Bilibili guest subtitle request encoding: {error}");
            encode_error()
        })?;
        let mut response = self
            .transport
            .grpc_post(DM_VIEW)
            .header(header::REFERER, referer)
            .send(frame)
            .map_err(http_error)?;
        if response.headers().get("grpc-status").is_none_or(|status| status != "0") {
            return Err(RequestError::Retryable("无法在游客模式下获取哔哩哔哩字幕。".into()));
        }
        let body = response.read_bytes(BODY_LIMIT).map_err(http_error)?;
        let invalid = || RequestError::InvalidResponse("哔哩哔哩返回的字幕列表格式无效。".into());
        let ([compression, length @ ..], payload) = body.split_first_chunk::<5>().ok_or_else(invalid)?;
        if *compression != 0 || u32::from_be_bytes(*length) as usize != payload.len() {
            return Err(invalid());
        }
        let info = DmViewResponse::decode(payload).map_err(|_| invalid())?;
        Ok(info
            .subtitle
            .into_iter()
            .flat_map(|set| set.subtitles)
            .filter_map(WireSubtitle::into_track)
            .collect())
    }
}

#[derive(Deserialize)]
pub(super) struct WirePlayInfo {
    aid: Option<NonZeroU64>,
    cid: NonZeroU64,
    login_mid: Option<u64>,
    last_play_cid: Option<u64>,
    subtitle: Option<WireSubtitles>,
    pub(super) view_points: Option<Vec<ViewPoint>>,
    pub(super) dm_mask: Option<Box<RawValue>>,
}

impl WirePlayInfo {
    pub(super) fn take_subtitles(&mut self) -> impl Iterator<Item = OnlineTrack> + use<> {
        self.subtitle
            .take()
            .and_then(|set| set.subtitles)
            .unwrap_or_default()
            .into_iter()
            .filter_map(WireSubtitle::into_track)
    }
}

#[derive(Deserialize)]
pub(super) struct ViewPoint {
    pub(super) from: f64,
    pub(super) to: f64,
    pub(super) content: Option<String>,
}

#[derive(Deserialize)]
struct WireSubtitles {
    subtitles: Option<Vec<WireSubtitle>>,
}

#[derive(Message)]
struct DmViewRequest {
    #[prost(uint64, tag = "1")]
    aid: u64,
    #[prost(uint64, tag = "2")]
    cid: u64,
    #[prost(int32, tag = "3")]
    video_type: i32,
}

#[derive(Message)]
struct DmViewResponse {
    #[prost(message, optional, tag = "3")]
    subtitle: Option<DmSubtitles>,
}

#[derive(Message)]
struct DmSubtitles {
    #[prost(message, repeated, tag = "3")]
    subtitles: Vec<WireSubtitle>,
}

#[derive(Deserialize, Message)]
struct WireSubtitle {
    #[prost(string, optional, tag = "3")]
    lan: Option<String>,
    #[prost(string, optional, tag = "4")]
    lan_doc: Option<String>,
    #[prost(string, optional, tag = "5")]
    subtitle_url: Option<String>,
    #[serde(rename = "type")]
    #[prost(int32, optional, tag = "7")]
    kind: Option<i32>,
}

impl WireSubtitle {
    fn into_track(self) -> Option<OnlineTrack> {
        let url = image_url(self.subtitle_url.as_deref()?)?;
        let label = self
            .lan_doc
            .filter(|label| !label.is_empty())
            .or(self.lan.filter(|label| !label.is_empty()))
            .unwrap_or_else(|| "字幕".into());
        Some(OnlineTrack::new(label, self.kind == Some(1), url))
    }
}

impl Subtitles for Api {
    fn subtitle_tracks(
        &self,
        bvid: &Bvid,
        aid: Option<NonZeroU64>,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<OnlineTrack>, RequestError> {
        let referer = format!("{SITE}video/{bvid}/");
        let mut info = self.play_info(bvid, cid, &referer, cookie, None)?;
        let tracks: Vec<_> = info.take_subtitles().collect();
        if tracks.is_empty()
            && info.login_mid.unwrap_or_default() == 0
            && let Some(aid) = info.aid.or(aid)
        {
            return self.guest_subtitle_tracks(aid, cid, &referer);
        }
        Ok(tracks)
    }

    fn last_watched_part(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        cookie: &HeaderValue,
    ) -> Result<Option<NonZeroU64>, RequestError> {
        let referer = format!("{SITE}video/{bvid}/");
        let info = self.play_info(bvid, cid, &referer, Some(cookie), Some(Duration::from_secs(2)))?;
        Ok(info.last_play_cid.and_then(NonZeroU64::new))
    }

    fn subtitle_text(
        &self,
        bvid: &Bvid,
        track: &OnlineTrack,
        format: SubtitleFormat,
    ) -> Result<String, RequestError> {
        let json = self.subtitle_body(track, &format!("{SITE}video/{bvid}/"))?;
        bcc::export_bilibili(&json, format).map_err(|error| RequestError::Retryable(error.to_string()))
    }

    fn import_bcc(&self, source: &str) -> Result<String, String> {
        bcc::export_bilibili(source.trim_start_matches('\u{feff}'), SubtitleFormat::WebVtt)
            .map_err(|error| error.to_string())
    }
}
