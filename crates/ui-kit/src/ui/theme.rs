mod fonts;

pub use fonts::{InterfaceFonts, PreparedInterfaceFonts};

use std::time::Duration;

use app_core::segments::Category;
use gpui_kit::{
    AnyElement, App, Global, IntoElement, RenderScope, Rgba, Window,
    base::{self, ScrollbarEntrance, ScrollbarMode, ScrollbarStyles},
    black,
    component::{Theme, ThemeMode},
    px, rgb,
};

use ui_core::{
    preferences::{DarkTheme, LightTheme, ThemeSettings},
    services::CurrentSettings,
};

pub const BACKGROUND: u32 = 0xfaf9f6;
pub const INK: u32 = 0x24292d;
pub const MUTED: u32 = 0x585f65;
pub const BORDER: u32 = shade(BACKGROUND, 0x000000, 9);
const ACCENT: u32 = 0x5ab8ff;
pub const SCROLLBAR_TRACK_WIDTH: f32 = 12.;
const ACCENT_INK: u32 = 0x102735;

pub fn segment_color(category: Category) -> Rgba {
    rgb(match category {
        Category::Sponsor => 0x26956c,
        Category::Selfpromo => 0xc86298,
        Category::ExclusiveAccess => 0xaa6949,
        Category::Interaction => 0x976ed1,
        Category::PoiHighlight => 0x3b89cc,
        Category::Intro => 0xba8133,
        Category::Outro => 0xc76b57,
        Category::Preview => 0x647fc8,
        Category::Padding => 0x858b95,
        Category::Filler => 0x8b902e,
        Category::MusicOfftopic => 0x319191,
        Category::Jumpscare => 0xd25669,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PrimaryColor {
    hover: u32,
    active: u32,
    on_fill: u32,
}

impl PrimaryColor {
    const BLUE: Self = Self {
        hover: 0x6cc4ff,
        active: 0x489bd9,
        on_fill: ACCENT_INK,
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StatusColor {
    pub ink: u32,
    pub tint: u32,
    pub on_fill: u32,
}

impl StatusColor {
    const fn new(ink: u32, tint: u32, on_fill: u32) -> Self {
        Self { ink, tint, on_fill }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    mode: ThemeMode,
    pub background: u32,
    pub chrome: u32,
    pub popover: u32,
    pub surface: u32,
    pub input: u32,
    pub ink: u32,
    pub muted: u32,
    pub meta: u32,
    pub border: u32,
    pub accent: u32,
    pub hover: u32,
    pub pressed: u32,
    pub selection: u32,
    pub scrollbar_hover: u32,
    pub danger: StatusColor,
    pub warning: StatusColor,
    pub success: StatusColor,
    pub info: StatusColor,
    primary: PrimaryColor,
    danger_hover: u32,
    danger_active: u32,
}

impl Palette {
    pub const LIGHT: Self = Self::for_light(LightTheme::DEFAULT);

    const WARM: Self = Self {
        mode: ThemeMode::Light,
        background: BACKGROUND,
        chrome: 0xefeeea,
        popover: 0xffffff,
        surface: BACKGROUND,
        input: 0x888880,
        ink: INK,
        muted: MUTED,
        meta: 0x626c75,
        border: BORDER,
        accent: 0x165d95,
        hover: 0xe8e7e1,
        pressed: 0xdfded7,
        selection: 0xdeeefc,
        scrollbar_hover: MUTED,
        danger: StatusColor::new(0x973740, 0xf5e6e5, 0xfff8f7),
        warning: StatusColor::new(0x7c5117, 0xf5eddc, 0xfffaf1),
        success: StatusColor::new(0x2d634a, 0xe7efe8, 0xf7fbf7),
        info: StatusColor::new(0x2a5e83, 0xe6eff5, 0xf7fbff),
        primary: PrimaryColor {
            hover: 0x226da5,
            active: 0x124f80,
            on_fill: 0xffffff,
        },
        danger_hover: 0xa2444a,
        danger_active: 0x843038,
    };

    const COOL: Self = {
        let accent = 0x4148a3;
        Self {
            background: 0xf3f5f8,
            chrome: 0xe8edf3,
            popover: 0xfcfdff,
            surface: 0xf7f9fc,
            input: 0x737f91,
            ink: 0x212a38,
            muted: 0x4f5c70,
            meta: 0x57657b,
            border: shade(0xf3f5f8, 0x000000, 9),
            accent,
            hover: 0xe1e7ef,
            pressed: 0xd3dce8,
            selection: 0xdfe4fb,
            scrollbar_hover: 0x536179,
            primary: PrimaryColor {
                hover: 0x4d55b4,
                active: 0x353c8b,
                on_fill: 0xffffff,
            },
            ..Self::WARM
        }
    };

    pub const DARK: Self = Self {
        mode: ThemeMode::Dark,
        background: 0x202429,
        chrome: 0x191d21,
        popover: 0x292e34,
        surface: 0x22272c,
        input: 0x727b85,
        ink: 0xeceff1,
        muted: 0x9ca3af,
        meta: 0x8b949f,
        border: 0x343a42,
        accent: ACCENT,
        hover: 0x2c3239,
        pressed: 0x383f47,
        selection: 0x243b4d,
        scrollbar_hover: 0xaab3bd,
        danger: StatusColor::new(0xf39c9d, 0x3b282d, 0x291316),
        warning: StatusColor::new(0xe9bd73, 0x392f21, 0x2b2012),
        success: StatusColor::new(0x90c5a1, 0x26382f, 0x12261a),
        info: StatusColor::new(0x96bede, 0x253644, 0x142331),
        primary: PrimaryColor::BLUE,
        danger_hover: 0xf6aeae,
        danger_active: 0xdf898e,
    };

    const BLACK: Self = Self {
        background: 0x000000,
        chrome: 0x000000,
        popover: 0x151719,
        surface: 0x0d0f11,
        hover: 0x1b1e22,
        pressed: 0x282d33,
        ..Self::DARK
    };

    pub fn on_accent(self) -> u32 {
        self.primary.on_fill
    }

    pub fn player(self) -> Self {
        let accent = if self.mode.is_dark() {
            self.accent
        } else {
            shade(self.accent, 0xffffff, 46)
        };
        Self {
            background: player::STRIP,
            chrome: player::STRIP,
            popover: Self::DARK.popover,
            surface: Self::DARK.surface,
            ink: player::INK,
            border: player::BORDER,
            accent,
            hover: player::HOVER,
            pressed: player::PRESSED,
            selection: shade(player::STRIP, accent, 20),
            primary: PrimaryColor {
                hover: shade(accent, 0xffffff, 13),
                active: shade(accent, 0x000000, 10),
                on_fill: ACCENT_INK,
            },
            ..Self::DARK
        }
    }

    pub const fn is_dark(self) -> bool {
        matches!(self.mode, ThemeMode::Dark)
    }

    pub fn current(window: &Window, cx: &App) -> Self {
        Self::for_theme(cx.global::<CurrentSettings>().0.theme, window)
    }

    pub const fn for_light(theme: LightTheme) -> Self {
        match theme {
            LightTheme::Cool => Self::COOL,
            LightTheme::Warm => Self::WARM,
        }
    }

    pub fn for_dark(theme: DarkTheme) -> Self {
        match theme {
            DarkTheme::Default => Self::DARK,
            DarkTheme::Black => Self::BLACK,
        }
    }

    pub fn for_theme(theme: ThemeSettings, window: &Window) -> Self {
        Self::for_mode(theme, theme.effective_mode(window.appearance()))
    }

    fn for_mode(theme: ThemeSettings, mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::for_light(theme.light()),
            ThemeMode::Dark => Self::for_dark(theme.dark()),
        }
    }
}

pub fn apply(theme: ThemeSettings, window: &Window, family: &str, cx: &mut App) {
    let mode = theme.effective_mode(window.appearance());
    let palette = Palette::for_mode(theme, mode);
    if Theme::global(cx).mode != mode {
        Theme::change(mode, None, cx);
    }
    Theme::update(cx, |theme| {
        theme.font_family = family.to_owned().into();
        theme.font_size = px(14.);
        theme.radius = px(4.);
        theme.radius_lg = px(6.);
        theme.window_radius = px(0.);
        theme.focus_ring = false;
        theme.scrollbar_mode = ScrollbarMode::Hover;
        theme.notification.autohide_timeout = Duration::from_secs(3);

        apply_colors(theme, palette);
    });
    let player_palette = palette.player();
    cx.set_global(PlayerTheme {
        standard: dark_scope(player_palette, false, cx),
        sidebar: dark_scope(player_palette, true, cx),
    });
    cx.set_global(GalleryTheme(dark_scope(Palette::DARK, false, cx)));

    let base = base::Theme::global_mut(cx);
    let transparent = gpui_kit::transparent_black();
    let thumb = |style: base::ScrollbarThumbStyle, active| {
        style
            .bg(rgb(if active {
                palette.scrollbar_hover
            } else {
                palette.input
            }))
            .width(px(if active { 6. } else { 4. }))
            .radius(px(if active { 3. } else { 2. }))
            .min_length(px(28.))
            .inset(px(2.))
    };
    let track = |style: base::ScrollbarTrackStyle| {
        style
            .width(px(SCROLLBAR_TRACK_WIDTH))
            .bg(transparent)
            .border_color(transparent)
    };
    let styles = ScrollbarStyles::default()
        .track(track)
        .track_hover(track)
        .track_active(track)
        .thumb(|style| thumb(style, false))
        .thumb_hover(|style| thumb(style, true))
        .thumb_active(|style| thumb(style, true));
    let motion = base.scrollbar.motion().clone().with_entrance(ScrollbarEntrance::Fade);
    base.scrollbar = base.scrollbar.clone().with_styles(styles).with_motion(motion);

    let mut edge = base.clone();
    edge.scrollbar = edge
        .scrollbar
        .with_mode(ScrollbarMode::Hover)
        .with_motion(motion.with_idle(Duration::ZERO));
    cx.set_global(EdgeScrollbarTheme(RenderScope::default().with_global(edge)));
}

pub struct EdgeScrollbarTheme(RenderScope);

impl Global for EdgeScrollbarTheme {}

impl EdgeScrollbarTheme {
    pub fn scope(child: impl IntoElement, cx: &App) -> AnyElement {
        cx.global::<Self>().0.wrap(child)
    }
}

pub struct PlayerTheme {
    standard: RenderScope,
    sidebar: RenderScope,
}

impl Global for PlayerTheme {}

impl PlayerTheme {
    pub fn scope(child: impl IntoElement, cx: &App) -> AnyElement {
        cx.global::<Self>().standard.wrap(child)
    }

    pub fn sidebar_scope(child: impl IntoElement, cx: &App) -> AnyElement {
        cx.global::<Self>().sidebar.wrap(child)
    }
}

pub struct GalleryTheme(RenderScope);

impl Global for GalleryTheme {}

impl GalleryTheme {
    pub fn scope(child: impl IntoElement, cx: &App) -> AnyElement {
        cx.global::<Self>().0.wrap(child)
    }
}

fn dark_scope(palette: Palette, compact_scrollbars: bool, cx: &App) -> RenderScope {
    let mut theme = Theme::global(cx).clone();
    if !theme.is_dark() {
        theme.colors = *gpui_kit::component::theme::ThemeColor::dark();
        theme.mode = ThemeMode::Dark;
    }
    apply_colors(&mut theme, palette);
    theme.tokens = theme.colors.into();
    let mut base = theme.base_theme();
    if compact_scrollbars {
        let active_thumb = |style: base::ScrollbarThumbStyle| style.width(px(4.)).radius(px(2.));
        let styles = base
            .scrollbar
            .styles()
            .clone()
            .thumb(|style| style.width(px(3.)).radius(px(1.5)))
            .thumb_hover(active_thumb)
            .thumb_active(active_thumb);
        base.scrollbar = base.scrollbar.with_styles(styles);
    }
    RenderScope::default().with_global(base).with_global(theme)
}

const fn shade(color: u32, toward: u32, percent: u32) -> u32 {
    const fn channel(color: u32, toward: u32, shift: u32, percent: u32) -> u32 {
        let a = (color >> shift) & 0xff;
        let b = (toward >> shift) & 0xff;
        ((a * (100 - percent) + b * percent + 50) / 100) << shift
    }
    channel(color, toward, 16, percent)
        | channel(color, toward, 8, percent)
        | channel(color, toward, 0, percent)
}

fn apply_colors(theme: &mut Theme, palette: Palette) {
    let colors = &mut theme.colors;
    let background = rgb(palette.background).into();
    let chrome = rgb(palette.chrome).into();
    let ink = rgb(palette.ink).into();
    let muted = rgb(palette.muted).into();
    let border = if palette.is_dark() {
        rgb(palette.border).into()
    } else {
        black().opacity(0.09)
    };
    let hover = rgb(palette.hover).into();
    let pressed = rgb(palette.pressed).into();
    let selection = rgb(palette.selection).into();
    let accent = rgb(palette.accent).into();

    colors.background = background;
    colors.list = background;
    colors.list_even = background;
    colors.tab_bar = background;
    colors.tab = background;
    colors.tab_active = background;
    colors.tab_bar_segmented = if palette.is_dark() {
        hover
    } else {
        black().opacity(0.05)
    };
    colors.title_bar = chrome;
    colors.sidebar = chrome;
    colors.popover = rgb(palette.popover).into();
    colors.muted = rgb(palette.surface).into();
    colors.button = colors.muted;
    colors.border = border;
    colors.title_bar_border = border;
    colors.sidebar_border = border;
    colors.input = rgb(palette.input).into();
    colors.scrollbar = gpui_kit::transparent_black();
    colors.scrollbar_thumb = colors.input;
    colors.scrollbar_thumb_hover = rgb(palette.scrollbar_hover).into();
    colors.foreground = ink;
    colors.sidebar_foreground = ink;
    colors.popover_foreground = ink;
    colors.button_foreground = ink;
    colors.secondary_foreground = ink;
    colors.button_secondary_foreground = ink;
    colors.accent_foreground = ink;
    colors.muted_foreground = muted;
    colors.tab_foreground = muted;
    colors.accent = hover;
    colors.secondary = hover;
    colors.button_secondary = hover;
    colors.button_hover = hover;
    colors.secondary_hover = hover;
    colors.button_secondary_hover = pressed;
    colors.list_hover = hover;
    colors.skeleton = hover;
    colors.button_active = pressed;
    colors.secondary_active = pressed;
    colors.button_secondary_active = pressed;
    colors.selection = selection;
    colors.sidebar_accent = selection;
    colors.list_active = selection;
    colors.link = accent;
    colors.link_hover = accent;
    colors.link_active = accent;
    colors.sidebar_accent_foreground = accent;
    colors.tab_active_foreground = accent;
    colors.list_active_border = accent;
    colors.list_highlight_foreground = accent;
    colors.ring = accent;
    colors.caret = accent;
    colors.primary = accent;
    colors.primary_hover = rgb(palette.primary.hover).into();
    colors.primary_active = rgb(palette.primary.active).into();
    colors.primary_foreground = rgb(palette.primary.on_fill).into();
    colors.button_primary = colors.primary;
    colors.button_primary_hover = colors.primary_hover;
    colors.button_primary_active = colors.primary_active;
    colors.button_primary_foreground = colors.primary_foreground;
    colors.progress_bar = colors.primary;
    colors.slider_thumb = accent;
    colors.sidebar_primary = colors.primary;
    colors.sidebar_primary_foreground = colors.primary_foreground;

    colors.danger = rgb(palette.danger.ink).into();
    colors.danger_foreground = rgb(palette.danger.on_fill).into();
    colors.danger_hover = rgb(palette.danger_hover).into();
    colors.danger_active = rgb(palette.danger_active).into();
    colors.button_danger = colors.danger;
    colors.button_danger_foreground = colors.danger_foreground;
    colors.button_danger_hover = colors.danger_hover;
    colors.button_danger_active = colors.danger_active;
    colors.warning = rgb(palette.warning.ink).into();
    colors.warning_foreground = rgb(palette.warning.on_fill).into();
    colors.warning_hover = colors.warning;
    colors.warning_active = colors.warning;
    colors.button_warning = colors.warning;
    colors.button_warning_foreground = colors.warning_foreground;
    colors.button_warning_hover = colors.warning;
    colors.button_warning_active = colors.warning;
    colors.success = rgb(palette.success.ink).into();
    colors.success_foreground = rgb(palette.success.on_fill).into();
    colors.success_hover = colors.success;
    colors.success_active = colors.success;
    colors.button_success = colors.success;
    colors.button_success_foreground = colors.success_foreground;
    colors.button_success_hover = colors.success;
    colors.button_success_active = colors.success;
    colors.info = rgb(palette.info.ink).into();
    colors.info_foreground = rgb(palette.info.on_fill).into();
    colors.info_hover = colors.info;
    colors.info_active = colors.info;
    colors.button_info = colors.info;
    colors.button_info_foreground = colors.info_foreground;
    colors.button_info_hover = colors.info;
    colors.button_info_active = colors.info;
}

pub mod player {
    pub const CANVAS: u32 = 0x0d0f11;
    pub const STRIP: u32 = 0x14171b;
    pub const OVERLAY: u32 = 0x14171bdb;
    pub const INK: u32 = 0xf7f7f8;
    pub const TRACK: u32 = 0x484f59;
    pub const HOVER: u32 = 0x424852;
    pub const PRESSED: u32 = 0x515963;
    pub const BORDER: u32 = 0x363d44;
}

pub const COVER_TIME: u32 = 0x111315d9;
