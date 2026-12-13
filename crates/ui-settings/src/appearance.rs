mod colors;
mod wallpaper;

pub(crate) use wallpaper::WallpaperEditor;

pub(crate) use colors::ThemeEditor;

use gpui_kit::{
    AnyElement, App, Context, Div, IntoElement, Rems, SharedString, Stateful, Window,
    component::{ThemeMode, searchable_list::SearchableListItem},
    div,
    prelude::*,
    rems, rgb,
};

use crate::{
    Card, InterfaceFonts, SettingsView,
    controls::{disclosure_button, segmented, segmented_control},
    preferences::{AppearanceMode, CardDensity, DarkTheme, LightTheme, ThemeColors, ThemePreset},
    ui::Palette,
};

use ui_kit::ui::settings::{SettingRow, SettingsChoice, action_flow};

const MODE_LABEL: &str = "外观模式";
const LIGHT_LABEL: &str = "浅色主题";
const DARK_LABEL: &str = "深色主题";
const THEME_LABEL: &str = "主题配色";
const DENSITY_LABEL: &str = "卡片密度";
const WIDTH_LABEL: &str = "卡片最小宽度";

fn theme_width(mode: AppearanceMode) -> Rems {
    if mode == AppearanceMode::System {
        crate::controls::SELECT_WIDTH
    } else {
        rems(186. / 14.)
    }
}

pub(super) fn matches_display(title: &str, query: &str) -> bool {
    let matches = |label: &str| label.to_lowercase().contains(query);
    let palette = [
        THEME_LABEL,
        "自定义配色",
        "自定义主题配色",
        "强调色",
        "主题色",
        "页面背景",
        "侧栏与标题栏",
        "恢复预设",
    ]
    .into_iter()
    .any(matches);
    let light = || {
        palette
            || [LIGHT_LABEL]
                .into_iter()
                .chain(LightTheme::ALL.map(LightTheme::label))
                .any(matches)
    };
    let dark = || {
        palette
            || [DARK_LABEL]
                .into_iter()
                .chain(DarkTheme::ALL.map(DarkTheme::label))
                .any(matches)
    };
    match title {
        MODE_LABEL => light() || dark() || AppearanceMode::ALL.iter().any(|(_, label)| matches(label)),
        THEME_LABEL => light() || dark(),
        wallpaper::LABEL => [
            wallpaper::FOLLOW,
            "自动取色",
            wallpaper::BLUR,
            wallpaper::MASK,
            wallpaper::OPACITY,
            "卡片不透明度",
            "界面透明度",
            "卡片透明度",
            "壁纸",
            "选择图片",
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
        LIGHT_LABEL => light(),
        DARK_LABEL => dark(),
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ThemeOption<T> {
    preset: T,
    label: &'static str,
    palette: Palette,
}

impl<T> ThemeOption<T> {
    fn content(&self) -> Div {
        let swatch = div()
            .flex()
            .w(rems(28. / 14.))
            .h(rems(1.))
            .flex_none()
            .rounded_sm()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(self.palette.border))
            .bg(rgb(self.palette.background))
            .child(div().w(rems(7. / 14.)).h_full().bg(rgb(self.palette.primary_fill())))
            .child(div().w(rems(9. / 14.)).h_full().bg(rgb(self.palette.chrome)));
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .min_w_0()
            .text_size(rems(12. / 14.))
            .child(swatch)
            .child(div().min_w_0().truncate().child(self.label))
    }
}

impl<T: Clone + Eq + 'static> SearchableListItem for ThemeOption<T> {
    type Value = T;

    fn title(&self) -> SharedString {
        self.label.into()
    }

    fn value(&self) -> &T {
        &self.preset
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(self.content().into_any_element())
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.content()
    }
}

impl SettingsView {
    pub(super) fn display_rows(
        &self,
        matches: &impl Fn(Card, &str) -> bool,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Vec<(Card, Stateful<Div>)> {
        let card = Card::Display;
        let mut rows = Vec::new();
        let mut push = |title: &'static str, row: Div| rows.push((card, row.id(title)));
        let mode = self.settings.theme.mode();
        if matches(card, MODE_LABEL) {
            let control = segmented(
                "appearance-mode",
                AppearanceMode::ALL,
                mode,
                |view, mode, window, cx| {
                    view.edit_settings(window, cx, |settings| settings.theme.set_mode(mode));
                },
                cx,
            );
            push(MODE_LABEL, SettingRow::new(MODE_LABEL, control).render(cx));
        }
        let theme = match mode {
            AppearanceMode::Light => LIGHT_LABEL,
            AppearanceMode::Dark => DARK_LABEL,
            AppearanceMode::System => THEME_LABEL,
        };
        if matches(card, theme) && self.wallpaper.following() {
            let label = if self.wallpaper.colors_ready() && !palette.follows_wallpaper() {
                "未提取到合适颜色，沿用主题配色"
            } else {
                "跟随壁纸"
            };
            let summary = ThemeOption { preset: (), label, palette }.content();
            push(theme, SettingRow::new(theme, summary).render(cx));
        } else if matches(card, theme) {
            let prefs = &self.settings.theme;
            let changed = (mode != AppearanceMode::Dark
                && prefs.colors(ThemePreset::Light(prefs.light())) != ThemeColors::default())
                || (mode != AppearanceMode::Light
                    && prefs.colors(ThemePreset::Dark(prefs.dark())) != ThemeColors::default());
            let customize = disclosure_button("custom-theme", "自定义", self.theme_editor.is_some())
                .accessibility_label("自定义主题配色")
                .when(changed, |b| b.text_color(rgb(palette.panel_accent())))
                .on_click(cx.listener(|view, _, window, cx| {
                    if view.theme_editor.take().is_none() {
                        view.edit_theme(
                            view.settings.theme.effective_mode(window.appearance()),
                            window,
                            cx,
                        );
                    } else {
                        window.refresh();
                        cx.notify();
                    }
                }));
            let controls = action_flow()
                .max_w_full()
                .justify_end()
                .when(mode != AppearanceMode::Dark, |row| row.child(self.light_theme_control(cx)))
                .when(mode != AppearanceMode::Light, |row| row.child(self.dark_theme_control(cx)))
                .child(customize);
            push(theme, SettingRow::new(theme, controls).render(cx));
            if let Some(editor) = &self.theme_editor {
                push("theme-editor", editor.render(prefs, palette, cx));
            }
        }
        if matches(card, wallpaper::LABEL) {
            push(wallpaper::LABEL, self.wallpaper.controls(palette, cx));
            if let Some([follow, blur, mask, opacity]) = self.wallpaper.adjustment_rows(palette, cx) {
                push(wallpaper::FOLLOW, follow);
                push(wallpaper::BLUR, blur);
                push(wallpaper::MASK, mask);
                push(wallpaper::OPACITY, opacity);
            }
        }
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
            push(WIDTH_LABEL, SettingRow::new(WIDTH_LABEL, controls).render(cx));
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

    fn light_theme_control(&self, cx: &Context<Self>) -> impl IntoElement {
        let selected = self.settings.theme.light();
        SettingsChoice::new(
            "light-theme",
            LIGHT_LABEL,
            LightTheme::ALL.map(|preset| ThemeOption {
                preset,
                label: preset.label(),
                palette: Palette::for_preset(&self.settings.theme, ThemePreset::Light(preset)),
            }),
            (selected, selected.label()),
            |view: &mut SettingsView, preset, window, cx| {
                view.edit_settings(window, cx, |settings| settings.theme.set_light(preset));
                if view.theme_editor.is_some() && view.settings_error.is_none() {
                    view.edit_theme(ThemeMode::Light, window, cx);
                }
            },
            cx,
        )
        .dropdown(theme_width(self.settings.theme.mode()))
    }

    fn dark_theme_control(&self, cx: &Context<Self>) -> impl IntoElement {
        let selected = self.settings.theme.dark();
        SettingsChoice::new(
            "dark-theme",
            DARK_LABEL,
            DarkTheme::ALL.map(|preset| ThemeOption {
                preset,
                label: preset.label(),
                palette: Palette::for_preset(&self.settings.theme, ThemePreset::Dark(preset)),
            }),
            (selected, selected.label()),
            |view: &mut SettingsView, preset, window, cx| {
                view.edit_settings(window, cx, |settings| settings.theme.set_dark(preset));
                if view.theme_editor.is_some() && view.settings_error.is_none() {
                    view.edit_theme(ThemeMode::Dark, window, cx);
                }
            },
            cx,
        )
        .dropdown(theme_width(self.settings.theme.mode()))
    }
}
