use ui_core::network::{Priority, ReadExecutor};
use std::time::Duration;

use app_core::streams::{PreviewTarget, VideoPreview};
use gpui_kit::{
    Context, Div, Entity, Subscription, Task, Window,
    component::{
        button::Button,
        slider::{Slider, SliderEvent, SliderState, SliderValue},
    },
    div,
    prelude::*,
    rgb, rgba,
};
use media_core::playback::{Command, Mode, Phase, PictureFit, Player, Status, Updates, Volume};
use ui_core::{
    playback::{FrameOutput, PreviewStart, start_muted_preview},
    services::{CurrentSettings, LocalHistory, application},
};

use crate::ui::{
    self,
    player::{
        self,
        frame::{VideoFrame, render_frame},
        volume::{STEP, VolumeAction, VolumeControl},
    },
    theme::{PlayerTheme, player as color},
};

use super::{Gallery, Panel, Read};

#[derive(Default)]
pub(super) enum Stage {
    #[default]
    Cover,
    Preloading(Entity<Preview>),
    Waiting,
    Video(Entity<Preview>),
}

impl Stage {
    pub(super) fn showing_video(&self) -> bool {
        matches!(self, Self::Waiting | Self::Video(_))
    }
}

pub(super) struct Preview {
    target: PreviewTarget,
    gallery: gpui_kit::WeakEntity<Gallery>,
    title: String,
    state: State,
}

enum State {
    Loading { _task: Task<()>, intent: PreviewStart },
    Active(Box<Playback>),
    Failed(String),
    Stopped,
}

struct Playback {
    player: Box<dyn Player>,
    frame: Entity<VideoFrame>,
    status: Status,
    volume: Volume,
    restore_level: u16,
    control: VolumeControl,
    timeline: Entity<SliderState>,
    dragging: Option<f32>,
    revision: u64,
    seek_seconds: f64,
    _events: Subscription,
    _updates: Task<()>,
}

impl Gallery {
    pub(super) fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.panel.stage {
            Stage::Cover => {
                self.panel.fraction = None;
                match self.panel.detail {
                    Read::Ready(_) => {
                        self.panel.prepare_preview(PreviewStart::Play(Mode::Video), window, cx)
                    }
                    _ => {
                        self.panel.stage = Stage::Waiting;
                        if !matches!(self.panel.detail, Read::Loading { .. }) {
                            self.panel.fetch_detail(window, cx);
                        }
                    }
                }
            }
            Stage::Preloading(preview) => {
                self.panel.fraction = None;
                preview.update(cx, |view, cx| view.activate(window, cx));
                self.panel.stage = Stage::Video(preview.clone());
            }
            Stage::Waiting => self.panel.stop_preview(cx),
            Stage::Video(preview) if matches!(preview.read(cx).state, State::Loading { .. }) => {
                self.panel.stop_preview(cx);
            }
            Stage::Video(preview) => preview.update(cx, |view, cx| view.toggle(window, cx)),
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn stop_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel.stop_preview(cx);
        self.focus.focus(window, cx);
        cx.notify();
    }
}

impl Panel {
    pub(super) fn prepare_preview(
        &mut self,
        intent: PreviewStart,
        window: &Window,
        cx: &mut Context<Gallery>,
    ) {
        self.stage = Stage::Cover;
        let Some(target) = self.preview_target() else {
            return;
        };
        let gallery = cx.weak_entity();
        let preview = cx.new(|cx| Preview {
            gallery,
            state: Preview::load(target.clone(), intent, window, cx),
            target,
            title: self.cover.title.clone(),
        });
        self.stage = match intent {
            PreviewStart::Play(_) => Stage::Video(preview),
            PreviewStart::PreloadVideo => Stage::Preloading(preview),
        };
    }

    pub(super) fn stop_preview(&mut self, cx: &mut Context<Gallery>) {
        if let Stage::Video(preview) | Stage::Preloading(preview) = std::mem::take(&mut self.stage) {
            preview.update(cx, |preview, cx| preview.clear(cx));
        }
    }
}

impl Preview {
    fn load(
        target: PreviewTarget,
        intent: PreviewStart,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> State {
        let api = application(cx);
        let identity = ui_core::feed::BrowseIdentity::playback(cx);
        let priority = match intent {
            PreviewStart::PreloadVideo => Priority::Background,
            PreviewStart::Play(_) => Priority::Playback,
        };
        let task = cx.spawn_in(window, async move |view, cx| {
            let source = cx
                .background_executor()
                .spawn_read(priority, async move {
                    api.preview_source(
                        &target,
                        VideoPreview::QuickLook,
                        &identity.playback_account(&api)?,
                    )
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                let State::Loading { intent, .. } = view.state else {
                    return;
                };
                if matches!(view.target, PreviewTarget::Episode { .. })
                    && let Err(error) = &source
                    && !error.can_retry()
                {
                    let id = cx.entity_id();
                    let _ = view.gallery.update(cx, |gallery, cx| {
                        if matches!(&gallery.panel.stage, Stage::Preloading(p) | Stage::Video(p) if p.entity_id() == id)
                            && let Read::Ready(super::Detail::Season { preview, .. }) = &mut gallery.panel.detail
                        {
                            *preview = None;
                            gallery.panel.stage = Stage::Cover;
                            cx.notify();
                        }
                    });
                    return;
                }
                let result = source.map_err(|error| error.to_string()).and_then(|source| {
                    let prefs = &cx.global::<CurrentSettings>().0.media;
                    start_muted_preview(
                        source,
                        view.title.clone(),
                        intent,
                        super::artwork_size(window),
                        prefs,
                        window,
                        cx,
                    )
                    .map_err(|error| format!("无法启动预览。{error}"))
                });
                view.state = match result {
                    Ok((player, updates)) => {
                        State::Active(Box::new(Playback::new(player, updates, window, cx)))
                    }
                    Err(error) => State::Failed(error),
                };
                cx.notify();
            });
        });
        State::Loading { _task: task, intent }
    }

    fn activate(&mut self, window: &Window, cx: &mut Context<Self>) {
        match &mut self.state {
            State::Loading { intent, .. } => *intent = PreviewStart::Play(Mode::Video),
            State::Active(playback) => playback.player.send(Command::SetPaused(false)),
            State::Failed(_) => self.retry(window, cx),
            State::Stopped => return,
        }
        cx.notify();
    }

    fn retry(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.state = Self::load(self.target.clone(), PreviewStart::Play(Mode::Video), window, cx);
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        if let State::Active(playback) = std::mem::replace(&mut self.state, State::Stopped) {
            playback.player.output_gate().set_muted(true);
            playback.frame.update(cx, |frame, cx| frame.clear(None, cx));
        }
    }

    pub(super) fn playback_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        match key {
            "m" => self.volume(VolumeAction::ToggleMute, window, cx),
            "up" => self.volume(VolumeAction::Step(STEP), window, cx),
            "down" => self.volume(VolumeAction::Step(-STEP), window, cx),
            "left" | "right" => {
                let State::Active(playback) = &mut self.state else {
                    return;
                };
                if playback.dragging.is_some() {
                    return;
                }
                let step = if key == "left" {
                    -playback.seek_seconds
                } else {
                    playback.seek_seconds
                };
                playback.seek_to(playback.status.position + step);
                cx.notify();
            }
            _ => {}
        }
    }

    fn volume(&mut self, action: VolumeAction, window: &mut Window, cx: &mut Context<Self>) {
        let State::Active(playback) = &mut self.state else {
            return;
        };
        let action = match action {
            VolumeAction::ToggleMute if playback.volume.level == 0 => {
                VolumeAction::Step(f32::from(playback.restore_level))
            }
            other => other,
        };
        let change = playback.control.apply(action, &mut playback.volume, window, cx);
        if let Some(level) = change.committed.filter(|level| *level > 0) {
            playback.restore_level = level;
        }
        if let Some(level) = change.level {
            playback.player.send(Command::SetVolume(level));
            playback.player.output_gate().set_muted(level == 0);
            cx.notify();
        }
    }

    fn toggle(&mut self, window: &Window, cx: &mut Context<Self>) {
        if matches!(self.state, State::Failed(_)) {
            self.retry(window, cx);
            cx.notify();
            return;
        }
        let State::Active(playback) = &mut self.state else {
            return;
        };
        if playback.status.phase == Phase::Ended {
            playback.revision += 1;
            playback.player.send(Command::Replay { revision: playback.revision });
        } else {
            playback.player.send(Command::TogglePause);
        }
        cx.notify();
    }

    fn seek(
        &mut self,
        _: &Entity<SliderState>,
        event: &SliderEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let State::Active(playback) = &mut self.state else {
            return;
        };
        match event {
            SliderEvent::Change(SliderValue::Single(value)) => playback.dragging = Some(*value),
            SliderEvent::Release(SliderValue::Single(value)) => {
                playback.dragging = None;
                playback.seek_to(playback.status.duration * f64::from(*value));
            }
            _ => return,
        }
        cx.notify();
    }
}

impl Playback {
    fn seek_to(&mut self, position: f64) {
        if !self.status.seekable || self.status.duration <= 0. {
            return;
        }
        let position = position.clamp(0., self.status.duration);
        self.revision += 1;
        self.status.position = position;
        self.player.send(Command::SeekTo { position, revision: self.revision });
    }

    fn new(
        player: Box<dyn Player>,
        mut updates: Updates,
        window: &mut Window,
        cx: &mut Context<Preview>,
    ) -> Self {
        let prefs = cx.global::<CurrentSettings>().0.media.volume;
        let restore_level = if prefs.level == 0 {
            Volume::default().level / 2
        } else {
            prefs.level
        };
        let volume = Volume { level: 0, ..prefs };
        let control = VolumeControl::new(volume, window, cx, Preview::volume);
        let timeline = cx.new(|_| SliderState::new().max(1.).step(0.001));
        let events = cx.subscribe_in(&timeline, window, Preview::seek);
        let task = cx.spawn_in(window, async move |view, cx| {
            while let Some(update) = updates.next().await {
                let result = view.update_in(cx, |view, window, cx| {
                    let State::Active(playback) = &mut view.state else {
                        return;
                    };
                    if let Some(image) = update.frame {
                        playback
                            .frame
                            .update(cx, |frame, cx| frame.replace(Some(image), window, cx));
                    }
                    if let Some(status) = update.status {
                        if let Phase::Failed(error) = status.phase {
                            view.clear(cx);
                            view.state = State::Failed(error);
                        } else if status.seek_revision >= playback.revision {
                            if playback.dragging.is_none() && status.duration > 0. {
                                let fraction = (status.position / status.duration).clamp(0., 1.) as f32;
                                playback
                                    .timeline
                                    .update(cx, |slider, cx| slider.set_value(fraction, window, cx));
                            }
                            playback.status = status;
                        }
                        cx.notify();
                    }
                });
                if result.is_err() {
                    return;
                }
            }
            let _ = view.update(cx, |view, cx| {
                if let State::Active(_) = view.state {
                    view.clear(cx);
                    view.state = State::Failed("预览已停止。".into());
                    cx.notify();
                }
            });
        });
        Self {
            player,
            frame: cx.new(|_| VideoFrame::default()),
            status: Status::default(),
            volume,
            restore_level,
            control,
            timeline,
            dragging: None,
            revision: 0,
            seek_seconds: f64::from(
                cx.global::<LocalHistory>()
                    .store()
                    .and_then(|store| store.playback_settings().map_err(|error| error.to_string()))
                    .unwrap_or_default()
                    .seek_seconds,
            ),
            _events: events,
            _updates: task,
        }
    }

    fn controls(&self, cx: &Context<Preview>) -> Div {
        let (icon, label) = match self.status.phase {
            Phase::Ended => ("refresh", "重新预览 (Space)"),
            Phase::Paused => ("play", "继续预览 (Space)"),
            _ => ("pause", "暂停预览 (Space)"),
        };
        let duration = self.status.duration;
        let position = self
            .dragging
            .map_or(self.status.position, |fraction| duration * f64::from(fraction));
        let time =
            |seconds| ui::page::duration_label(Duration::try_from_secs_f64(seconds).unwrap_or_default());
        div()
            .absolute()
            .bottom_0()
            .occlude()
            .left_0()
            .w_full()
            .flex()
            .flex_col()
            .px_3()
            .pt_1()
            .pb_1()
            .bg(rgba(color::OVERLAY))
            .text_xs()
            .font_features(ui::tabular_numbers())
            .child(
                Slider::new(&self.timeline)
                    .horizontal()
                    .accessibility_label("预览进度")
                    .disabled(!self.status.seekable || duration <= 0.),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        player::icon_button("preview-toggle", icon, label, cx)
                            .on_click(cx.listener(|view, _, window, cx| view.toggle(window, cx))),
                    )
                    .child(div().min_w_0().truncate().child(format!(
                        "{} / {}",
                        time(position),
                        time(duration)
                    )))
                    .child(div().flex_1())
                    .child(self.control.inline(self.volume, Preview::volume, cx)),
            )
    }
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(color::CANVAS))
            .text_color(rgb(color::INK));
        let body = match &self.state {
            State::Stopped => root,
            State::Loading { .. } => root.child("正在加载预览…"),
            State::Failed(error) => root
                .flex_col()
                .gap_2()
                .child(div().px_4().text_sm().line_clamp(2).child(error.clone()))
                .child(
                    Button::new("retry-preview")
                        .label("重试")
                        .tooltip("重试 (Space)")
                        .on_click(cx.listener(|view, _, window, cx| view.toggle(window, cx))),
                ),
            State::Active(playback) => {
                let (frame, _) = render_frame(
                    playback.player.as_ref(),
                    PictureFit::Auto,
                    playback.status.display_size,
                    &playback.frame,
                    super::artwork_size(window),
                    FrameOutput::Window(window),
                    cx,
                );
                root.child(
                    div()
                        .id("preview-picture")
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(cx.listener(|view, _, window, cx| view.toggle(window, cx)))
                        .child(frame),
                )
                .when(matches!(playback.status.phase, Phase::Loading | Phase::Buffering), |layer| {
                    layer.child(
                        div()
                            .rounded_md()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .bg(rgba(color::OVERLAY))
                            .child("正在缓冲…"),
                    )
                })
                .child(playback.controls(cx))
            }
        };
        PlayerTheme::scope(body, cx)
    }
}
