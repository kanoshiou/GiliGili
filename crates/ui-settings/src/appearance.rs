use gpui_kit::{
    AnyElement, App, Context, Div, IntoElement, Rems, SharedString, Stateful, Window,
    component::{searchable_list::SearchableListItem},
    div,
    prelude::*,
    relative, rems, rgb,
};

use crate::{
    Card, InterfaceFonts, SettingsView,
    controls::{disclosure_button, segmented, segmented_control},
    preferences::{AppearanceMode, CardDensity, DarkTheme, LightTheme},
    ui::Palette,
};

use ui_kit::ui::settings::{SettingRow, SettingsChoice, action_flow};

const MODE_LABEL: &str = "外观模式";
const LIGHT_LABEL: &str = "浅色主题";
const DARK_LABEL: &str = "深色主题";
const SELECT_WIDTH: Rems = rems(200. / 14.);

const THEME_LABEL: &str = "主题配色";
const DENSITY_LABEL: &str = "卡片密度";
const WIDTH_LABEL: &str = "卡片最小宽度";

pub(super) fn matches_display(title: &str, query: &str) -> bool {
    let matches = |label: &str| label.to_lowercase().contains(query);
    let palette = matches(THEME_LABEL);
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
            .size(rems(12. / 14.))
            .flex_none()
            .border_1()
            .border_color(rgb(self.palette.border))
            .bg(rgb(self.palette.background))
            .child(div().w(relative(0.5)).h_full().bg(rgb(self.palette.accent)));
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
        let mut push =
            |title: &'static str, row: SettingRow| rows.push((card, row.render(cx).id(title)));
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
            push(MODE_LABEL, SettingRow::new(MODE_LABEL, control));
        }
        let theme = match mode {
            AppearanceMode::Light => LIGHT_LABEL,
            AppearanceMode::Dark => DARK_LABEL,
            AppearanceMode::System => THEME_LABEL,
        };
        if matches(card, theme) {
            let controls = action_flow()
                .max_w_full()
                .justify_end()
                .when(mode != AppearanceMode::Dark, |row| row.child(self.light_theme_control(cx)))
                .when(mode != AppearanceMode::Light, |row| row.child(self.dark_theme_control(cx)));
            push(theme, SettingRow::new(theme, controls));
        }
        let font = "界面字体";
        if matches(card, font) {
            let note = cx.global::<InterfaceFonts>().restart_needed().then_some("需重启生效");
            push(
                font,
                SettingRow::new(font, self.interface_font_controls(cx))
                    .status(note.map(|text| text.into_any_element())),
            );
        }
        let scale = "界面缩放";
        if matches(card, scale) {
            push(scale, SettingRow::new(scale, self.scale_controls(cx)));
        }
        let show_density = matches(card, DENSITY_LABEL);
        if show_density {
            push(
                DENSITY_LABEL,
                SettingRow::new(DENSITY_LABEL, self.density_controls(palette, cx)),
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
            push(WIDTH_LABEL, SettingRow::new(WIDTH_LABEL, controls));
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
            .when(density.is_none(), |button| button.text_color(rgb(palette.accent)))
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
                palette: Palette::for_light(preset),
            }),
            (selected, selected.label()),
            |view: &mut SettingsView, preset, window, cx| {
                view.edit_settings(window, cx, |settings| settings.theme.set_light(preset));
            },
            cx,
        )
        .dropdown(SELECT_WIDTH)
    }

    fn dark_theme_control(&self, cx: &Context<Self>) -> impl IntoElement {
        let selected = self.settings.theme.dark();
        SettingsChoice::new(
            "dark-theme",
            DARK_LABEL,
            DarkTheme::ALL.map(|preset| ThemeOption {
                preset,
                label: preset.label(),
                palette: Palette::for_dark(preset),
            }),
            (selected, selected.label()),
            |view: &mut SettingsView, preset, window, cx| {
                view.edit_settings(window, cx, |settings| settings.theme.set_dark(preset));
            },
            cx,
        )
        .dropdown(SELECT_WIDTH)
    }
}
