use std::{
    collections::VecDeque,
    future::{Future, poll_fn},
    num::NonZeroU64,
    pin::pin,
    sync::Arc,
    task::Poll,
    time::{Duration, Instant, SystemTime},
};

use app_core::{
    accounts::PlaybackAccount,
    danmaku::Mode,
    live_events::{Events, LiveDanmaku, LiveEvent, SuperChat},
    live_interaction::Shields,
};
use gpui_kit::{
    Context, Div, Entity, FontWeight, IntoElement, Task, ViewElement, Window, component::WindowExt, div,
    prelude::*, px, rgb,
};

use ui_core::preferences::media::{LiveDisplay, MediaChange, SuperChatDisplay};
use ui_kit::ui::{
    export,
    player::danmaku::{Cue, Overlay, Style, Timeline, VideoOverlay},
};

use super::{LiveView, PlaybackSurface};

const CHAT_ROWS: usize = 300;
const RETAINED_CHAT_ROWS: usize = 40;
const CHAT_BATCH_INTERVAL: Duration = Duration::from_millis(100);

struct ChatRow {
    id: usize,
    message: LiveDanmaku,
    position: Option<f64>,
}

pub(super) struct Messages {
    room: Option<NonZeroU64>,
    origin: Instant,
    cleared_at: Option<Instant>,
    cues: Arc<Vec<Cue>>,
    rows: VecDeque<ChatRow>,
    next_id: usize,
    overlay: Option<Entity<Overlay>>,
    super_chats: Vec<SuperChat>,
    error: Option<String>,
    listener: Option<Task<()>>,
    super_chat_tick: Option<Task<()>>,
    export: Option<Task<()>>,
}

impl Default for Messages {
    fn default() -> Self {
        Self {
            room: None,
            origin: Instant::now(),
            cleared_at: None,
            cues: Arc::default(),
            rows: VecDeque::new(),
            next_id: 0,
            overlay: None,
            super_chats: Vec::new(),
            error: None,
            listener: None,
            super_chat_tick: None,
            export: None,
        }
    }
}

impl LiveView {
    pub fn visibility_changed(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.window_visible = visible;
        self.schedule_super_chat_tick(cx);
        if visible {
            cx.notify();
        } else {
            self.hide_overlay(cx);
        }
    }

    pub(super) fn clear_chat(&mut self, cx: &gpui_kit::App) {
        self.messages.clear_overlay(cx);
        self.messages.rows.clear();
        self.messages.cleared_at = Some(Instant::now());
    }

    pub(super) fn start_messages(
        &mut self,
        room: NonZeroU64,
        account: PlaybackAccount,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.messages.set_room(room);
        if self.messages.listener.is_some() {
            return;
        }
        self.messages.overlay = Some(cx.new(|_| Overlay::default()));
        self.messages.error = None;
        let events = ui_core::services::application(cx).live_events().live_events(
            room,
            account.uid,
            account.cookie,
        );
        self.messages.listener = Some(cx.spawn_in(window, async move |view, cx| {
            while let Ok(first) = events.recv().await {
                let batch = collect_message_batch(
                    &events,
                    first,
                    cx.background_executor().timer(CHAT_BATCH_INTERVAL),
                )
                .await;
                let result = view.update_in(cx, |view, _, cx| {
                    if view.messages.room != Some(room) {
                        return false;
                    }
                    view.apply_message_batch(batch, cx);
                    true
                });
                if !matches!(result, Ok(true)) {
                    return;
                }
            }
            let _ = view.update(cx, |view, _| {
                if view.messages.room == Some(room) {
                    view.messages.listener.take();
                }
            });
        }));
    }

    fn apply_message_batch(&mut self, batch: Vec<(Instant, Events)>, cx: &mut Context<Self>) {
        let overlay = self.prefs.live_display.danmaku
            && !self.audio_only
            && self.active().is_some_and(|active| !active.paused)
            && self.frame.read(cx).visible();
        let mut super_chats_changed = false;
        for (received_at, event) in batch {
            match event {
                Ok(LiveEvent::Danmaku(message)) => {
                    self.messages.error = None;
                    let show_row = self
                        .messages
                        .cleared_at
                        .is_none_or(|cleared_at| received_at >= cleared_at);
                    self.messages.push_chat(
                        *message,
                        received_at,
                        overlay,
                        self.chat.shields(),
                        show_row,
                    );
                }
                Ok(LiveEvent::SuperChat(chat)) => {
                    self.messages.error = None;
                    self.messages.upsert_super_chat(chat);
                    super_chats_changed = true;
                }
                Err(error) => self.messages.error = Some(error.to_string()),
            }
        }
        if super_chats_changed {
            self.schedule_super_chat_tick(cx);
        }
        if overlay || (self.surface == PlaybackSurface::Page && self.window_visible) {
            cx.notify();
        }
    }

    pub(super) fn schedule_super_chat_tick(&mut self, cx: &mut Context<Self>) {
        if self.surface != PlaybackSurface::Page
            || !self.window_visible
            || self.prefs.live_display.super_chat == SuperChatDisplay::Hidden
        {
            self.messages.super_chat_tick = None;
            return;
        }
        let now = SystemTime::now();
        self.messages.super_chat_tick = self
            .messages
            .super_chats
            .iter()
            .filter_map(|chat| SuperChatTime::remaining(chat, now))
            .map(SuperChatTime::next_tick)
            .min()
            .map(|delay| {
                cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = view.update(cx, |view, cx| {
                        view.schedule_super_chat_tick(cx);
                        cx.notify();
                    });
                })
            });
    }

    pub(super) fn toggle_danmaku(&mut self, cx: &mut Context<Self>) {
        self.edit_display(|prefs| prefs.danmaku = !prefs.danmaku, cx);
    }

    pub(super) fn edit_display(&mut self, edit: impl FnOnce(&mut LiveDisplay), cx: &mut Context<Self>) {
        let prefs = &mut self.prefs.live_display;
        let super_chat = prefs.super_chat;
        edit(prefs);
        if !prefs.danmaku {
            self.messages.clear_overlay(cx);
            for row in &mut self.messages.rows {
                row.position = None;
            }
        }
        let refresh_super_chat = prefs.super_chat != super_chat;
        cx.emit(MediaChange::LiveDisplay(*prefs));
        if refresh_super_chat {
            self.schedule_super_chat_tick(cx);
        }
        cx.notify();
    }

    pub(super) fn danmaku_fps(&self, cx: &gpui_kit::App) -> Option<f64> {
        self.messages.overlay.as_ref()?.read(cx).fps()
    }

    pub(super) fn danmaku_overlay(&self) -> Option<impl IntoElement + use<>> {
        let prefs = self.prefs.live_display;
        let overlay = self.messages.overlay.as_ref()?;
        (prefs.danmaku
            && self.active().is_some_and(|active| !active.paused)
            && !self.messages.cues.is_empty())
        .then(|| {
            ViewElement::new(VideoOverlay {
                overlay: overlay.clone(),
                cues: self.messages.cues.clone(),
                style: Style {
                    font_size: f32::from(prefs.danmaku_size),
                    font_weight: 600,
                    outline: ui_core::preferences::danmaku::Style::STANDARD_OUTLINE,
                    line_height: 1.5,
                    opacity: f32::from(prefs.danmaku_opacity) / 100.,
                    area: f32::from(prefs.danmaku_area) / 100.,
                    scroll_duration: f32::from(prefs.danmaku_duration),
                    fixed_duration: 4.,
                    massive: false,
                    fixed_to_scroll: false,
                    fixed_speed: false,
                },
                timeline: Timeline::Live(self.messages.origin),
            })
        })
    }

    pub(super) fn fullscreen_super_chat(&self, width: f32) -> Option<Div> {
        if !self.prefs.live_display.super_chat_fullscreen {
            return None;
        }
        let prefs = self.prefs.live_display;
        self.visible_chats(SystemTime::now()).next_back().map(|chat| {
            div()
                .absolute()
                .right_3()
                .top(px(ui_kit::ui::player::FULLSCREEN_HEADER_HEIGHT + 8.))
                .w(px(f32::from(prefs.super_chat_width).min((width - 24.).max(1.))))
                .opacity(f32::from(prefs.super_chat_opacity) / 100.)
                .child(self.super_chat_card(chat))
        })
    }

    pub(super) fn visible_chats(&self, now: SystemTime) -> impl DoubleEndedIterator<Item = &SuperChat> {
        self.messages
            .super_chats
            .iter()
            .filter(move |chat| match self.prefs.live_display.super_chat {
                SuperChatDisplay::Keep => true,
                SuperChatDisplay::Active => chat.expires_at > now,
                SuperChatDisplay::Hidden => false,
            })
    }

    fn super_chat_card(&self, chat: &SuperChat) -> Div {
        let scale = f32::from(self.prefs.live_display.super_chat_scale) / 100.;
        div()
            .rounded_md()
            .bg(rgb(self.palette.warning.tint))
            .text_color(rgb(self.palette.warning.ink))
            .px_3()
            .py_2()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(px(14. * scale))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_clamp(1)
                    .child(format!("{}  ¥{}", chat.author, chat.price)),
            )
            .child(div().line_clamp(3).child(chat.message.clone()))
    }

    pub(super) fn message_error(&self) -> Option<&str> {
        self.messages.error.as_deref()
    }

    pub(super) fn export_chat(&mut self, chat: SuperChat, window: &Window, cx: &mut Context<Self>) {
        if self.messages.export.is_some() {
            return;
        }
        let name = format!("SuperChat-{}.png", chat.id);
        let directory = dirs::picture_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir);
        let prompt = cx.prompt_for_new_path(&directory, Some(&name));
        let title = self.title();
        let url = self.url();
        self.messages.export = Some(cx.spawn_in(window, async move |view, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(path))) => Some(
                    cx.background_executor()
                        .spawn(async move {
                            if !path
                                .extension()
                                .and_then(|ext| ext.to_str())
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                            {
                                return Err("文件名需以 .png 结尾。".into());
                            }
                            let row = export::ExportRow {
                                author: chat.author,
                                message: chat.message,
                                timestamp: format!("¥{}", chat.price),
                                depth: 0,
                                images: Vec::new(),
                            };
                            export::save_png(
                                &path,
                                &format!("{title} · SuperChat"),
                                &[row],
                                Some(&url),
                            )?;
                            Ok::<_, String>(path)
                        })
                        .await,
                ),
                Ok(Ok(None)) => None,
                _ => Some(Err("无法打开保存对话框。".into())),
            };
            let _ = view.update_in(cx, |view, window, cx| {
                view.messages.export.take();
                match result {
                    Some(Ok(path)) => {
                        window.push_notification(format!("SuperChat 已保存到 {}", path.display()), cx);
                    }
                    Some(Err(error)) => window.push_notification(error, cx),
                    None => {}
                }
                cx.notify();
            });
        }));
    }
}

pub(super) struct SuperChatTime(Duration);

impl SuperChatTime {
    pub(super) fn remaining(chat: &SuperChat, now: SystemTime) -> Option<Self> {
        let delay = chat.expires_at.duration_since(now).ok()?;
        (!delay.is_zero()).then_some(Self(delay))
    }

    fn seconds(&self) -> u64 {
        self.0.as_secs().saturating_add(u64::from(self.0.subsec_nanos() > 0))
    }

    pub(super) fn label(&self) -> String {
        let seconds = self.seconds();
        if seconds > 60 {
            format!("{} 分", seconds.div_ceil(60))
        } else {
            format!("{seconds} 秒")
        }
    }

    fn next_tick(self) -> Duration {
        let until = self.seconds() - 1;
        let boundary = if until >= 60 { (until / 60) * 60 } else { until };
        (self.0 - Duration::from_secs(boundary)).max(Duration::from_millis(1))
    }
}

impl LiveView {
    pub(super) fn refresh_live_cues(&mut self) {
        let minimum = self.messages.origin.elapsed().as_secs_f64() - 30.;
        let shields = self.chat.shields();
        let cues = self
            .messages
            .rows
            .iter()
            .filter(|row| !blocked(&row.message, shields))
            .filter_map(|row| {
                let position = row.position.filter(|position| *position >= minimum)?;
                Some(cue(&row.message, position))
            })
            .collect();
        self.messages.cues = Arc::new(cues);
    }
}

impl Messages {
    fn clear_overlay(&mut self, cx: &gpui_kit::App) {
        self.cues = Arc::default();
        if let Some(overlay) = &self.overlay {
            overlay.read(cx).clear();
        }
    }

    fn set_room(&mut self, room: NonZeroU64) {
        if self.room != Some(room) {
            *self = Self { room: Some(room), ..Self::default() };
        }
    }

    pub(super) fn retained_chat(&self, shields: Option<&Shields>) -> Vec<LiveDanmaku> {
        let mut messages = self
            .rows
            .iter()
            .rev()
            .filter(|row| !blocked(&row.message, shields))
            .take(RETAINED_CHAT_ROWS)
            .map(|row| {
                let mut message = row.message.clone();
                message.report = None;
                message
            })
            .collect::<Vec<_>>();
        messages.reverse();
        messages
    }

    pub(super) fn restore(room: NonZeroU64, messages: &[LiveDanmaku]) -> Self {
        Self {
            room: Some(room),
            rows: messages
                .iter()
                .cloned()
                .enumerate()
                .map(|(id, message)| ChatRow { id, message, position: None })
                .collect(),
            next_id: messages.len(),
            ..Self::default()
        }
    }

    pub(super) fn stop_events(&mut self, room: Option<NonZeroU64>) {
        if self.room != room {
            *self = Self::default();
            return;
        }
        let mut rows = std::mem::take(&mut self.rows);
        for row in &mut rows {
            row.position = None;
        }
        *self = Self {
            room,
            rows,
            next_id: self.next_id,
            ..Self::default()
        };
    }

    pub(super) fn chat<'a>(
        &'a self,
        shields: Option<&'a Shields>,
    ) -> impl Iterator<Item = (usize, &'a LiveDanmaku)> + Clone + 'a {
        self.rows
            .iter()
            .filter(move |row| !blocked(&row.message, shields))
            .map(|row| (row.id, &row.message))
    }

    pub(super) fn chat_message(&self, id: usize) -> Option<&LiveDanmaku> {
        let index = id.wrapping_sub(self.rows.front()?.id);
        self.rows.get(index).filter(|row| row.id == id).map(|row| &row.message)
    }

    fn push_chat(
        &mut self,
        message: LiveDanmaku,
        received_at: Instant,
        overlay: bool,
        shields: Option<&Shields>,
        show_row: bool,
    ) {
        if !show_row {
            return;
        }
        let position = overlay.then(|| received_at.duration_since(self.origin).as_secs_f64());
        if let Some(position) = position.filter(|_| !blocked(&message, shields)) {
            let cues = Arc::make_mut(&mut self.cues);
            let keep = cues.partition_point(|cue| cue.position < position - 30.);
            let drop_count = keep.max(cues.len().saturating_sub(255));
            cues.drain(..drop_count);
            cues.push(cue(&message, position));
        }
        if self.rows.len() == CHAT_ROWS {
            self.rows.pop_front();
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.rows.push_back(ChatRow { id, message, position });
    }

    fn upsert_super_chat(&mut self, chat: SuperChat) {
        if let Some(current) = self.super_chats.iter_mut().find(|current| current.id == chat.id) {
            *current = chat;
        } else {
            if self.super_chats.len() == 60 {
                self.super_chats.remove(0);
            }
            self.super_chats.push(chat);
        }
    }
}

async fn collect_message_batch(
    events: &async_channel::Receiver<Events>,
    first: Events,
    deadline: impl Future<Output = ()>,
) -> Vec<(Instant, Events)> {
    let mut batch = vec![(Instant::now(), first)];
    let mut deadline = pin!(deadline);
    while batch.len() < CHAT_ROWS {
        let mut receive = pin!(events.recv());
        let next = poll_fn(|cx| {
            if deadline.as_mut().poll(cx).is_ready() {
                return Poll::Ready(None);
            }
            receive.as_mut().poll(cx).map(Result::ok)
        })
        .await;
        let Some(event) = next else { break };
        batch.push((Instant::now(), event));
    }
    if batch.len() == CHAT_ROWS && !(events.is_closed() && events.is_empty()) {
        deadline.await;
    }
    batch
}

fn blocked(message: &LiveDanmaku, shields: Option<&Shields>) -> bool {
    shields.is_some_and(|shields| {
        shields
            .keywords
            .iter()
            .any(|keyword| !keyword.is_empty() && message.text.contains(keyword))
            || message
                .sender
                .as_ref()
                .is_some_and(|sender| shields.users.iter().any(|user| user.uid == sender.uid))
    })
}

fn cue(message: &LiveDanmaku, position: f64) -> Cue {
    Cue {
        occurrences: Default::default(),
        position,
        mode: Mode::Scroll,
        font_size: None,
        color: 0xffffff,
        colorful: false,
        parts: message.parts().collect(),
        advanced: None,
        own: false,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::{pending, ready},
        task::{Context as TaskContext, Waker},
    };

    use app_core::{RequestError, live_events::DanmakuReport};

    use super::*;

    fn danmaku(text: String) -> LiveDanmaku {
        LiveDanmaku {
            text,
            sender: None,
            medal: None,
            image: None,
            emotes: Vec::new(),
            id: Some("message".into()),
            reply_to: None,
            report: Some(DanmakuReport {
                id: "message".into(),
                signature: "signature".into(),
                timestamp: 1,
                kind: 1,
            }),
        }
    }

    #[test]
    fn live_overlay_keeps_inline_emotes_and_prioritizes_whole_images() {
        use app_core::danmaku::Part;
        let mut message = danmaku("好[妙][妙]！".into());
        let url = url::Url::parse("https://i0.hdslb.com/test.webp").unwrap();
        message.emotes = vec![("".into(), url.clone()), ("[妙]".into(), url.clone())];
        let emote = |label: &str| Part::Emote { label: label.into(), url: url.as_str().into() };
        assert_eq!(
            cue(&message, 0.).parts.as_slice(),
            &[
                Part::Text("好".into()),
                emote("[妙]"),
                emote("[妙]"),
                Part::Text("！".into())
            ]
        );
        message.image = Some(url.clone());
        assert_eq!(cue(&message, 0.).parts.as_slice(), &[emote(&message.text)]);
    }

    #[test]
    fn super_chat_countdown_switches_to_seconds_and_stops_at_expiry() {
        let start = SystemTime::UNIX_EPOCH;
        let chat = SuperChat {
            id: NonZeroU64::MIN,
            author: "观众".into(),
            message: "加油".into(),
            price: 30,
            expires_at: start + Duration::from_millis(61_250),
        };
        let minutes = SuperChatTime::remaining(&chat, start).unwrap();
        assert_eq!(minutes.label(), "2 分");
        assert_eq!(minutes.next_tick(), Duration::from_millis(1250));

        let seconds = SuperChatTime::remaining(&chat, start + Duration::from_millis(1250)).unwrap();
        assert_eq!(seconds.label(), "60 秒");
        assert_eq!(seconds.next_tick(), Duration::from_secs(1));
        assert!(SuperChatTime::remaining(&chat, chat.expires_at).is_none());
    }

    #[test]
    fn live_snapshot_retains_only_the_last_forty_visible_chat_rows() {
        let mut messages = Messages::default();
        for index in 0..50 {
            messages.push_chat(danmaku(index.to_string()), Instant::now(), true, None, true);
        }
        messages.push_chat(danmaku("blocked".into()), Instant::now(), true, None, true);
        let shields = Shields {
            keywords: vec!["blocked".into()],
            users: Vec::new(),
        };
        let snapshot = messages.retained_chat(Some(&shields));
        let expected = (10..50).map(|index| index.to_string()).collect::<Vec<_>>();
        assert!(snapshot.iter().map(|message| &message.text).eq(&expected));
        assert!(snapshot.iter().all(|message| message.report.is_none()));
    }

    #[test]
    fn clearing_chat_discards_in_flight_messages_from_both_views() {
        use gpui_kit::{AppContext, TestAppContext, TestDispatcher};
        use crate::{LiveVisit, shutdown};
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        app.add_empty_window().update(|window, cx| {
            cx.set_global(ui_core::incognito::Incognito::Off);
            let timer = shutdown::init(window, cx);
            let live = cx.new(|cx| {
                LiveView::restore_with_snapshot(
                    LiveVisit::Open(NonZeroU64::MIN),
                    None,
                    Default::default(),
                    timer,
                    window,
                    cx,
                )
            });
            live.update(cx, |view, cx| {
                view.messages
                    .push_chat(danmaku("visible".into()), Instant::now(), true, None, true);
                assert_eq!(view.messages.cues.len(), 1);
                view.clear_chat(cx);
                let cutoff = view.messages.cleared_at.unwrap();
                assert!(view.messages.rows.is_empty() && view.messages.cues.is_empty());
                let event = |text: &str| Ok(LiveEvent::Danmaku(Box::new(danmaku(text.into()))));
                view.apply_message_batch(
                    vec![
                        (cutoff - Duration::from_millis(1), event("delayed")),
                        (cutoff, event("new")),
                    ],
                    cx,
                );
                assert_eq!(view.messages.rows.len(), 1);
                assert_eq!(view.messages.rows[0].message.text, "new");
                view.messages
                    .push_chat(danmaku("discarded".into()), cutoff, true, None, false);
                assert!(view.messages.cues.is_empty());
                view.messages
                    .push_chat(danmaku("overlay".into()), cutoff, true, None, true);
                view.refresh_live_cues();
                assert_eq!(view.messages.cues.len(), 1);
                assert_eq!(view.messages.rows.len(), 2);
            });
        });
    }

    #[test]
    fn reconnect_keeps_restored_chat_out_of_the_overlay() {
        let room = NonZeroU64::MIN;
        let mut messages = Messages::restore(room, &[danmaku("old".into())]);
        messages.set_room(room);
        messages.push_chat(danmaku("new".into()), Instant::now(), true, None, true);

        assert!(
            messages
                .chat(None)
                .map(|(id, message)| (id, message.text.as_str()))
                .eq([(0, "old"), (1, "new")])
        );
        assert_eq!(messages.cues.len(), 1);
        assert_eq!(
            messages.cues[0].parts.as_slice(),
            &[app_core::danmaku::Part::Text("new".into())]
        );

        messages.stop_events(Some(room));
        assert_eq!(messages.chat(None).count(), 2);
        assert!(messages.cues.is_empty());
        messages.set_room(NonZeroU64::new(2).unwrap());
        assert_eq!(messages.chat(None).count(), 0);
    }

    #[test]
    fn pending_live_messages_flush_in_order_when_the_channel_closes() {
        let (sender, events) = async_channel::unbounded();
        let error = |number: usize| Err(RequestError::Unavailable(number.to_string()));
        for number in 1..4 {
            sender.try_send(error(number)).unwrap();
        }
        let mut batch = pin!(collect_message_batch(&events, error(0), pending()));
        let mut cx = TaskContext::from_waker(Waker::noop());
        assert!(batch.as_mut().poll(&mut cx).is_pending());
        sender.close();
        let Poll::Ready(batch) = batch.as_mut().poll(&mut cx) else {
            panic!("closed channel must flush the pending batch");
        };
        assert_eq!(batch.len(), 4);
        for (number, (_, event)) in batch.into_iter().enumerate() {
            assert!(
                matches!(event, Err(RequestError::Unavailable(value)) if value == number.to_string())
            );
        }
        assert!(events.is_empty());
    }

    #[test]
    fn expired_batch_leaves_the_next_message_queued() {
        let (sender, events) = async_channel::bounded(1);
        let error = || Err(RequestError::Unavailable("unavailable".into()));
        sender.try_send(error()).unwrap();
        let mut deadline = pin!(collect_message_batch(&events, error(), ready(())));
        let mut cx = TaskContext::from_waker(Waker::noop());
        let Poll::Ready(batch) = deadline.as_mut().poll(&mut cx) else {
            panic!("elapsed deadline must flush the batch");
        };
        assert_eq!(batch.len(), 1);
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn full_batch_waits_for_its_deadline() {
        let (sender, events) = async_channel::unbounded();
        let (wake, deadline) = async_channel::bounded(1);
        let error = || Err(RequestError::Unavailable("unavailable".into()));
        for _ in 0..CHAT_ROWS {
            sender.try_send(error()).unwrap();
        }
        let mut batch = pin!(collect_message_batch(&events, error(), async {
            deadline.recv().await.unwrap()
        }));
        let mut cx = TaskContext::from_waker(Waker::noop());
        assert!(batch.as_mut().poll(&mut cx).is_pending());
        assert_eq!(events.len(), 1);
        wake.try_send(()).unwrap();
        let Poll::Ready(batch) = batch.as_mut().poll(&mut cx) else {
            panic!("full batch must flush once its deadline elapses");
        };
        assert_eq!(batch.len(), CHAT_ROWS);
    }
}
