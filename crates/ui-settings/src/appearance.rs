mod colors;
mod wallpaper;

pub(crate) use colors::ThemeEditor;
pub(crate) use wallpaper::WallpaperEditor;

use gpui_kit::{
    Context, Div, IntoElement, Stateful, Window,
    component::{
        Sizable, ThemeMode,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
    rems, rgb,
};

use crate::{
    Card, InterfaceFonts, SettingsView,
    controls::{disclosure_button, segmented, segmented_control, toggle_chip},
    preferences::{AppearanceMode, CardDensity, DarkTheme, LightTheme, ThemeColors, ThemePreset},
    ui::Palette,
};

use ui_kit::ui::settings::{
    CONTROL_HEIGHT, CONTROL_RADIUS, SECTION_PADDING, SettingRow, action_flow, hint, row_inset,
};

const MODE_LABEL: &str = "外观模式";
const SOURCE_LABEL: &str = "配色来源";
const DENSITY_LABEL: &str = "卡片密度";
const WIDTH_LABEL: &str = "卡片最小宽度";
const MODES: [(ThemeMode, &str); 2] = [(ThemeMode::Light, "浅色"), (ThemeMode::Dark, "深色")];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Preset,
    Generated,
    Wallpaper,
}

impl Source {
    const ALL: [(Self, &'static str); 3] = [
        (Self::Preset, "预设"),
        (Self::Generated, "主色生成"),
        (Self::Wallpaper, "跟随壁纸"),
    ];
}

pub(super) fn matches_display(title: &str, query: &str) -> bool {
    let matches = |label: &str| label.to_lowercase().contains(query);
    match title {
        MODE_LABEL | SOURCE_LABEL => [
            "显示与主题",
            "浅色主题",
            "深色主题",
            "主题配色",
            "配色来源",
            "自定义配色",
            "自定义主题配色",
            "微调配色",
            "强调色",
            "主题色",
            "随机生成主题",
            "随机换色",
            "预览",
            "页面背景",
            "侧栏与标题栏",
            "恢复预设",
            "重置微调",
            "更改主色",
            "预设主题",
            "跟随壁纸配色",
            "自动取色",
        ]
        .into_iter()
        .chain(Source::ALL.map(|(_, label)| label))
        .chain(AppearanceMode::ALL.map(|(_, label)| label))
        .chain(LightTheme::ALL.map(LightTheme::label))
        .chain(DarkTheme::ALL.map(DarkTheme::label))
        .any(matches),
        wallpaper::LABEL => [
            wallpaper::BLUR,
            wallpaper::MASK,
            wallpaper::OPACITY,
            wallpaper::CHROME_OPACITY,
            wallpaper::CHROME_DIVIDER,
            "顶部栏不透明度",
            "侧边栏不透明度",
            "顶部栏分隔线",
            "侧边栏分隔线",
            "卡片不透明度",
            "界面透明度",
            "卡片透明度",
            "壁纸",
            "选择图片",
            "壁纸效果",
        ]
        .into_iter()
        .any(matches),
        DENSITY_LABEL => {
            CardDensity::ALL.into_iter().any(|preset| matches(preset.label())) || matches("自定义")
        }
        WIDTH_LABEL => ["自定义", "浏览卡片最小宽度", "搜索卡片最小宽度", "px"]
            .into_iter()
            .any(matches),
        "界面字体" => matches("导入字体"),
        _ => false,
    }
}

fn inset(palette: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .mx(rems(SECTION_PADDING / 14.))
        .mb_3()
        .rounded(CONTROL_RADIUS)
        .bg(if palette.has_wallpaper() {
            palette.surface_fill()
        } else {
            rgb(palette.ink).opacity(0.035)
        })
}

fn swatch(palette: Palette, label: impl IntoElement) -> Div {
    let colors = div()
        .flex()
        .w(rems(2.))
        .h(rems(1.))
        .flex_none()
        .rounded_sm()
        .overflow_hidden()
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.background))
        .child(div().w(rems(7. / 14.)).h_full().bg(rgb(palette.primary_fill())))
        .child(div().w(rems(9. / 14.)).h_full().bg(rgb(palette.chrome)));
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .min_w_0()
        .text_size(rems(12. / 14.))
        .child(colors)
        .child(label)
}

impl SettingsView {
    pub(super) fn display_rows(
        &self,
        matches: &impl Fn(Card, &str) -> bool,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Vec<(Card, Stateful<Div>)> {
        let mut rows = Vec::new();
        if matches(Card::Theme, MODE_LABEL) {
            let control = segmented(
                "appearance-mode",
                AppearanceMode::ALL,
                self.settings.theme.mode(),
                |view, mode, window, cx| {
                    view.theme_editor = None;
                    view.edit_settings(window, cx, |settings| settings.theme.set_mode(mode));
                },
                cx,
            );
            rows.push((Card::Theme, SettingRow::new(MODE_LABEL, control).render(cx).id(MODE_LABEL)));
        }
        if matches(Card::Theme, SOURCE_LABEL) {
            rows.push((Card::Theme, self.source_row(palette, cx).id(SOURCE_LABEL)));
        }
        if matches(Card::Wallpaper, wallpaper::LABEL) {
            let mut row = div().child(self.wallpaper.controls(palette, cx));
            if let Some(effects) = self.wallpaper.adjustment_rows(palette, cx) {
                row = row.child(inset(palette).children(effects));
            }
            rows.push((Card::Wallpaper, row.id(wallpaper::LABEL)));
        }
        let card = Card::Layout;
        let mut push = |title: &'static str, row: Div| rows.push((card, row.id(title)));
        let font = "界面字体";
        if matches(card, font) {
            let note = cx.global::<InterfaceFonts>().restart_needed().then_some("需重启生效");
            push(
                font,
                SettingRow::new(font, self.interface_font_controls(cx))
                    .status(note.map(|text| text.into_any_element()))
                    .render(cx),
            );
        }
        let scale = "界面缩放";
        if matches(card, scale) {
            push(scale, SettingRow::new(scale, self.scale_controls(cx)).render(cx));
        }
        let height = "顶部栏高度";
        if matches(card, height) {
            push(
                height,
                SettingRow::new(height, self.toolbar_height_control(palette, cx)).render(cx),
            );
        }
        let show_density = matches(card, DENSITY_LABEL);
        if show_density {
            push(
                DENSITY_LABEL,
                SettingRow::new(DENSITY_LABEL, self.density_controls(palette, cx)).render(cx),
            );
        }
        if (self.custom_density && show_density) || (!show_density && matches(card, WIDTH_LABEL)) {
            let range = CardDensity::WIDTH_RANGE;
            let limits = (*range.start(), *range.end(), 1);
            let browse = Self::stepper(
                "home-width",
                "浏览卡片最小宽度",
                |s| &mut s.home_card_width,
                self.settings.home_card_width,
                limits,
                " px",
                cx,
            );
            let search = Self::stepper(
                "list-width",
                "搜索卡片最小宽度",
                |s| &mut s.list_card_width,
                self.settings.list_card_width,
                limits,
                " px",
                cx,
            );
            let controls = action_flow().gap_4().max_w_full().justify_end().children(
                [("浏览", browse), ("搜索", search)].map(|(name, stepper)| {
                    div().flex().items_center().gap_2().text_sm().child(name).child(stepper)
                }),
            );
            push(
                WIDTH_LABEL,
                inset(palette)
                    .mt_2()
                    .child(SettingRow::new(WIDTH_LABEL, controls).render(cx)),
            );
        }
        rows
    }

    fn density_controls(&self, palette: Palette, cx: &Context<Self>) -> Div {
        let density = self.settings.card_density();
        let presets = segmented_control(
            "card-density",
            CardDensity::ALL.map(CardDensity::label),
            CardDensity::ALL.iter().position(|preset| Some(*preset) == density),
            false,
            cx.listener(move |view, &index, window, cx| {
                let next = CardDensity::ALL[index];
                if density != Some(next) {
                    view.edit_settings(window, cx, |settings| settings.set_card_density(next));
                }
                view.custom_density = false;
                cx.notify();
            }),
            cx,
        );
        let expanded = self.custom_density;
        let custom = disclosure_button("custom-card-density", "自定义", expanded)
            .tooltip(format!(
                "浏览 {} px · 搜索 {} px",
                self.settings.home_card_width, self.settings.list_card_width
            ))
            .when(density.is_none(), |button| button.text_color(rgb(palette.panel_accent())))
            .on_click(cx.listener(|view, _, _, cx| {
                view.custom_density = !view.custom_density;
                cx.notify();
            }));
        action_flow().max_w_full().justify_end().child(presets).child(custom)
    }

    fn source_row(&self, palette: Palette, cx: &Context<Self>) -> Div {
        let prefs = &self.settings.theme;
        let mode = match &self.theme_editor {
            Some(ThemeEditor::Generate { return_mode, .. }) => *return_mode,
            _ => palette.mode(),
        };
        let generator = self.theme_editor.as_ref().and_then(|e| e.generator(prefs, palette, cx));
        let source = if generator.is_some() {
            Source::Generated
        } else if self.wallpaper.following() {
            Source::Wallpaper
        } else if prefs.preset(mode) == ThemePreset::generated(mode) && prefs.seed().is_some() {
            Source::Generated
        } else {
            Source::Preset
        };
        let controls = action_flow()
            .max_w_full()
            .justify_end()
            .when(prefs.mode() == AppearanceMode::System && generator.is_none(), |row| {
                row.child(action_flow().child(hint("编辑", cx)).child(segmented(
                    "edit-theme-mode",
                    MODES,
                    mode,
                    |view, mode, window, cx| {
                        if matches!(view.theme_editor, Some(ThemeEditor::Custom(_))) {
                            view.edit_theme(mode, window, cx);
                        } else {
                            view.preview_mode(mode, window, cx);
                        }
                    },
                    cx,
                )))
            })
            .child(segmented(
                "theme-source",
                Source::ALL,
                source,
                move |view, source, window, cx| view.select_source(source, mode, window, cx),
                cx,
            ));
        let row = div().child(SettingRow::new(SOURCE_LABEL, controls).render(cx));
        if let Some(generator) = generator {
            return row.child(inset(palette).child(generator));
        }

        let options = action_flow().min_w_0().max_w_full().gap_1();
        let options =
            match source {
                Source::Preset => {
                    let chip = |preset: ThemePreset, label: &'static str| {
                        let selected = prefs.preset(mode) == preset;
                        toggle_chip(label, "", label, selected, palette)
                            .child(swatch(Palette::for_preset(prefs, preset), label))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if !selected {
                                    view.edit_settings(window, cx, |s| s.theme.set_preset(preset));
                                }
                            }))
                    };
                    match mode {
                        ThemeMode::Light => options
                            .children(LightTheme::ALL.map(|t| chip(ThemePreset::Light(t), t.label()))),
                        ThemeMode::Dark => options
                            .children(DarkTheme::ALL.map(|t| chip(ThemePreset::Dark(t), t.label()))),
                    }
                }
                Source::Generated => options.when_some(prefs.seed(), |options, [r, g, b]| {
                    options
                        .gap_2()
                        .child(swatch(palette, format!("主色 #{r:02X}{g:02X}{b:02X}")))
                        .child(
                            Button::new("edit-seed")
                                .small()
                                .secondary()
                                .outline()
                                .h(CONTROL_HEIGHT)
                                .label("更改主色…")
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.generate_theme(mode, Some([r, g, b]), window, cx);
                                })),
                        )
                }),
                Source::Wallpaper => options.child(self.wallpaper.color_summary(palette, cx)),
            };
        let editable = source != Source::Wallpaper || palette.follows_wallpaper();
        let expanded = matches!(self.theme_editor, Some(ThemeEditor::Custom(_)));
        let summary = row_inset()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .child(options)
            .when(editable, |row| {
                let changed = self.color_target(mode).colors(&self.settings) != ThemeColors::default();
                row.child(
                    disclosure_button("custom-theme", "微调配色", expanded)
                        .ml_auto()
                        .when(changed, |b| b.text_color(rgb(palette.panel_accent())))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if expanded {
                                view.preview_mode(mode, window, cx);
                            } else {
                                view.edit_theme(mode, window, cx);
                            }
                        })),
                )
            });
        let mut panel = inset(palette).child(summary);
        if editable && let Some(ThemeEditor::Custom(editor)) = &self.theme_editor {
            panel = panel.child(editor.render(palette, cx));
        }
        row.child(panel)
    }

    fn select_source(
        &mut self,
        source: Source,
        mode: ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if source != Source::Wallpaper {
            self.wallpaper.cancel_follow();
        }
        if source == Source::Generated && self.settings.theme.seed().is_none() {
            self.generate_theme(mode, None, window, cx);
            return;
        }
        if source == Source::Wallpaper && self.settings.wallpaper.path.is_none() {
            self.choose_wallpaper(wallpaper::Load::Follow, window, cx);
            return;
        }
        self.edit_settings(window, cx, |s| {
            s.wallpaper.adjustments.follow_colors = source == Source::Wallpaper;
            match source {
                Source::Preset => s.theme.use_preset(mode),
                Source::Generated => s.theme.set_preset(ThemePreset::generated(mode)),
                Source::Wallpaper => {}
            }
        });
        if self.settings_error.is_none() {
            self.sync_wallpaper(window, cx);
            self.preview_mode(mode, window, cx);
        }
    }
}
