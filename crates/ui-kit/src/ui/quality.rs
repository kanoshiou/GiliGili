use app_core::streams::{AudioQuality, VideoQuality};
use gpui_kit::{
    AnyElement, App, IntoElement, SharedString, Window, component::searchable_list::SearchableListItem,
    div, prelude::*,
};
use media_core::playback::{EnhancementState, SuperResolution};
use ui_core::preferences::media::EnhancementPreset;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnhancementChoice {
    pub preset: Option<EnhancementPreset>,
    name: &'static str,
    detail: Option<&'static str>,
}

impl EnhancementChoice {
    pub fn options(automatic: Option<SuperResolution>) -> impl Iterator<Item = Self> {
        use SuperResolution::*;
        let fixed = |mode: SuperResolution| Self {
            preset: Some(EnhancementPreset::Fixed(mode)),
            name: mode.label(),
            detail: match mode {
                Apple => Some("macOS 26+"),
                _ => mode.high_load().then_some("高负载"),
            },
        };
        let detail = match automatic {
            Some(Adaptive) | None if cfg!(target_os = "macos") => "按分辨率",
            Some(mode) => mode.label(),
            None => "按内容",
        };
        let auto = Self {
            preset: Some(EnhancementPreset::Automatic),
            name: "自动",
            detail: Some(detail),
        };
        let modes = if automatic == Some(Efficiency) {
            [Efficiency, Quality, Fsrcnnx, Eco, Text, Fsr]
        } else {
            [Fsrcnnx, Eco, Text, Efficiency, Quality, Fsr]
        };
        [
            fixed(Off),
            auto,
            #[cfg(target_os = "macos")]
            fixed(Apple),
        ]
        .into_iter()
        .chain(modes.map(fixed))
    }

    pub fn follow(name: &'static str, mode: SuperResolution) -> Self {
        Self { preset: None, name, detail: Some(mode.label()) }
    }

    fn content(self, menu: bool) -> gpui_kit::Div {
        let detail = self.detail.filter(|_| menu || self.preset.is_none());
        div()
            .flex()
            .items_center()
            .min_w_0()
            .w_full()
            .gap_2()
            .child(div().flex_none().child(self.name))
            .when_some(detail, |row, detail| {
                row.child(
                    div()
                        .ml_auto()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .opacity(0.7)
                        .child(detail),
                )
            })
    }
}

impl SearchableListItem for EnhancementChoice {
    type Value = Option<EnhancementPreset>;

    fn value(&self) -> &Self::Value {
        &self.preset
    }

    fn title(&self) -> SharedString {
        self.detail
            .map_or_else(|| self.name.into(), |detail| format!("{} · {detail}", self.name).into())
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(self.content(false).into_any_element())
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.content(true)
    }
}

pub fn enhancement_status(state: EnhancementState) -> Option<&'static str> {
    use EnhancementState::*;
    match state {
        Off | Submitted => None,
        Pending => Some("准备中"),
        Direct => Some("原画直出"),
        Bypassed => Some("放大倍率不足"),
        Unavailable => Some("当前不可用"),
        Failed => Some("加载失败，使用原画"),
        Recovered => Some("已改用 FSRCNNX 8"),
    }
}

pub fn video_label(id: u32, fallback: &str) -> &str {
    match VideoQuality::from_code(id) {
        Some(VideoQuality::P8k) => "8K",
        Some(VideoQuality::Hdr) => "HDR",
        Some(VideoQuality::P4k) => "4K",
        Some(VideoQuality::P1080p60) => "1080P60",
        Some(VideoQuality::P1080High) => "1080P+",
        Some(VideoQuality::P1080) => "1080P",
        Some(VideoQuality::P720p60) => "720P60",
        Some(VideoQuality::P720) => "720P",
        Some(VideoQuality::P480) => "480P",
        Some(VideoQuality::P360) => "360P",
        Some(VideoQuality::P240) => "240P",
        _ => fallback,
    }
}

pub fn audio_label(id: u32, fallback: &str) -> &str {
    match AudioQuality::from_code(id) {
        Some(AudioQuality::HiRes) => "Hi-Res 无损",
        Some(AudioQuality::Kbps192) => "高音质",
        Some(AudioQuality::Kbps132) => "标准音质",
        Some(AudioQuality::Kbps64) => "省流音质",
        _ => fallback,
    }
}

pub fn nominal_audio_bitrate(id: u32) -> Option<&'static str> {
    match AudioQuality::from_code(id)? {
        quality @ (AudioQuality::Kbps192 | AudioQuality::Kbps132 | AudioQuality::Kbps64) => {
            Some(quality.label())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enhancement_choices_distinguish_inheritance_from_automatic_and_fixed_presets() {
        use SuperResolution::*;
        for mode in [Efficiency, Fsrcnnx] {
            let follow = EnhancementChoice::follow("跟随设置", mode);
            let choices = EnhancementChoice::options(Some(mode)).collect::<Vec<_>>();
            assert_eq!(follow.preset, None);
            assert_eq!(choices[1].preset, Some(EnhancementPreset::Automatic));
            assert_eq!(choices[1].detail, follow.detail);
            let first = choices.iter().find(|item| {
                matches!(item.preset, Some(EnhancementPreset::Fixed(Efficiency | Fsrcnnx)))
            });
            assert_eq!(first.and_then(|item| item.preset), Some(EnhancementPreset::Fixed(mode)));
            for fixed in SuperResolution::ALL {
                let mut items = choices
                    .iter()
                    .filter(|entry| entry.preset == Some(EnhancementPreset::Fixed(fixed)));
                let hint = match fixed {
                    Apple => Some("macOS 26+"),
                    Fsrcnnx | Quality | Text => Some("高负载"),
                    _ => None,
                };
                assert_eq!(items.next().map(|item| item.detail), Some(hint));
                assert!(items.next().is_none());
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn inherited_automatic_mode_is_distinct_from_a_temporary_override() {
        let follow = EnhancementChoice::follow("跟随设置", SuperResolution::Adaptive);
        let auto = EnhancementChoice::options(Some(SuperResolution::Adaptive))
            .nth(1)
            .unwrap();
        assert_eq!(follow.title(), "跟随设置 · 自动");
        assert_eq!(auto.title(), "自动 · 按分辨率");
    }

    #[test]
    fn keeps_stream_labels_consistent() {
        assert_eq!(video_label(VideoQuality::P1080High.code(), "高清"), "1080P+");
        assert_eq!(video_label(u32::MAX, "其他画质"), "其他画质");

        for (quality, label, bitrate) in [
            (AudioQuality::Kbps192, "高音质", Some("192 kbps")),
            (AudioQuality::Kbps132, "标准音质", Some("132 kbps")),
            (AudioQuality::Kbps64, "省流音质", Some("64 kbps")),
            (AudioQuality::HiRes, "Hi-Res 无损", None),
            (AudioQuality::Dolby, "杜比全景声", None),
        ] {
            assert_eq!(audio_label(quality.code(), "杜比全景声"), label);
            assert_eq!(nominal_audio_bitrate(quality.code()), bitrate);
        }
    }
}
