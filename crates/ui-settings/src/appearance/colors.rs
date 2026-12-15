use gpui_kit::{
    App, Context, Div, Entity, Subscription, Window,
    assets::IconName,
    base::{
        input::{InputEvent, InputState},
        slider::SliderEvent,
    },
    component::{
        Icon, Sizable, ThemeMode,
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
    settings::{CONTROL_HEIGHT, LABEL_SIZE, action_flow, hint, inset_input, row_inset},
};

use crate::{SettingsView, controls::segmented};

pub(crate) struct ThemeEditor {
    mode: ThemeMode,
    preset: ThemePreset,
    saved: ThemeColors,
    fields: [ColorField; 3],
}

struct ColorField {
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
        let rendered = get(palette);
        let edge = if palette.is_dark() { 0xffffff33 } else { 0x0000001f };
        let swatch = Icon::empty()
            .size_4()
            .rounded_sm()
            .border_1()
            .border_color(rgba(edge))
            .bg(rgb(rendered));
        let picker = ColorPicker::new(&self.picker)
            .accessibility_label(format!("选择{name}"))
            .icon(swatch)
            .cursor_pointer()
            .featured_colors(featured);
        let invalid = parse_hex(&self.input.read(cx).value()).is_none();
        div().flex().items_center().gap_1().child(hint(label, cx)).child(
            inset_input(&self.input, cx)
                .small()
                .min_h(CONTROL_HEIGHT)
                .w(rems(8.))
                .px_1p5()
                .gap_1()
                .aria_label(format!("{name} HEX"))
                .prefix(picker)
                .when(invalid, |input| input.border_color(rgb(palette.danger.ink))),
        )
    }
}

impl ThemeEditor {
    fn new(
        theme: &ThemeSettings,
        mode: ThemeMode,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) -> Self {
        let preset = theme.preset(mode);
        let saved = theme.colors(preset);
        let base = Palette::preset(theme, preset);
        let fields = [
            (base.accent, saved.accent),
            (base.background, saved.background),
            (base.chrome, saved.chrome),
        ]
        .map(|(base, saved)| ColorField::new(base, saved, window, cx));
        Self { mode, preset, saved, fields }
    }

    fn colors(&self, cx: &App) -> ThemeColors {
        ThemeColors {
            accent: self.fields[0].color(cx),
            background: self.fields[1].color(cx),
            chrome: self.fields[2].color(cx),
        }
    }

    pub(super) fn render(
        &self,
        theme: &ThemeSettings,
        palette: Palette,
        cx: &Context<SettingsView>,
    ) -> Div {
        let target = if theme.mode() == AppearanceMode::System {
            segmented(
                "edit-theme-mode",
                [(ThemeMode::Light, "浅色"), (ThemeMode::Dark, "深色")],
                self.mode,
                SettingsView::edit_theme,
                cx,
            )
        } else {
            div().text_size(LABEL_SIZE).child("自定义配色")
        };
        let preset = self.preset;
        let reset = div()
            .w(CONTROL_HEIGHT)
            .when(self.colors(cx) != ThemeColors::default(), |slot| {
                slot.child(
                    Button::new("reset-theme-colors")
                        .small()
                        .ghost()
                        .icon(IconName::RotateCcw)
                        .accessibility_label("恢复预设")
                        .tooltip("恢复当前主题的预设配色")
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.edit_settings(window, cx, |s| {
                                s.theme.set_colors(preset, ThemeColors::default())
                            });
                        })),
                )
            });
        let controls = action_flow()
            .justify_end()
            .child(self.fields[0].render("强调色", "强调色", |p| p.accent, palette, cx))
            .child(self.fields[1].render("背景", "页面背景", |p| p.background, palette, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.fields[2].render("侧栏", "侧栏与标题栏", |p| p.chrome, palette, cx))
                    .child(reset),
            );
        row_inset()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(target)
            .child(controls)
    }
}

impl SettingsView {
    fn commit_colors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else {
            return;
        };
        let colors = editor.colors(cx);
        if colors == editor.saved {
            return;
        }
        let preset = editor.preset;
        editor.saved = colors;
        self.edit_settings(window, cx, |settings| settings.theme.set_colors(preset, colors));
    }

    pub fn theme_preview(&self, window: &Window, cx: &App) -> Option<Palette> {
        if self.wallpaper.following() {
            return None;
        }
        let editor = self.theme_editor.as_ref()?;
        let theme = &self.settings.theme;
        let effective = theme.effective_mode(window.appearance());
        let mode = if theme.mode() == AppearanceMode::System {
            editor.mode
        } else {
            effective
        };
        let preset = theme.preset(mode);
        let saved = theme.colors(preset);
        let colors = if preset == editor.preset && saved == editor.saved {
            editor.colors(cx)
        } else {
            saved
        };
        if mode == effective && colors == saved {
            return None;
        }
        Some(Palette::preset(theme, preset).customized(colors))
    }

    pub(super) fn edit_theme(&mut self, mode: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_editor = Some(ThemeEditor::new(&self.settings.theme, mode, window, cx));
        window.refresh();
        cx.notify();
    }

    pub(crate) fn sync_theme_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.wallpaper.following() {
            self.theme_editor = None;
            return;
        }
        let Some(editor) = &self.theme_editor else { return };
        let theme = &self.settings.theme;
        let mode = if theme.mode() == AppearanceMode::System {
            editor.mode
        } else {
            theme.effective_mode(window.appearance())
        };
        if theme.preset(mode) != editor.preset || theme.colors(editor.preset) != editor.saved {
            self.theme_editor = Some(ThemeEditor::new(theme, mode, window, cx));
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
