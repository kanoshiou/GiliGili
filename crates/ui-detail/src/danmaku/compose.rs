use std::{
    num::NonZeroU32,
    sync::Arc,
    time::{Duration, Instant},
};

use app_core::danmaku::{
    Danmaku, Draft, Mode, SendColor, SendMode, SendSize, SentDanmaku, UserHash, segment_index,
};
use gpui_kit::{
    Context, Div, Entity, FocusHandle, Focusable, IntoElement, Stateful, Subscription, Window,
    base::{
        Popup,
        input::{InputEvent, InputState},
    },
    component::{
        Sizable,
        button::Button,
        color_picker::{ColorPickerState, ColorSelect},
    },
    div,
    prelude::*,
    px, rgb,
};

use ui_core::snapshot::Load;
use crate::DetailView;
use crate::chrome::ControlPanel;
use ui_core::shortcuts::ShowDanmakuStyle;
use ui_kit::ui::player::{compose, vod};

use super::{Account, Id, Phase, Playback};

const DEFAULT_COLOR: u32 = 0xffffff;
const COLORS: [(u32, &str); 8] = [
    (DEFAULT_COLOR, "白色"),
    (0xfe5a61, "红色"),
    (0xffa136, "橙色"),
    (0xffda56, "黄色"),
    (0x6add83, "绿色"),
    (0x63dddb, "青色"),
    (0x5bb5ff, "蓝色"),
    (0xcc93ff, "紫色"),
];
const MODES: [(SendMode, &str); 3] = [
    (SendMode::Scroll, "滚动"),
    (SendMode::Top, "顶部"),
    (SendMode::Bottom, "底部"),
];
const SIZES: [(SendSize, &str); 2] = [(SendSize::Small, "小号"), (SendSize::Standard, "标准")];

#[derive(Clone, Copy)]
pub(crate) enum StyleChoice {
    Expression,
    Position(SendMode),
    Size(SendSize),
    Color(SendColor),
}

pub(super) struct Composer {
    input: Entity<InputState>,
    focus: compose::EditorFocus,
    color: Entity<ColorPickerState>,
    vip_color: bool,
    mode: SendMode,
    size: SendSize,
    _events: [Subscription; 2],
}

impl Composer {
    fn new(window: &mut Window, cx: &mut Context<DetailView>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("输入弹幕…"));
        let color = cx.new(|cx| ColorPickerState::new(window, cx).default_value(rgb(DEFAULT_COLOR)));
        let input_changed = cx.subscribe(&input, |view, _, event, cx| match event {
            InputEvent::Focus => {
                view.fetch_danmaku_index(false, cx);
                cx.notify();
            }
            InputEvent::Change | InputEvent::Blur => cx.notify(),
            InputEvent::PressEnter { .. } => {}
        });
        let color_changed = cx.subscribe(&color, |view, _, _, cx| {
            if let Some(composer) = &mut view.danmaku.composer {
                composer.clear_vip_color();
            }
            cx.notify();
        });
        Self {
            input,
            focus: compose::EditorFocus::new(cx),
            color,
            vip_color: false,
            mode: SendMode::Scroll,
            size: SendSize::Standard,
            _events: [input_changed, color_changed],
        }
    }

    fn editing(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.focus.editing(&self.input, window, cx)
    }

    pub(super) fn clear_vip_color(&mut self) {
        self.vip_color = false;
    }

    fn color(&self, cx: &Context<DetailView>) -> SendColor {
        if self.vip_color {
            return SendColor::Vip;
        }
        let color = self.color.read(cx).value().map_or(DEFAULT_COLOR, |value| {
            let rgb = value.to_rgb();
            [rgb.r, rgb.g, rgb.b]
                .into_iter()
                .fold(0, |color, channel| (color << 8) | (channel * 255.).round() as u32)
        });
        SendColor::Rgb(color)
    }
}

impl DetailView {
    pub(crate) fn prepare_inline_danmaku(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.playback_kind().supports_danmaku_send()
            && self.danmaku.composer.is_none()
            && self.bind_danmaku(cx).is_some()
        {
            self.danmaku.refresh_account(&self.api);
            self.danmaku.composer = Some(Composer::new(window, cx));
        }
    }

    pub(super) fn danmaku_editor(
        &self,
        width: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let composer = self.danmaku.composer.as_ref()?;
        let styles = (self.control_menu.active() == Some(ControlPanel::DanmakuStyle))
            .then(|| self.render_danmaku_styles(composer, cx));
        let style = self.control_popover(
            "danmaku-style-popover",
            ControlPanel::DanmakuStyle,
            self.control_icon("danmaku-compose", "a-large-small", "弹幕样式", None, cx),
            width.min(280.),
            styles,
            cx,
        );
        let unavailable = self.danmaku_unavailable();
        let focused = unavailable.is_none() && composer.input.focus_handle(cx).is_focused(window);
        let preview = match &self.danmaku.index {
            Some(Load::Ready(index)) if focused => self
                .danmaku_position()
                .and_then(|position| index.preview(composer.input.read(cx).value().trim(), position)),
            _ => None,
        };
        Some(
            compose::Editor {
                shortcut_hint: self.shortcut_hints.get(ui_core::shortcuts::Shortcut::ComposeDanmaku),
                input: &composer.input,
                input_id: "danmaku-input",
                focus: &composer.focus.scope,
                unavailable,
                busy: self.danmaku.write.is_some(),
                prefix: Some(style.into_any_element()),
                preview: preview.map(|url| {
                    div()
                        .flex_none()
                        .size(px(22.))
                        .child(ui_kit::ui::emote::image(url.as_str()))
                        .into_any_element()
                }),
                palette: self.palette.player(),
            }
            .render(Self::send_danmaku, window, cx),
        )
    }

    pub(crate) fn danmaku_compose_trigger(&self) -> Option<&FocusHandle> {
        self.danmaku.composer.as_ref().map(|composer| &composer.focus.trigger)
    }

    pub(super) fn danmaku_compose_button(
        &self,
        icon: &'static str,
        cx: &Context<Self>,
    ) -> Option<Button> {
        let trigger_focus = self.danmaku_compose_trigger()?;
        Some(
            self.control_icon(
                "edit-danmaku",
                icon,
                "编辑弹幕",
                Some(ui_core::shortcuts::Shortcut::ComposeDanmaku),
                cx,
            )
            .track_focus(trigger_focus)
            .on_click(cx.listener(|view, _, window, cx| view.focus_danmaku_input(window, cx))),
        )
    }

    pub(super) fn floating_danmaku_editor(
        &self,
        trigger: impl IntoElement,
        width: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Popup {
        let editor = self
            .danmaku
            .composer
            .as_ref()
            .filter(|composer| {
                composer.editing(window, cx)
                    || self.control_menu.active() == Some(ControlPanel::DanmakuStyle)
            })
            .and_then(|_| self.danmaku_editor(width, window, cx));
        compose::popup(trigger, editor, width, px(vod::TIMELINE_HEIGHT), self.palette.player())
    }

    pub(crate) fn danmaku_toggle_label(&self) -> &'static str {
        if self.danmaku.prefs.enabled {
            "关闭弹幕"
        } else {
            "开启弹幕"
        }
    }

    pub(crate) fn danmaku_composer_available(&self) -> bool {
        self.playback_kind().supports_danmaku_send()
            && self.danmaku.composer.is_some()
            && self.danmaku.write.is_none()
            && self.danmaku_unavailable().is_none()
    }

    pub(crate) fn danmaku_composer_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.danmaku
            .composer
            .as_ref()
            .is_some_and(|composer| composer.input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(crate) fn focus_danmaku_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_control_panel();
        self.prepare_inline_danmaku(window, cx);
        if let Some(composer) = &self.danmaku.composer {
            if self.danmaku_unavailable().is_none() {
                composer.input.update(cx, |input, cx| input.focus(window, cx));
            } else {
                window.focus(&composer.focus.scope, cx);
            }
            self.show_controls(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn dismiss_danmaku_input(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(composer) = self
            .danmaku
            .composer
            .as_ref()
            .filter(|composer| composer.editing(window, cx))
        else {
            return false;
        };
        composer.focus.restore(&self.focus, window, cx);
        cx.notify();
        true
    }

    pub(crate) fn show_keyboard_danmaku_style(
        &mut self,
        _: &ShowDanmakuStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.danmaku_composer_focused(window, cx) || !self.danmaku_composer_available() {
            cx.propagate();
            return;
        }
        self.open_keyboard_danmaku_style(window, cx);
    }

    pub(crate) fn open_keyboard_danmaku_style(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.danmaku_composer_available() {
            return;
        }
        let Some(composer) = &self.danmaku.composer else {
            return;
        };
        let index = MODES.iter().position(|(mode, _)| *mode == composer.mode).unwrap_or(0);
        let origin = composer.input.read(cx).focus_handle(cx);
        window.focus(&origin, cx);
        self.load_danmaku_style_options(cx);
        self.open_keyboard_picker(ControlPanel::DanmakuStyle, index, window, cx);
    }

    fn expression_choices(&self, cx: &gpui_kit::App) -> impl Iterator<Item = (&str, &url::Url)> {
        let available = self.danmaku_composer_available()
            && self
                .danmaku
                .composer
                .as_ref()
                .is_some_and(|composer| composer.input.read(cx).value().is_empty());
        let source = match (&self.danmaku.index, self.danmaku_position()) {
            (Some(Load::Ready(index)), Some(position)) if available => Some((index, position)),
            _ => None,
        };
        source
            .into_iter()
            .flat_map(|(index, position)| index.active_expressions(position))
            .filter_map(|expression| Some((expression.keywords.first()?.as_str(), &expression.url)))
    }

    fn choose_expression(&mut self, keyword: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.expression_choices(cx).any(|(current, _)| current == keyword) {
            return;
        }
        self.close_control_panel();
        if let Some(composer) = &self.danmaku.composer {
            composer.input.update(cx, |input, cx| {
                input.set_value(keyword.to_owned(), window, cx);
                input.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn danmaku_style_choices(
        &self,
        cx: &gpui_kit::App,
    ) -> impl Iterator<Item = (StyleChoice, &str)> {
        MODES
            .map(|(mode, label)| (StyleChoice::Position(mode), label))
            .into_iter()
            .chain(SIZES.map(|(size, label)| (StyleChoice::Size(size), label)))
            .chain(COLORS.map(|(color, label)| (StyleChoice::Color(SendColor::Rgb(color)), label)))
            .chain(
                matches!(self.danmaku.membership, Some(Load::Ready(true)))
                    .then_some((StyleChoice::Color(SendColor::Vip), "会员彩色")),
            )
            .chain(
                self.expression_choices(cx)
                    .map(|(keyword, _)| (StyleChoice::Expression, keyword)),
            )
    }

    pub(crate) fn select_danmaku_style(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self
            .danmaku_style_choices(cx)
            .nth(index)
            .map(|(choice, label)| (choice, label.to_owned()));
        let Some((choice, label)) = selected else {
            return;
        };
        let Some(composer) = &mut self.danmaku.composer else {
            return;
        };
        match choice {
            StyleChoice::Expression => self.choose_expression(&label, window, cx),
            StyleChoice::Position(mode) => composer.mode = mode,
            StyleChoice::Size(size) => composer.size = size,
            StyleChoice::Color(SendColor::Vip) => composer.vip_color = true,
            StyleChoice::Color(SendColor::Rgb(color)) => {
                composer.vip_color = false;
                composer
                    .color
                    .update(cx, |picker, cx| picker.set_value(rgb(color), window, cx));
            }
        }
    }

    pub(crate) fn load_danmaku_style_options(&mut self, cx: &mut Context<Self>) {
        self.danmaku.refresh_account(&self.api);
        self.fetch_danmaku_index(false, cx);
        let state = &mut self.danmaku;
        if state.membership_request.is_some() || matches!(state.membership, Some(Load::Ready(_))) {
            return;
        }
        let Some(Account { session: Some(session), buvid }) = state.account.as_ref().ok().cloned()
        else {
            return;
        };
        let api = self.api.clone();
        state.membership = Some(Load::Loading);
        state.membership_request = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { api.danmaku().danmaku_vip(&session, buvid.as_ref()) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.danmaku.membership_request.take();
                view.danmaku.membership = Some(result.into());
                cx.notify();
            });
        }));
    }

    fn danmaku_unavailable(&self) -> Option<&str> {
        if self.danmaku.has_closed_danmaku() {
            Some("此分 P 已关闭弹幕。")
        } else if let Err(error) = &self.danmaku.account {
            Some(error.as_str())
        } else if self.danmaku.uid().is_none() {
            Some("登录后发送")
        } else if self.danmaku_position().is_none() {
            Some("播放后可发弹幕")
        } else {
            None
        }
    }

    pub(super) fn render_danmaku_styles(&self, composer: &Composer, cx: &Context<Self>) -> Div {
        if let Some(picker) = &self.keyboard_picker {
            let color = composer.color(cx);
            return picker.rows(
                self.danmaku_style_choices(cx)
                    .enumerate()
                    .map(|(index, (choice, label))| {
                        let selected = match choice {
                            StyleChoice::Expression => false,
                            StyleChoice::Position(mode) => composer.mode == mode,
                            StyleChoice::Size(size) => composer.size == size,
                            StyleChoice::Color(value) => color == value,
                        };
                        let content = div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children(match choice {
                                StyleChoice::Color(SendColor::Rgb(value)) => Some(
                                    div()
                                        .size(px(10.))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(rgb(self.palette.player().border))
                                        .bg(rgb(value)),
                                ),
                                _ => None,
                            })
                            .child(label.to_owned());
                        picker.choice(index, selected, content, self, cx)
                    }),
                self.content_height,
            );
        }
        let state = &self.danmaku;
        let membership = match &state.membership {
            Some(Load::Ready(true)) => Some(
                ui_kit::ui::chip(
                    "danmaku-vip-color",
                    "会员彩色",
                    composer.vip_color,
                    self.palette.player(),
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Some(composer) = &mut view.danmaku.composer {
                        composer.vip_color = !composer.vip_color;
                    }
                    cx.notify();
                }))
                .into_any_element(),
            ),
            Some(Load::Failed(error)) => Some(
                div()
                    .text_sm()
                    .text_color(rgb(self.palette.player().muted))
                    .child(format!("无法确认会员状态。{error}"))
                    .into_any_element(),
            ),
            _ => None,
        };
        div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(MODES.map(|(mode, label)| {
                    ui_kit::ui::chip(label, label, composer.mode == mode, self.palette.player())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(composer) = &mut view.danmaku.composer {
                                composer.mode = mode;
                            }
                            cx.notify();
                        }))
                }))
                .children(SIZES.map(|(size, label)| {
                    ui_kit::ui::chip(label, label, composer.size == size, self.palette.player())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(composer) = &mut view.danmaku.composer {
                                composer.size = size;
                            }
                            cx.notify();
                        }))
                }))
                .child(
                    ColorSelect::new(&composer.color)
                        .accessibility_label("弹幕颜色")
                        .small()
                        .w(px(125.))
                        .featured_colors(COLORS.iter().map(|&(color, _)| rgb(color).into()).collect()),
                )
                .children(membership)
                .children(self.expression_choices(cx).enumerate().map(|(index, (keyword, url))| {
                    let label = keyword.to_owned();
                    ui_kit::ui::chip(
                        ("danmaku-expression", index),
                        label.clone(),
                        false,
                        self.palette.player(),
                    )
                    .child(div().size(px(20.)).child(ui_kit::ui::emote::image(url.as_str())))
                    .on_click(
                        cx.listener(move |view, _, window, cx| {
                            view.choose_expression(&label, window, cx)
                        }),
                    )
                })),
        )
    }

    pub(super) fn danmaku_writer(&mut self, cx: &mut Context<Self>) -> Option<Account> {
        if self.danmaku.write.is_some() {
            return None;
        }
        if self.danmaku.refresh_account(&self.api) {
            self.danmaku.notice = Some("主账号已切换，请确认后再操作。".into());
            if self.control_menu.active() == Some(ControlPanel::DanmakuStyle) {
                self.load_danmaku_style_options(cx);
            }
        } else {
            match &self.danmaku.account {
                Ok(account)
                    if account.session.as_ref().is_some_and(|session| session.csrf().is_some()) =>
                {
                    return Some(account.clone());
                }
                Ok(account) if account.session.is_some() => {
                    self.danmaku.notice = Some("当前账号缺少发送凭据，请重新登录。".into())
                }
                Ok(_) => self.danmaku.notice = Some("请登录主账号。".into()),
                Err(error) => self.danmaku.notice = Some(error.clone()),
            }
        }
        cx.notify();
        None
    }

    fn send_danmaku(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.playback_kind().supports_danmaku_send() || self.danmaku.has_closed_danmaku() {
            return;
        }
        let Some(position) = self.danmaku_position() else {
            return;
        };
        let Some(composer) = self.danmaku.composer.as_ref() else {
            return;
        };
        let text = composer.input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        if text.chars().count() > 100 {
            self.danmaku.notice = Some("请输入 1 至 100 个字符。".into());
            cx.notify();
            return;
        }
        let draft = Draft {
            position,
            text,
            mode: composer.mode,
            size: composer.size,
            color: composer.color(cx),
        };
        let Some(account) = self.danmaku_writer(cx) else {
            return;
        };
        let Some(session) = account.session else {
            return;
        };
        let Some(video) = self.danmaku.video.clone() else {
            return;
        };
        if self.control_menu.active() == Some(ControlPanel::DanmakuStyle) {
            self.close_control_panel();
        }
        let uid = session.account().mid;
        let api = self.api.clone();
        let seek_revision = self.seek_revision;
        self.danmaku.notice = None;
        self.danmaku.send_confirmation = None;
        self.danmaku.write = Some(cx.spawn_in(window, async move |view, cx| {
            let (draft, result) = cx
                .background_executor()
                .spawn(async move {
                    let result = api.danmaku().send_danmaku(
                        &video.bvid,
                        video.cid,
                        &draft,
                        &session,
                        account.buvid.as_ref(),
                    );
                    (draft, result)
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                let fullscreen = view.is_player_fullscreen(window);
                view.danmaku.write.take();
                if result.is_ok()
                    && let Some(composer) = &view.danmaku.composer
                    && composer.input.read(cx).value().trim() == draft.text
                {
                    composer.input.update(cx, |input, cx| input.set_value("", window, cx));
                    view.dismiss_danmaku_input(window, cx);
                }
                let state = &mut view.danmaku;
                match result {
                    Ok(sent) => {
                        let id = sent.id;
                        let row = sent_row(sent, uid, draft);
                        let mode = row.mode;
                        let page = state.pages.entry(segment_index(row.position)).or_default();
                        let rows = Arc::make_mut(&mut page.rows);
                        if !rows.iter().any(|existing| existing.id == id) {
                            let index =
                                rows.partition_point(|existing| existing.position <= row.position);
                            rows.insert(index, row.clone());
                        }
                        state.sent.insert(id, row);
                        state.rebuild_cues();
                        let style = state.style(fullscreen);
                        let visible_duration = match mode {
                            Mode::Top | Mode::Bottom if !style.fixed_to_scroll => {
                                style.fixed_duration
                            }
                            _ => style.scroll_duration,
                        };
                        let visible = view.seek_revision == seek_revision
                            && state.prefs.enabled
                            && style.opacity > 0.
                            && !state.has_closed_danmaku()
                            && state.cues.iter().any(|cue| cue.occurrences.iter().any(|entry| entry.id == id))
                            && matches!(&view.playback, Playback::Active { status, .. }
                                if status.phase != Phase::Ended
                                    && status.danmaku_clock.position(Instant::now()).is_some_and(|(now, _)|
                                        (0. ..f64::from(visible_duration))
                                            .contains(&(now - position.as_secs_f64()))));
                        if !visible {
                            view.danmaku.send_confirmation = Some(cx.spawn(async |view, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(1600))
                                    .await;
                                let _ = view.update(cx, |view, cx| {
                                    view.danmaku.send_confirmation = None;
                                    cx.notify();
                                });
                            }));
                        }
                    }
                    Err(error) => state.notice = Some(format!("发送失败。{error}")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

fn sent_row(sent: SentDanmaku, uid: Id, draft: Draft) -> Danmaku {
    Danmaku {
        id: sent.id,
        picture: sent.picture,
        position: draft.position,
        mode: match draft.mode {
            SendMode::Scroll => Mode::Scroll,
            SendMode::Top => Mode::Top,
            SendMode::Bottom => Mode::Bottom,
        },
        font_size: NonZeroU32::new(match draft.size {
            SendSize::Small => 18,
            SendSize::Standard => 25,
        }),
        color: match draft.color {
            SendColor::Rgb(color) => color,
            SendColor::Vip => DEFAULT_COLOR,
        },
        colorful: draft.color == SendColor::Vip,
        likes: 0,
        user_hash: Some(UserHash::from_uid(uid)),
        text: draft.text,
        advanced: None,
        weight: 10,
    }
}
