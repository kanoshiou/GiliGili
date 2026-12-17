use gpui_kit::{
    App, Context, Div, Entity, Hsla, FocusHandle, Pixels, Subscription, Window,
    assets::IconName,
    base::{
        actions::Cancel,
        input::{Escape as InputEscape, InputEvent, InputState},
        slider::{SliderEvent, SliderState},
    },
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        input::Input,
        slider::Slider,
    },
    div, hsla, linear_color_stop, linear_gradient,
    prelude::*,
    px, rgb,
};
use ui_kit::ui::{self, player};
use super::{Composer, DetailView};

const SWATCHES: [[u32; 8]; 4] = [
    [
        0xffc9cf, 0xffd6ad, 0xffefaa, 0xbaf5c6, 0xa5f3ef, 0xbdddff, 0xe5ccff, 0xffc3e4,
    ],
    [
        0xff8995, 0xffb875, 0xffe477, 0x86efac, 0x64f4ef, 0x83c9ff, 0xbbabff, 0xff8bc9,
    ],
    [
        0xff334d, 0xff8126, 0xffc400, 0x22df79, 0x00d1cb, 0x2196ff, 0xa855f7, 0xff44a8,
    ],
    [
        0xe11d48, 0xe65c14, 0xe6a000, 0x16b66c, 0x06a8ba, 0x3478ef, 0x8348ed, 0xdb2777,
    ],
];

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Palette,
    Hsl,
}

pub(super) struct ColorEditor {
    height: Pixels,
    tab: Tab,
    back: FocusHandle,
    hex: Entity<InputState>,
    sliders: [Entity<SliderState>; 3],
    _events: Vec<Subscription>,
}

fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

fn channels(value: u32) -> [f32; 3] {
    let color = Hsla::from(rgb(value));
    [color.h * 360., color.s * 100., color.l * 100.]
}

fn to_rgb([h, s, l]: [f32; 3]) -> u32 {
    let color = hsla(h / 360., s / 100., l / 100., 1.).to_rgb();
    [color.r, color.g, color.b]
        .into_iter()
        .fold(0, |rgb, channel| (rgb << 8) | (channel * 255.).round() as u32)
}

impl ColorEditor {
    fn new(value: u32, height: Pixels, window: &mut Window, cx: &mut Context<DetailView>) -> Self {
        let hex = cx.new(|cx| InputState::new(window, cx).default_value(format!("#{value:06X}")));
        let values = channels(value);
        let sliders = std::array::from_fn(|i| {
            cx.new(|_| {
                SliderState::new()
                    .max(if i == 0 { 360. } else { 100. })
                    .step(1.)
                    .default_value(values[i])
            })
        });
        let mut events =
            vec![
                cx.subscribe_in(&hex, window, |view, input, event, window, cx| match event {
                    InputEvent::Change => {
                        if let Some(value) = parse_hex(&input.read(cx).value())
                            && let Some(editor) = view.current_color_editor()
                        {
                            editor.sync_sliders(value, window, cx);
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => view.finish_color(true, window, cx),
                    _ => {}
                }),
            ];
        events.extend(sliders.iter().map(|slider| {
            cx.subscribe_in(slider, window, |view, _, event, window, cx| {
                if let SliderEvent::Change(_) = event
                    && let Some(editor) = view.current_color_editor()
                {
                    editor.write_hex(to_rgb(editor.values(cx)), window, cx);
                    cx.notify();
                }
            })
        }));
        Self {
            height,
            tab: Tab::Palette,
            back: cx.focus_handle(),
            hex,
            sliders,
            _events: events,
        }
    }

    fn values(&self, cx: &App) -> [f32; 3] {
        self.sliders.each_ref().map(|slider| slider.read(cx).value().end())
    }

    fn sync_sliders(&self, value: u32, window: &mut Window, cx: &mut App) {
        for (slider, channel) in self.sliders.iter().zip(channels(value)) {
            slider.update(cx, |slider, cx| slider.set_value(channel, window, cx));
        }
    }

    fn write_hex(&self, value: u32, window: &mut Window, cx: &mut App) {
        self.hex
            .update(cx, |input, cx| input.set_value(format!("#{value:06X}"), window, cx));
    }

    fn hsl(&self, cx: &App) -> Div {
        let [h, s, l] = self.values(cx);
        let hue = h / 360.;
        let saturation = s / 100.;
        let lightness = l / 100.;
        let track = |i, t| match i {
            0 => hsla(t, 1., 0.5, 1.),
            1 => hsla(hue, t, lightness, 1.),
            _ => hsla(hue, saturation, t, 1.),
        };
        div().flex().flex_col().flex_1().justify_around().children(
            [
                ("色相", format!("{h:.0}°")),
                ("饱和度", format!("{s:.0}%")),
                ("亮度", format!("{l:.0}%")),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (label, display))| {
                let segments = [6, 1, 2][i];
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(48.)).child(label))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .absolute()
                                    .w_full()
                                    .flex()
                                    .h(px(8.))
                                    .rounded_full()
                                    .overflow_hidden()
                                    .children((0..segments).map(|j| {
                                        let stop = |k| track(i, k as f32 / segments as f32);
                                        div().flex_1().h_full().bg(linear_gradient(
                                            90.,
                                            linear_color_stop(stop(j), 0.),
                                            linear_color_stop(stop(j + 1), 1.),
                                        ))
                                    })),
                            )
                            .child(
                                Slider::new(&self.sliders[i])
                                    .accessibility_label(label)
                                    .bg(cx.theme().transparent),
                            ),
                    )
                    .child(div().w(px(48.)).text_right().child(display))
            }),
        )
    }
}

impl DetailView {
    fn current_color_editor(&self) -> Option<&ColorEditor> {
        self.danmaku.composer.as_ref()?.color_editor.as_ref()
    }

    pub(crate) fn discard_color_editor(&mut self) {
        if let Some(composer) = &mut self.danmaku.composer {
            composer.color_editor = None;
        }
    }

    pub(super) fn edit_color(&mut self, height: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(composer) = &mut self.danmaku.composer {
            let editor = ColorEditor::new(composer.color, height, window, cx);
            window.focus(&editor.back, cx);
            composer.color_editor = Some(editor);
            cx.notify();
        }
    }

    fn finish_color(&mut self, apply: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = &mut self.danmaku.composer else {
            return;
        };
        let Some(editor) = &composer.color_editor else {
            return;
        };
        if apply {
            let Some(value) = parse_hex(&editor.hex.read(cx).value()) else {
                return;
            };
            composer.color = value;
            composer.clear_vip_color();
        }
        composer.color_editor = None;
        window.focus(&composer.color_trigger, cx);
        cx.notify();
    }

    pub(super) fn color_button(&self, composer: &Composer, cx: &Context<Self>) -> Button {
        let palette = self.palette.player();
        ui::chip("danmaku-color", "", false, palette)
            .track_focus(&composer.color_trigger)
            .accessibility_label(format!("自定义弹幕颜色 #{:06X}", composer.color))
            .w(px(168.))
            .h(px(28.))
            .px_2()
            .bg(palette.surface_fill())
            .child(
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .gap_2()
                    .when(composer.vip_color, |row| row.opacity(0.5))
                    .child(div().size(px(15.)).rounded(px(3.)).bg(rgb(composer.color)))
                    .child(
                        div()
                            .flex_1()
                            .font_family(cx.theme().mono_font_family.clone())
                            .whitespace_nowrap()
                            .child(format!("#{:06X}", composer.color)),
                    )
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(px(13.))
                            .text_color(rgb(palette.muted)),
                    ),
            )
    }

    pub(super) fn color_editor(&self, editor: &ColorEditor, cx: &Context<Self>) -> Div {
        let palette = self.palette.player();
        let value = parse_hex(&editor.hex.read(cx).value());
        let tabs = player::danmaku_presets(palette).children(
            [(Tab::Palette, "色板"), (Tab::Hsl, "HSL")].map(|(tab, label)| {
                player::danmaku_preset(label, label, editor.tab == tab, palette).on_click(cx.listener(
                    move |view, _, _, cx| {
                        if let Some(editor) =
                            view.danmaku.composer.as_mut().and_then(|c| c.color_editor.as_mut())
                        {
                            editor.tab = tab;
                            cx.notify();
                        }
                    },
                ))
            }),
        );
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                ui::chip("color-back", "", false, palette)
                    .track_focus(&editor.back)
                    .px_1()
                    .accessibility_label("返回弹幕样式")
                    .tooltip("返回弹幕样式")
                    .child(Icon::new(IconName::ChevronLeft).size(px(14.)))
                    .child("自定义颜色")
                    .on_click(cx.listener(|view, _, window, cx| view.finish_color(false, window, cx))),
            )
            .child(tabs);
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Input::new(&editor.hex)
                    .aria_label("六位十六进制颜色")
                    .small()
                    .flex_1()
                    .min_w_0()
                    .font_family(cx.theme().mono_font_family.clone())
                    .prefix(
                        div()
                            .size(px(16.))
                            .rounded(px(3.))
                            .when_some(value, |dot, value| dot.bg(rgb(value))),
                    )
                    .when(value.is_none(), |input| input.border_color(rgb(palette.danger.ink))),
            )
            .when(value.is_none(), |row| {
                row.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(palette.danger.ink))
                        .child("需六位色值"),
                )
            })
            .child(
                Button::new("color-confirm")
                    .small()
                    .primary()
                    .label("确定")
                    .disabled(value.is_none())
                    .on_click(cx.listener(|view, _, window, cx| view.finish_color(true, window, cx))),
            );
        div()
            .flex()
            .flex_col()
            .h(editor.height)
            .gap(px(5.))
            .text_size(px(13.))
            .line_height(px(16.))
            .on_action(cx.listener(|view, _: &Cancel, window, cx| view.finish_color(false, window, cx)))
            .capture_action(cx.listener(|view, _: &InputEscape, window, cx| {
                cx.stop_propagation();
                view.finish_color(false, window, cx);
            }))
            .child(header)
            .child(div().h(px(1.)).bg(rgb(palette.border)))
            .child(match editor.tab {
                Tab::Hsl => editor.hsl(cx),
                Tab::Palette => self.color_swatches(editor.height, value, cx),
            })
            .child(footer)
    }

    fn color_swatches(&self, height: Pixels, value: Option<u32>, cx: &Context<Self>) -> Div {
        let palette = self.palette.player();
        let side = ((height - px(78.)) / 4.).clamp(px(16.), px(28.));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .justify_around()
            .children(SWATCHES.iter().map(|row| {
                div().flex().justify_between().children(row.iter().map(|&color| {
                    let selected = Some(color) == value;
                    let label = format!("#{color:06X}");
                    ui::chip(("danmaku-swatch", color as usize), "", false, palette)
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .toggled(selected)
                        .w(px(28.))
                        .h(side)
                        .p_0()
                        .rounded(px(4.))
                        .when(selected, |btn| btn.border_1().border_color(rgb(palette.ink)))
                        .child(div().w(px(24.)).h(side - px(4.)).rounded(px(3.)).bg(rgb(color)))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if let Some(editor) = view.current_color_editor() {
                                editor.sync_sliders(color, window, cx);
                                editor.write_hex(color, window, cx);
                                cx.notify();
                            }
                        }))
                }))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_complete_rgb_values() {
        assert_eq!(parse_hex("#083344"), Some(0x083344));
        assert_eq!(parse_hex("cc93ff"), Some(0xcc93ff));
        for invalid in ["#FFF", "#1234", "#CC93FF80", "+12345", "00ZZ00"] {
            assert_eq!(parse_hex(invalid), None);
        }
    }

    #[test]
    fn hsl_controls_preserve_the_selected_rgb() {
        assert_eq!(channels(0xcc93ff).map(f32::round), [272., 100., 79.]);
        for color in SWATCHES
            .into_iter()
            .flatten()
            .chain(super::super::COLORS.map(|(value, _)| value))
            .chain([0x000000, 0x083344, 0x808080])
        {
            assert_eq!(to_rgb(channels(color)), color);
        }
    }
}
