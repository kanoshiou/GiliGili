use crate::adapters::DanmakuState;
use crate::platform::macos::{interrupted, native::host_clock_ns};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    process::Command,
    thread,
    time::{Duration, Instant},
};

const IO_TIMEOUT: Duration = Duration::from_millis(200);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const NAVIGATION_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

pub struct Browser {
    channel: BufReader<UnixStream>,
    sequence: u64,
    media_page: Option<String>,
    pub video_codec: Option<String>,
}

#[derive(Clone)]
pub struct Page(String);

#[derive(Deserialize)]
struct Target {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "targetId")]
    id: String,
    url: String,
}

#[derive(Debug, Deserialize)]
pub struct VideoState {
    pub time: f64,
    pub paused: bool,
    #[serde(default)]
    pub seeking: bool,
    pub width: u32,
    pub height: u32,
}

impl Browser {
    pub fn prepare(command: &mut Command) -> Result<Self> {
        let (parent, child) = UnixStream::pair()?;
        parent.set_read_timeout(Some(IO_TIMEOUT))?;
        parent.set_write_timeout(Some(IO_TIMEOUT))?;
        let channel = unsafe { libc::fcntl(child.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 5) };
        if channel < 0 {
            return Err(io::Error::last_os_error()).context("reserve Chrome DevTools descriptors");
        }
        let channel = unsafe { OwnedFd::from_raw_fd(channel) };
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(channel.as_raw_fd(), 3) < 0 || libc::dup2(channel.as_raw_fd(), 4) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(Self {
            channel: BufReader::new(parent),
            sequence: 0,
            media_page: None,
            video_codec: None,
        })
    }

    pub fn page(&mut self, initial_url: &str) -> Result<Page> {
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            let response = self.request(None, "Target.getTargets", json!({}))?;
            let targets: Vec<Target> = serde_json::from_value(response["targetInfos"].clone())
                .map_err(|_| anyhow::anyhow!("invalid Chrome target list"))?;
            if let Some(target) = targets
                .into_iter()
                .find(|t| t.kind == "page" && matches_page(&t.url, initial_url))
            {
                return self.attach(&target.id);
            }
            ensure!(Instant::now() < deadline, "Chrome did not open the expected initial page");
            thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn home_timings(&mut self, launched: Instant) -> Result<(f64, f64)> {
        let first = self.page(super::HOME_PAGE)?;
        self.wait_for_home_shell(&first)?;
        let cold = launched.elapsed().as_secs_f64();

        self.navigate(&first, "about:blank")?;
        self.page("about:blank")?;
        let started = Instant::now();
        let target = self.request(None, "Target.createTarget", json!({"url": super::HOME_PAGE}))?;
        let tab = self.attach(target["targetId"].as_str().context("Chrome 未返回新标签页")?)?;
        self.wait_for_home_shell(&tab)?;
        Ok((cold, started.elapsed().as_secs_f64()))
    }

    fn wait_for_home_shell(&mut self, page: &Page) -> Result<()> {
        let deadline = Instant::now() + NAVIGATION_TIMEOUT;
        loop {
            let visible = self.evaluate(page, r#"(() => {
                if (location.origin !== 'https://www.bilibili.com' || location.pathname !== '/' ||
                    document.visibilityState !== 'visible' ||
                    !performance.getEntriesByName('first-contentful-paint').length) return false;
                return [...document.querySelectorAll('header, #biliMainHeader, .bili-header, .bili-header__bar, .bili-feed4-layout')].some(node => {
                    const rect = node.getBoundingClientRect();
                    return rect.width > 0 && rect.height > 0 && rect.bottom > 0 && rect.top < innerHeight;
                });
            })()"#, false, false)?;
            if visible.as_bool() == Some(true) {
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "等待 B 站首页框架显示超时");
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn active_player_page(&mut self) -> Result<Page> {
        let deadline = Instant::now() + NAVIGATION_TIMEOUT;
        let mut candidates = Vec::<(String, Page)>::new();
        loop {
            let response = self.request(None, "Target.getTargets", json!({}))?;
            let targets: Vec<Target> = serde_json::from_value(response["targetInfos"].clone())
                .map_err(|_| anyhow::anyhow!("invalid DevTools target list"))?;
            candidates.retain(|(id, _)| targets.iter().any(|target| target.id == *id));
            for target in targets
                .into_iter()
                .filter(|target| matches!(target.kind.as_str(), "page" | "webview"))
            {
                if !candidates.iter().any(|(id, _)| id == &target.id)
                    && let Ok(page) = self.attach(&target.id)
                {
                    candidates.push((target.id, page));
                }
            }
            for (_, page) in &candidates {
                if self.evaluate(page, "Boolean(document.querySelector('.bpx-player-ctrl-quality') && [...document.querySelectorAll('video')].some(v => v.videoWidth && v.videoHeight))", false, false).ok().and_then(|value| value.as_bool()) == Some(true) {
                    return Ok(Page(page.0.clone()));
                }
            }
            ensure!(Instant::now() < deadline, "official client did not expose its video page");
            thread::sleep(Duration::from_millis(200));
        }
    }

    pub fn open_desktop_video(&mut self, bvid: &str, title: &str) -> Result<()> {
        let bvid = serde_json::to_string(bvid)?;
        let title = serde_json::to_string(title)?;
        let search = format!(
            r#"(() => {{
            const options = Array.from(document.querySelectorAll('input'));
            const input = options.find(i => i.getClientRects().length && (i.closest('.header_search--input, .header_search--ipt, .page_searchbox--input') || /搜索|search/i.test(i.placeholder)));
            if (!input) return false;
            input.focus();
            Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, {bvid});
            input.dispatchEvent(new Event('input', {{ bubbles: true }}));
            return true;
        }})()"#
        );
        let targets = self.request(None, "Target.getTargets", json!({}))?;
        let targets: Vec<Target> = serde_json::from_value(targets["targetInfos"].clone())
            .map_err(|_| anyhow::anyhow!("invalid DevTools target list"))?;
        let mut search_page = None;
        for target in targets.into_iter().filter(|t| t.kind == "page") {
            if let Ok(page) = self.attach(&target.id)
                && self.evaluate(&page, &search, true, false)?.as_bool() == Some(true)
            {
                search_page = Some(page);
                break;
            }
        }
        let page = search_page.context("official client search control did not appear")?;
        thread::sleep(Duration::from_millis(220));
        for kind in ["keyDown", "keyUp"] {
            self.request(
                Some(&page),
                "Input.dispatchKeyEvent",
                json!({
                    "type": kind, "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13
                }),
            )?;
        }
        let pick = format!(
            r#"(() => {{
            const normalize = text => text?.replace(/\s+/g, ' ').trim();
            const title = normalize({title});
            const body = document.querySelector('.app_search--content, .search-page-wrapper') || document.body;
            const all = Array.from(body.querySelectorAll('a[href], [title], h2, h3, h4, p, span'));
            const visible = el => el.getClientRects().length && el.getBoundingClientRect().width > 0;
            const exact = all.find(el => visible(el) && el.matches('a[href]') && el.getAttribute('href')?.includes({bvid}));
            const titled = all.find(el => visible(el) && (normalize(el.title) === title || normalize(el.textContent) === title));
            const node = exact || (titled && (titled.closest('a, button, [role=button], .app_video--rec-card') || titled));
            if (!node) return false;
            node.click();
            return true;
        }})()"#
        );
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if self.evaluate(&page, &pick, true, false)?.as_bool() == Some(true) {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "official client search did not expose the exact BV result"
            );
            thread::sleep(Duration::from_millis(200));
        }
    }

    fn attach(&mut self, target: &str) -> Result<Page> {
        let answer =
            self.request(None, "Target.attachToTarget", json!({ "targetId": target, "flatten": true }))?;
        Ok(Page(
            answer["sessionId"]
                .as_str()
                .context("missing DevTools page session")?
                .into(),
        ))
    }

    pub fn navigate(&mut self, page: &Page, url: &str) -> Result<u64> {
        let method = "Page.navigate";
        let (id, t0) = self.send(Some(page), method, json!({ "url": url }))?;
        let answer = self.receive(id, method, NAVIGATION_TIMEOUT)?;
        ensure!(
            answer["errorText"].is_null() && answer["isDownload"].as_bool() != Some(true),
            "Chrome navigation failed"
        );
        Ok(t0)
    }

    pub fn watch_codec(&mut self, page: &Page) -> Result<()> {
        self.media_page = Some(page.0.clone());
        self.video_codec = None;
        self.request(Some(page), "Media.enable", json!({}))?;
        Ok(())
    }

    fn observe_tracks(&mut self, event: &Value) {
        if event["method"] != "Media.playerPropertiesChanged"
            || self.media_page.is_none()
            || event["sessionId"].as_str() != self.media_page.as_deref()
        {
            return;
        }
        for property in event["params"]["properties"].as_array().into_iter().flatten() {
            if property["name"] == "kVideoTracks" {
                self.video_codec = property["value"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .and_then(|tracks| tracks[0]["codec"].as_str().map(str::to_ascii_lowercase));
            }
        }
    }

    pub fn video_state(&mut self, page: &Page, attempt_play: bool) -> Result<Option<VideoState>> {
        let action = if attempt_play {
            "if (v.paused) v.play().catch(() => {});"
        } else {
            ""
        };
        let expression = format!(
            r#"(() => {{
            const videos = Array.from(document.querySelectorAll('#bilibili-player video, .bpx-player-video-wrap video'));
            const area = v => v.getClientRects().length ? v.clientWidth * v.clientHeight : 0;
            const v = videos.sort((a, b) => area(b) - area(a) || Number(a.paused) - Number(b.paused))[0] || document.querySelector('video');
            if (!v) return null;
            {action}
            if (!v.videoWidth || !v.videoHeight) return null;
            return {{ time: v.currentTime, paused: v.paused, seeking: v.seeking, width: v.videoWidth, height: v.videoHeight }};
        }})()"#
        );
        let answer = self.evaluate(page, &expression, attempt_play, false)?;
        serde_json::from_value(answer)
            .map_err(|_| anyhow::anyhow!("invalid Chrome playback observation"))
    }

    fn reveal_quality_menu(&mut self, page: &Page) -> Result<bool> {
        let point = self.evaluate(
            page,
            r#"(() => {
            const rect = document.querySelector('.bpx-player-ctrl-quality')?.getBoundingClientRect();
            if (!rect || rect.width < 1 || rect.height < 1) return null;
            return [rect.x + rect.width / 2, rect.y + rect.height / 2];
        })()"#,
            false,
            false,
        )?;
        let Ok([x, y]) = serde_json::from_value::<[f64; 2]>(point) else {
            return Ok(false);
        };
        self.request(
            Some(page),
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseMoved", "x": x, "y": y }),
        )?;
        Ok(true)
    }

    pub fn danmaku(&mut self, page: &Page, desired: Option<DanmakuState>) -> Result<DanmakuState> {
        let script = r#"(async desired => {
            const input = () => document.querySelector('.bpx-player-dm-switch .bui-danmaku-switch-input');
            const read = () => {
                const el = input();
                if (!el || el.disabled) return null;
                const state = el.indeterminate ? 'mixed' : String(el.checked);
                return el.getAttribute('aria-checked') === state ? state : null;
            };
            let state = read();
            for (let i = 0; desired && state && state !== desired && i < 2; i++) {
                input().click();
                await new Promise(resolve => setTimeout(resolve, 400));
                const next = read();
                if (next === state) break;
                state = next;
            }
            return state;
        })"#;
        let expression = format!("{script}({})", json!(desired));
        let value = self.evaluate(page, &expression, desired.is_some(), true)?;
        serde_json::from_value(value).context("无法确认播放器弹幕状态")
    }

    pub fn select_quality(&mut self, page: &Page, code: u16) -> Result<bool> {
        self.reveal_quality_menu(page)?;
        let option = format!(".bpx-player-ctrl-quality-menu-item[data-value=\"{code}\"]");
        let option = serde_json::to_string(&option)?;
        let locate = format!(
            r#"(() => {{
            const option = document.querySelector({option});
            if (!option || option.matches('[aria-disabled=true], .bpx-state-disabled') ||
                option.querySelector('.bpx-player-ctrl-quality-badge-needlogin')) return null;
            const r = option.getBoundingClientRect();
            const x = r.x + r.width / 2, y = r.y + r.height / 2;
            return r.width > 0 && r.height > 0 && option.contains(document.elementFromPoint(x, y)) ? [x, y] : null;
        }})()"#
        );
        for _ in 0..6 {
            if let Ok([x, y]) =
                serde_json::from_value::<[f64; 2]>(self.evaluate(page, &locate, false, false)?)
            {
                for kind in ["mousePressed", "mouseReleased"] {
                    self.request(
                        Some(page),
                        "Input.dispatchMouseEvent",
                        json!({
                            "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1
                        }),
                    )?;
                }
                return Ok(true);
            }
            thread::sleep(Duration::from_millis(80));
        }
        let expression = format!(
            r#"(() => {{
            const option = document.querySelector({option});
            if (!option || option.matches('[aria-disabled=true], .bpx-state-disabled') ||
                option.querySelector('.bpx-player-ctrl-quality-badge-needlogin')) return false;
            if (option.classList.contains('bpx-state-active')) return true;
            option.click();
            return true;
        }})()"#
        );
        for _ in 0..8 {
            if self.evaluate(page, &expression, true, false)?.as_bool() == Some(true) {
                return Ok(true);
            }
            thread::sleep(Duration::from_millis(90));
        }
        Ok(false)
    }

    pub fn page_ready(&mut self, page: &Page) -> Result<bool> {
        let value = self.evaluate(page, "document.readyState !== 'loading' && document.body !== null && location.protocol === 'https:'", false, false)?;
        Ok(value.as_bool() == Some(true))
    }

    pub fn web_logged_in(&mut self, page: &Page) -> Result<Option<bool>> {
        let value = self.evaluate(
            page,
            r#"(async () => {
            if (location.origin !== 'https://www.bilibili.com') return null;
            try {
                const response = await fetch('https://api.bilibili.com/x/web-interface/nav', {
                    credentials: 'include', cache: 'no-store', signal: AbortSignal.timeout(2500)
                });
                const answer = await response.json();
                if (typeof answer?.data?.isLogin === 'boolean') {
                    return answer.data.isLogin;
                }
                if (answer?.code === -101) return false;
            } catch {}
            if (document.querySelector('.header-login-entry, .login-entry')) return false;
            return null;
        })()"#,
            false,
            true,
        )?;
        serde_json::from_value(value).map_err(|_| anyhow::anyhow!("invalid Chrome login observation"))
    }

    pub(crate) fn evaluate(
        &mut self,
        page: &Page,
        expression: &str,
        gesture: bool,
        await_promise: bool,
    ) -> Result<Value> {
        let mut answer = self.request(Some(page), "Runtime.evaluate", json!({
            "expression": expression, "returnByValue": true, "userGesture": gesture, "awaitPromise": await_promise
        }))?;
        ensure!(answer["exceptionDetails"].is_null(), "Chrome page observation failed");
        Ok(answer["result"]["value"].take())
    }

    pub fn request_close(&mut self) -> Result<()> {
        self.send(None, "Browser.close", json!({})).map(|_| ())
    }

    fn send(&mut self, page: Option<&Page>, method: &str, params: Value) -> Result<(u64, u64)> {
        self.sequence += 1;
        let mut message = json!({ "id": self.sequence, "method": method, "params": params });
        if let Some(page) = page {
            message["sessionId"] = json!(page.0);
        }
        let mut bytes = serde_json::to_vec(&message)?;
        bytes.push(0);
        let sent_at = host_clock_ns();
        self.channel
            .get_mut()
            .write_all(&bytes)
            .with_context(|| format!("send Chrome {method}"))?;
        Ok((self.sequence, sent_at))
    }

    fn request(&mut self, page: Option<&Page>, method: &str, params: Value) -> Result<Value> {
        let (id, _) = self.send(page, method, params)?;
        self.receive(id, method, REQUEST_TIMEOUT)
    }

    fn receive(&mut self, id: u64, method: &str, timeout: Duration) -> Result<Value> {
        let deadline = Instant::now() + timeout;
        let mut bytes = Vec::new();
        let cleaning_up = method == "Runtime.evaluate" && interrupted();
        loop {
            ensure!(cleaning_up || !interrupted(), "benchmark interrupted");
            ensure!(Instant::now() < deadline, "Chrome {method} timed out");
            let data = match self.channel.fill_buf() {
                Ok(data) => data,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error).with_context(|| format!("read Chrome {method}")),
            };
            ensure!(!data.is_empty(), "Chrome DevTools pipe closed during {method}");
            let separator = data.iter().position(|&b| b == 0);
            let length = separator.unwrap_or(data.len());
            ensure!(bytes.len() + length <= MAX_MESSAGE_BYTES, "Chrome response is too large");
            bytes.extend_from_slice(&data[..length]);
            self.channel.consume(length + usize::from(separator.is_some()));
            if separator.is_some() {
                let mut response: Value =
                    serde_json::from_slice(&bytes).context("decode Chrome response")?;
                bytes.clear();
                self.observe_tracks(&response);
                if response["id"].as_u64() == Some(id) {
                    ensure!(
                        response["error"].is_null(),
                        "Chrome {method} rejected ({})",
                        response["error"]["code"].as_i64().unwrap_or_default()
                    );
                    return Ok(response["result"].take());
                }
            }
        }
    }
}

fn matches_page(observed: &str, expected: &str) -> bool {
    if observed == expected {
        return true;
    }
    let (Ok(observed), Ok(expected)) = (url::Url::parse(observed), url::Url::parse(expected)) else {
        return false;
    };
    observed.origin() == expected.origin()
        && observed.path().trim_end_matches('/') == expected.path().trim_end_matches('/')
        && expected
            .query_pairs()
            .all(|pair| observed.query_pairs().any(|candidate| pair == candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_video_tracks_from_the_requested_player_page() -> Result<()> {
        let mut browser = Browser::prepare(&mut Command::new("unused"))?;
        browser.media_page = Some("player".into());
        let mut event = json!({"method":"Media.playerPropertiesChanged","sessionId":"other","params":{"properties":[{"name":"kVideoTracks","value":r#"[{"codec":"H264"}]"#}]}});
        browser.observe_tracks(&event);
        assert_eq!(browser.video_codec, None);
        event["sessionId"] = json!("player");
        browser.observe_tracks(&event);
        assert_eq!(browser.video_codec.as_deref(), Some("h264"));
        event["params"]["properties"][0]["value"] = json!("[]");
        browser.observe_tracks(&event);
        assert_eq!(browser.video_codec, None);
        Ok(())
    }
}
