use gpui_kit::{
    App, Context, Div, Entity, Subscription, Window,
    assets::IconName,
    base::{
        input::{InputEvent, InputState},
        slider::SliderEvent,
    },
    component::{
        Disableable, Icon, Sizable, ThemeMode,
        button::{Button, ButtonVariants},
        color_picker::{ColorPicker, ColorPickerState},
    },
    div,
    prelude::*,
    rems, rgb, rgba,
};
use ui_core::preferences::{AppearanceMode, DarkTheme, LightTheme, ThemeColors, ThemePreset, ThemeSettings};
use ui_kit::ui::{
    Palette,
    settings::{CONTROL_HEIGHT, LABEL_SIZE, SECTION_PADDING, action_flow, hint, inset_input, row_inset},
};

use super::{MODES, swatch};
use crate::{Settings, SettingsView, ui};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ColorTarget {
    Theme(ThemePreset),
    Wallpaper(ThemeMode),
}

impl ColorTarget {
    pub(super) fn colors(self, settings: &Settings) -> ThemeColors {
        match self {
            Self::Theme(preset) => settings.theme.colors(preset),
            Self::Wallpaper(mode) => settings.wallpaper.adjustments.colors(mode),
        }
    }

    fn save(self, settings: &mut Settings, colors: ThemeColors) {
        match self {
            Self::Theme(preset) => settings.theme.set_colors(preset, colors),
            Self::Wallpaper(mode) => settings.wallpaper.adjustments.set_colors(mode, colors),
        }
    }
}

pub(crate) enum ThemeEditor {
    Preview(ThemeMode),
    Custom(Box<CustomColors>),
    Generate {
        mode: ThemeMode,
        return_mode: ThemeMode,
        seed: ColorField,
    },
}

pub(crate) struct CustomColors {
    target: ColorTarget,
    base: Palette,
    saved: ThemeColors,
    fields: [ColorField; 3],
}

pub(crate) struct ColorField {
    picker: Entity<ColorPickerState>,
    input: Entity<InputState>,
    original: [u8; 4],
    _subscriptions: Vec<Subscription>,
}

fn opaque(color: u32) -> [u8; 4] {
    ((color << 8) | 255).to_be_bytes()
}

fn hex(bytes: [u8; 4]) -> String {
    let color = u32::from_be_bytes(bytes);
    if bytes[3] == 255 {
        format!("#{:06X}", color >> 8)
    } else {
        format!("#{color:08X}")
    }
}

fn parse_hex(text: &str) -> Option<[u8; 4]> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    if !matches!(digits.len(), 6 | 8) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let color = u32::from_str_radix(digits, 16).ok()?;
    Some(if digits.len() == 6 {
        opaque(color)
    } else {
        color.to_be_bytes()
    })
}

fn picked(picker: &Entity<ColorPickerState>, cx: &App) -> Option<[u8; 4]> {
    let value = picker.read(cx).value()?.to_rgb();
    Some([value.r, value.g, value.b, value.a].map(|v| (v * 255.).round() as u8))
}

impl ColorField {
    fn new(
        base: u32,
        saved: Option<[u8; 4]>,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) -> Self {
        let original = opaque(base);
        let bytes = saved.unwrap_or(original);
        let picker = cx
            .new(|cx| ColorPickerState::new(window, cx).default_value(rgba(u32::from_be_bytes(bytes))));
        let input = cx.new(|cx| InputState::new(window, cx).default_value(hex(bytes)));
        let mut subscriptions = vec![
            cx.observe(&picker, |_, _, cx| cx.notify()),
            cx.subscribe_in(&input, window, {
                let picker = picker.clone();
                move |view, input, event, window, cx| match event {
                    InputEvent::Change => {
                        if let Some(bytes) = parse_hex(&input.read(cx).value()) {
                            picker.update(cx, |state, cx| {
                                state.set_value(rgba(u32::from_be_bytes(bytes)), window, cx)
                            });
                            view.commit_colors(window, cx);
                        }
                        cx.notify();
                    }
                    InputEvent::Blur | InputEvent::PressEnter { .. } => {
                        let value = hex(picked(&picker, cx).unwrap_or(original));
                        input.update(cx, |state, cx| state.set_value(value, window, cx));
                        cx.notify();
                    }
                    InputEvent::Focus => {}
                }
            }),
            cx.subscribe_in(&picker, window, {
                let input = input.clone();
                move |view, picker, _, window, cx| {
                    let value = hex(picked(picker, cx).unwrap_or(original));
                    input.update(cx, |state, cx| state.set_value(value, window, cx));
                    if picker.read(cx).is_open() {
                        window.refresh();
                    } else {
                        view.commit_colors(window, cx);
                    }
                }
            }),
        ];
        let sliders = picker.read(cx).sliders();
        for slider in [
            sliders.hue(),
            sliders.saturation(),
            sliders.lightness(),
            sliders.alpha(),
        ]
        .map(Clone::clone)
        {
            subscriptions.push(cx.subscribe_in(&slider, window, |view, _, event, window, cx| {
                if matches!(event, SliderEvent::Release(_)) {
                    view.commit_colors(window, cx);
                }
            }));
        }
        Self {
            picker,
            input,
            original,
            _subscriptions: subscriptions,
        }
    }

    fn seed(&self, cx: &App) -> [u8; 3] {
        let bytes = picked(&self.picker, cx).unwrap_or(self.original);
        let color = rgb(0xffffff).blend(rgba(u32::from_be_bytes(bytes)));
        let [r, g, b, _] = u32::from(color).to_be_bytes();
        [r, g, b]
    }

    fn color(&self, cx: &App) -> Option<[u8; 4]> {
        picked(&self.picker, cx).filter(|v| *v != self.original && v[3] != 0)
    }

    fn render(
        &self,
        label: &'static str,
        name: &'static str,
        get: fn(Palette) -> u32,
        palette: Palette,
        cx: &App,
    ) -> Div {
        let mut featured = vec![rgba(u32::from_be_bytes(self.original)).into()];
        let mut add = |p| {
            let color = rgb(get(p)).into();
            if !featured.contains(&color) {
                featured.push(color);
            }
        };
        if palette.is_dark() {
            DarkTheme::ALL.map(Palette::for_dark).into_iter().for_each(&mut add);
        } else {
            LightTheme::ALL.map(Palette::for_light).into_iter().for_each(&mut add);
        }
        let picker = ColorPicker::new(&self.picker).featured_colors(featured);
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(hint(label, cx).w(rems(2.75)))
            .child(self.render_input(name, picker, get(palette), palette, cx))
    }

    fn render_input(
        &self,
        name: &'static str,
        picker: ColorPicker,
        rendered: u32,
        palette: Palette,
        cx: &App,
    ) -> impl IntoElement {
        let edge = if palette.is_dark() { 0xffffff33 } else { 0x0000001f };
        let swatch = Icon::empty()
            .size_4()
            .rounded_sm()
            .border_1()
            .border_color(rgba(edge))
            .bg(rgb(rendered));
        let picker = picker
            .accessibility_label(format!("选择{name}"))
            .icon(swatch)
            .cursor_pointer();
        let invalid = parse_hex(&self.input.read(cx).value()).is_none();
        inset_input(&self.input, cx)
            .small()
            .min_h(CONTROL_HEIGHT)
            .w(rems(8.))
            .px_1p5()
            .gap_1()
            .aria_label(format!("{name} HEX"))
            .prefix(picker)
            .when(invalid, |input| input.border_color(rgb(palette.danger.ink)))
    }
}

impl CustomColors {
    fn new(
        target: ColorTarget,
        base: Palette,
        saved: ThemeColors,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) -> Self {
        let fields = [
            (base.accent, saved.accent),
            (base.background, saved.background),
            (base.chrome, saved.chrome),
        ]
        .map(|(base, saved)| ColorField::new(base, saved, window, cx));
        Self { target, base, saved, fields }
    }

    fn colors(&self, cx: &App) -> ThemeColors {
        ThemeColors {
            accent: self.fields[0].color(cx),
            background: self.fields[1].color(cx),
            chrome: self.fields[2].color(cx),
        }
    }

    pub(super) fn render(&self, palette: Palette, cx: &Context<SettingsView>) -> Div {
        let target = self.target;
        let reset = div()
            .w(CONTROL_HEIGHT)
            .when(self.colors(cx) != ThemeColors::default(), |slot| {
                slot.child(
                    Button::new("reset-theme-colors")
                        .small()
                        .ghost()
                        .icon(IconName::RotateCcw)
                        .accessibility_label("重置微调")
                        .tooltip("清除当前配色的微调")
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.edit_settings(window, cx, |s| target.save(s, ThemeColors::default()));
                        })),
                )
            });
        action_flow()
            .px(rems(SECTION_PADDING / 14.))
            .pb_3()
            .justify_between()
            .child(self.fields[0].render("强调色", "强调色", Palette::primary_fill, palette, cx))
            .child(self.fields[1].render("背景", "页面背景", |p| p.background, palette, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.fields[2].render("侧栏", "侧栏与标题栏", |p| p.chrome, palette, cx))
                    .child(reset),
            )
    }
}

impl ThemeEditor {
    pub(super) fn generator(
        &self,
        theme: &ThemeSettings,
        palette: Palette,
        cx: &Context<SettingsView>,
    ) -> Option<Div> {
        let Self::Generate { mode, seed, return_mode } = self else {
            return None;
        };
        let return_mode = *return_mode;
        let mode = *mode;
        let seed_color = seed.seed(cx);
        let [r, g, b] = seed_color;
        let input = seed.render_input(
            "主题主色",
            ColorPicker::new(&seed.picker),
            u32::from_be_bytes([0, r, g, b]),
            palette,
            cx,
        );
        let random = Button::new("random-theme")
            .small()
            .secondary()
            .outline()
            .h(CONTROL_HEIGHT)
            .icon(IconName::RefreshCw)
            .label("随机换色")
            .tooltip("随机更换主题色")
            .on_click(
                cx.listener(move |view, _, window, cx| view.generate_theme(mode, None, window, cx)),
            );
        let colors = action_flow()
            .max_w_full()
            .child(div().text_size(LABEL_SIZE).child("主题色"))
            .child(input)
            .child(random);
        let preview = action_flow()
            .max_w_full()
            .gap_1()
            .child(hint("预览", cx).mr_1())
            .children(MODES.map(|(next, label)| {
                let selected = mode == next;
                ui::chip(("preview-theme", next as usize), "", selected, palette)
                    .h(CONTROL_HEIGHT)
                    .toggled(selected)
                    .accessibility_label(format!("预览{label}主题"))
                    .child(swatch(Palette::generated(seed_color, next), label))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if let Some(Self::Generate { mode, .. }) = &mut view.theme_editor {
                            *mode = next;
                            window.refresh();
                            cx.notify();
                        }
                    }))
            }));
        let cancel = Button::new("cancel-theme")
            .small()
            .ghost()
            .label("取消")
            .on_click(cx.listener(move |view, _, window, cx| {
                view.preview_mode(return_mode, window, cx);
            }));
        let apply = Button::new("apply-theme")
            .small()
            .primary()
            .label("应用")
            .disabled(
                parse_hex(&seed.input.read(cx).value()).is_none() || theme.seed() == Some(seed_color),
            )
            .on_click(cx.listener(move |view, _, window, cx| {
                let Some(Self::Generate { seed, .. }) = &view.theme_editor else {
                    return;
                };
                let seed = seed.seed(cx);
                view.edit_settings(window, cx, |s| {
                    s.wallpaper.adjustments.follow_colors = false;
                    s.theme.generate(seed);
                });
                if view.settings_error.is_none() {
                    view.sync_wallpaper(window, cx);
                    view.preview_mode(return_mode, window, cx);
                }
            }));
        let scope = if MODES
            .iter()
            .any(|(mode, _)| theme.colors(ThemePreset::generated(*mode)) != ThemeColors::default())
        {
            "应用后将替换浅色和深色生成主题，并清除两者的微调"
        } else {
            "同时更新浅色和深色主题，外观模式不变"
        };
        let actions = div().flex().items_center().gap_2().ml_auto().child(cancel).child(apply);
        Some(
            row_inset()
                .flex()
                .flex_col()
                .gap_2()
                .child(action_flow().justify_between().child(colors).child(preview))
                .child(action_flow().child(hint(scope, cx)).child(actions)),
        )
    }
}

impl SettingsView {
    pub(super) fn generate_theme(
        &mut self,
        mode: ThemeMode,
        seed: Option<[u8; 3]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let [r, g, b] = seed.unwrap_or_else(|| {
            let previous = match &self.theme_editor {
                Some(ThemeEditor::Generate { seed, .. }) => {
                    let [r, g, b] = seed.seed(cx);
                    u32::from_be_bytes([0, r, g, b])
                }
                _ => Palette::current(window, cx).primary_fill(),
            };
            Palette::random_seed(previous)
        });
        let seed = ColorField::new(u32::from_be_bytes([0, r, g, b]), None, window, cx);
        let return_mode = match &self.theme_editor {
            Some(ThemeEditor::Generate { return_mode, .. }) => *return_mode,
            _ => mode,
        };
        self.theme_editor = Some(ThemeEditor::Generate { mode, return_mode, seed });
        window.refresh();
        cx.notify();
    }

    pub(super) fn color_target(&self, mode: ThemeMode) -> ColorTarget {
        if self.wallpaper.following() {
            ColorTarget::Wallpaper(mode)
        } else {
            ColorTarget::Theme(self.settings.theme.preset(mode))
        }
    }

    fn base_palette(&self, target: ColorTarget) -> Option<Palette> {
        let theme = &self.settings.theme;
        match target {
            ColorTarget::Theme(preset) => Some(Palette::preset(theme, preset)),
            ColorTarget::Wallpaper(mode) => {
                self.wallpaper.palette(Palette::for_preset(theme, theme.preset(mode)))
            }
        }
    }

    fn commit_colors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ThemeEditor::Custom(editor)) = &mut self.theme_editor else {
            window.refresh();
            return;
        };
        let colors = editor.colors(cx);
        if colors == editor.saved {
            return;
        }
        let target = editor.target;
        editor.saved = colors;
        self.edit_settings(window, cx, |settings| target.save(settings, colors));
    }

    pub(super) fn preview_mode(&mut self, mode: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        let theme = &self.settings.theme;
        self.theme_editor = (theme.mode() == AppearanceMode::System
            && mode != theme.effective_mode(window.appearance()))
        .then_some(ThemeEditor::Preview(mode));
        window.refresh();
        cx.notify();
    }

    pub fn theme_preview(&self, window: &Window, cx: &App) -> Option<Palette> {
        let theme = &self.settings.theme;
        let effective = theme.effective_mode(window.appearance());
        let mode = match self.theme_editor.as_ref()? {
            ThemeEditor::Generate { mode, seed, .. } => {
                let seed = seed.seed(cx);
                if theme.seed() == Some(seed) {
                    return Some(Palette::for_preset(theme, ThemePreset::generated(*mode)));
                }
                return Some(Palette::generated(seed, *mode));
            }
            ThemeEditor::Preview(mode) => *mode,
            ThemeEditor::Custom(editor) => editor.base.mode(),
        };
        let mode = if theme.mode() == AppearanceMode::System {
            mode
        } else {
            effective
        };
        let preset = theme.preset(mode);
        let saved = theme.colors(preset);
        let colors = match &self.theme_editor {
            Some(ThemeEditor::Custom(editor))
                if editor.target == ColorTarget::Theme(preset) && saved == editor.saved =>
            {
                editor.colors(cx)
            }
            _ => saved,
        };
        if mode == effective && colors == saved {
            return None;
        }
        Some(Palette::preset(theme, preset).customized(colors))
    }

    pub(super) fn preview_wallpaper(
        &self,
        adjustments: &mut ui_core::preferences::WallpaperAdjustments,
        cx: &App,
    ) {
        match &self.theme_editor {
            Some(ThemeEditor::Generate { .. }) => adjustments.follow_colors = false,
            Some(ThemeEditor::Custom(editor))
                if editor.target == ColorTarget::Wallpaper(editor.base.mode())
                    && adjustments.colors(editor.base.mode()) == editor.saved =>
            {
                adjustments.set_colors(editor.base.mode(), editor.colors(cx));
            }
            _ => {}
        }
    }

    pub(super) fn edit_theme(&mut self, mode: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.color_target(mode);
        let Some(base) = self.base_palette(target) else {
            self.preview_mode(mode, window, cx);
            return;
        };
        self.theme_editor = Some(ThemeEditor::Custom(Box::new(CustomColors::new(
            target,
            base,
            target.colors(&self.settings),
            window,
            cx,
        ))));
        window.refresh();
        cx.notify();
    }

    pub(crate) fn sync_theme_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ThemeEditor::Custom(editor)) = &self.theme_editor else {
            return;
        };
        let theme = &self.settings.theme;
        let mode = if theme.mode() == AppearanceMode::System {
            editor.base.mode()
        } else {
            theme.effective_mode(window.appearance())
        };
        let target = self.color_target(mode);
        if target != editor.target
            || target.colors(&self.settings) != editor.saved
            || self.base_palette(target) != Some(editor.base)
        {
            self.edit_theme(mode, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_input_only_commits_complete_rgb_or_rgba_values() {
        assert_eq!(parse_hex("#165d95"), Some([22, 93, 149, 255]));
        assert_eq!(parse_hex(" 00FF9980 "), Some([0, 255, 153, 128]));
        for value in ["", "#", "#ABC", "11223", "1234567", "＋abc", "+00000", "#12345g"] {
            assert_eq!(parse_hex(value), None);
        }
        for color in [[0, 0, 0, 0], [232, 124, 19, 200], [255, 255, 255, 255]] {
            assert_eq!(parse_hex(&hex(color)), Some(color));
        }
    }
}
