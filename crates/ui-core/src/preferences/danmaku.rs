use std::{collections::BTreeSet, num::NonZeroU64};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum BlockType {
    Scroll,
    Top,
    Bottom,
    Colored,
    Advanced,
}

pub const BLOCK_TYPES: [(BlockType, &str); 5] = [
    (BlockType::Scroll, "滚动"),
    (BlockType::Top, "顶部"),
    (BlockType::Bottom, "底部"),
    (BlockType::Colored, "彩色"),
    (BlockType::Advanced, "高级"),
];
pub const AREA_PRESETS: [u16; 4] = [25, 50, 75, 100];

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    Keyword,
    Regex,
    User,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    Keyword(String),
    Regex(String),
    User(NonZeroU64),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Prefs {
    pub enabled: bool,
    pub merge: bool,
    pub avoid_subjects: bool,
    pub font_size: u16,
    pub fullscreen_font_size: u16,
    pub font_weight: u16,
    pub outline: u16,
    pub line_height: u16,
    pub opacity: u16,
    pub area: u16,
    pub scroll_duration: u16,
    pub fixed_duration: u16,
    pub massive: bool,
    pub fixed_to_scroll: bool,
    pub fixed_speed: bool,
    pub hover_actions: bool,
    pub blocked: BTreeSet<BlockType>,
    pub cloud_level: u16,
    pub sync_rules: bool,
    pub rules: Vec<Rule>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    font_size: u16,
    fullscreen_font_size: u16,
    font_weight: u16,
    outline: u16,
    line_height: u16,
}

impl Style {
    const STANDARD: Self = Self {
        font_size: 21,
        fullscreen_font_size: 26,
        font_weight: 600,
        outline: 15,
        line_height: 16,
    };

    pub const STANDARD_OUTLINE: f32 = Self::STANDARD.outline as f32 / 10.;

    pub const PRESETS: [(Self, &'static str); 3] = [
        (
            Self {
                font_size: 18,
                fullscreen_font_size: 22,
                font_weight: 500,
                outline: 10,
                line_height: 15,
            },
            "精致",
        ),
        (Self::STANDARD, "标准"),
        (
            Self {
                font_size: 25,
                fullscreen_font_size: 32,
                font_weight: 700,
                outline: 20,
                line_height: 17,
            },
            "醒目",
        ),
    ];
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            enabled: true,
            merge: false,
            avoid_subjects: false,
            font_size: Style::STANDARD.font_size,
            fullscreen_font_size: Style::STANDARD.fullscreen_font_size,
            font_weight: Style::STANDARD.font_weight,
            outline: Style::STANDARD.outline,
            line_height: Style::STANDARD.line_height,
            opacity: 100,
            area: 50,
            scroll_duration: 70,
            fixed_duration: 40,
            massive: false,
            fixed_to_scroll: false,
            fixed_speed: false,
            hover_actions: true,
            blocked: BTreeSet::new(),
            cloud_level: 0,
            sync_rules: true,
            rules: Vec::new(),
        }
    }
}

impl Prefs {
    pub fn style(&self) -> Style {
        Style {
            font_size: self.font_size,
            fullscreen_font_size: self.fullscreen_font_size,
            font_weight: self.font_weight,
            outline: self.outline,
            line_height: self.line_height,
        }
    }

    pub fn set_style(&mut self, style: Style) {
        self.font_size = style.font_size;
        self.fullscreen_font_size = style.fullscreen_font_size;
        self.font_weight = style.font_weight;
        self.outline = style.outline;
        self.line_height = style.line_height;
    }

    pub fn has_keyword(&self, keyword: &str) -> bool {
        self.rules
            .iter()
            .any(|rule| matches!(rule, Rule::Keyword(existing) if existing == keyword))
    }

    pub fn normalize(&mut self) {
        for kind in Numeric::ALL {
            let setting = kind.setting();
            let value = setting.value(self).clamp(setting.minimum, setting.maximum);
            setting.set(self, value);
        }
    }
}

pub struct NumericSetting {
    pub label: &'static str,
    pub minimum: u16,
    pub maximum: u16,
    pub step: u16,
    pub format: fn(u16) -> String,
    read: fn(&Prefs) -> u16,
    write: fn(&mut Prefs, u16),
}

impl NumericSetting {
    pub fn value(&self, prefs: &Prefs) -> u16 {
        (self.read)(prefs)
    }

    pub fn set(&self, prefs: &mut Prefs, value: u16) {
        (self.write)(prefs, value);
    }
}

macro_rules! define_numeric_settings {
    ($($kind:ident => $field:ident, $label:literal, $min:literal..=$max:literal, $step:literal, $format:expr;)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Numeric {
            $($kind,)*
        }

        impl Numeric {
            pub const ALL: &'static [Self] = &[$(Self::$kind,)*];

            pub fn setting(self) -> NumericSetting {
                match self {
                    $(Self::$kind => NumericSetting {
                        label: $label,
                        minimum: $min,
                        maximum: $max,
                        step: $step,
                        format: $format,
                        read: |prefs| prefs.$field,
                        write: |prefs, value| prefs.$field = value,
                    },)*
                }
            }
        }
    };
}

define_numeric_settings! {
    WindowSize => font_size, "普通字号", 8..=60, 1, pixels;
    FullscreenSize => fullscreen_font_size, "全屏字号", 8..=60, 1, pixels;
    Weight => font_weight, "字重", 100..=900, 100, |v| v.to_string();
    Outline => outline, "描边强度", 0..=50, 5, |v| format!("{:.0}%", 100. * f32::from(v) / f32::from(Style::STANDARD.outline));
    LineHeight => line_height, "行高", 10..=30, 1, |v| format!("{:.1}×", f32::from(v) / 10.);
    Opacity => opacity, "不透明度", 0..=100, 5, percentage;
    Area => area, "显示区域", 10..=100, 10, percentage;
    ScrollDuration => scroll_duration, "滚动弹幕时长", 10..=200, 5, seconds;
    FixedDuration => fixed_duration, "静态弹幕时长", 10..=200, 5, seconds;
    Cloud => cloud_level, "智能云屏蔽", 0..=11, 1, cloud_level;
}

fn pixels(value: u16) -> String {
    format!("{value} px")
}

fn percentage(value: u16) -> String {
    format!("{value}%")
}

fn seconds(value: u16) -> String {
    format!("{:.1} 秒", f32::from(value) / 10.)
}

fn cloud_level(value: u16) -> String {
    if value == 0 {
        "关闭".into()
    } else {
        format!("{value} 级")
    }
}

#[cfg(test)]
mod tests {
    use super::{Prefs, Rule, Style};

    #[test]
    fn outline_strength_is_relative_to_the_standard_preset() {
        let setting = super::Numeric::Outline.setting();
        assert_eq!((setting.format)(0), "0%");
        assert_eq!((setting.format)(Prefs::default().outline), "100%");
        assert_eq!((setting.format)(30), "200%");
    }

    #[test]
    fn styles_round_trip_and_only_change_typography() {
        let mut prefs = Prefs {
            opacity: 80,
            scroll_duration: 82,
            fixed_duration: 64,
            fixed_speed: true,
            rules: vec![Rule::Keyword("剧透".into())],
            ..Prefs::default()
        };
        let original = prefs.clone();
        assert_eq!(prefs.style(), Style::STANDARD);
        for (style, _) in Style::PRESETS {
            prefs.set_style(style);
            prefs.normalize();
            assert_eq!(prefs.style(), style);
            let saved = serde_json::to_string(&prefs).unwrap();
            assert_eq!(serde_json::from_str::<Prefs>(&saved).unwrap(), prefs);
        }
        prefs.set_style(Style::STANDARD);
        assert_eq!(prefs, original);
        prefs.font_size += 1;
        assert!(!Style::PRESETS.iter().any(|(style, _)| *style == prefs.style()));
    }

    #[test]
    fn normalize_clamps_outliers_without_rounding_in_range_values() {
        let mut prefs = Prefs {
            font_size: 7,
            fullscreen_font_size: 61,
            font_weight: 950,
            outline: 51,
            line_height: 9,
            opacity: 101,
            area: 25,
            scroll_duration: 73,
            fixed_duration: 201,
            cloud_level: 12,
            ..Prefs::default()
        };

        prefs.normalize();

        assert_eq!(
            prefs,
            Prefs {
                font_size: 8,
                fullscreen_font_size: 60,
                font_weight: 900,
                outline: 50,
                line_height: 10,
                opacity: 100,
                area: 25,
                scroll_duration: 73,
                fixed_duration: 200,
                cloud_level: 11,
                ..Prefs::default()
            }
        );
    }
}
