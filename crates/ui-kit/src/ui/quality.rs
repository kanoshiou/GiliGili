use app_core::streams::{AudioQuality, VideoQuality};
use media_core::playback::{EnhancementState, EnhancementTier};

pub const ENHANCEMENT_TIERS: [(EnhancementTier, &str); 2] = [
    (EnhancementTier::Performance, "性能"),
    (EnhancementTier::Quality, "质量"),
];

pub fn enhancement_status(state: EnhancementState) -> Option<&'static str> {
    use EnhancementState::*;
    match state {
        Off | Submitted => None,
        Pending => Some("准备中"),
        Direct => Some("原画直出"),
        Bypassed => Some("放大倍率不足"),
        Unavailable => Some("当前不可用"),
        Failed => Some("加载失败，使用原画"),
        Recovered => Some("已使用备用方案"),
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
