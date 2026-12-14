use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::PlaybackStats;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SuperResolution {
    #[default]
    Off,
    Fsr,
    Fsrcnnx,
    Eco,
    Text,
    Efficiency,
    Quality,
}

impl SuperResolution {
    pub const ALL: [Self; 7] = [
        Self::Off,
        Self::Fsr,
        Self::Fsrcnnx,
        Self::Eco,
        Self::Text,
        Self::Efficiency,
        Self::Quality,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "关闭",
            Self::Fsr => "AMD FSR 1.0",
            Self::Fsrcnnx => "通用",
            Self::Eco => "通用省电",
            Self::Text => "文字增强",
            Self::Efficiency => "Anime4K 性能",
            Self::Quality => "Anime4K 质量",
        }
    }

    pub fn high_load(self) -> bool {
        matches!(self, Self::Quality | Self::Fsrcnnx | Self::Text)
    }

    pub fn lighter(self) -> Self {
        match self {
            Self::Quality => Self::Efficiency,
            Self::Text => Self::Fsrcnnx,
            Self::Fsrcnnx => Self::Eco,
            Self::Eco => Self::Fsr,
            Self::Efficiency | Self::Fsr | Self::Off => Self::Off,
        }
    }

    pub fn fits(self, source: [u32; 2], output: [u32; 2], limit: u32) -> bool {
        if output.into_iter().any(|axis| axis > limit) {
            return false;
        }
        let doubled = matches!(
            self,
            Self::Efficiency | Self::Quality | Self::Fsrcnnx | Self::Eco | Self::Text
        );
        !doubled || source.into_iter().all(|axis| axis <= limit / 2)
    }

    pub fn needs_upscale(self, source: [u32; 2], output: [u32; 2]) -> bool {
        let threshold = match self {
            Self::Off => return false,
            Self::Fsr => 10,
            Self::Efficiency | Self::Quality => 12,
            Self::Fsrcnnx | Self::Eco | Self::Text => 13,
        };
        source
            .into_iter()
            .zip(output)
            .all(|(input, target)| input > 0 && u64::from(target) * 10 > u64::from(input) * threshold)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnhancementPipeline {
    Preset(SuperResolution),
    FsrcnnxCfl,
    ArtCnn,
    ArtCnnCfl,
}

impl EnhancementPipeline {
    pub fn label(self) -> &'static str {
        match self {
            Self::Preset(SuperResolution::Fsrcnnx) => "FSRCNNX 8",
            Self::Preset(SuperResolution::Eco) => "FSRCNNX 8 + 双线性",
            Self::Preset(mode) => mode.label(),
            Self::FsrcnnxCfl => "FSRCNNX 8 + CfL",
            Self::ArtCnn => "ArtCNN C4F16",
            Self::ArtCnnCfl => "ArtCNN C4F16 + CfL",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Enhancement {
    pub requested: SuperResolution,
    pub selected: SuperResolution,
    pub state: EnhancementState,
    pub pipeline: Option<EnhancementPipeline>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EnhancementState {
    #[default]
    Off,
    Pending,
    Submitted,
    Recovered,
    Bypassed,
    Direct,
    Unavailable,
    Failed,
}

#[derive(Default)]
pub struct PerformanceMonitor {
    previous: Option<(Instant, Option<u64>)>,
    slow: u8,
}

impl PerformanceMonitor {
    pub fn overloaded(&mut self, now: Instant, stats: &PlaybackStats, fps: Option<f64>) -> bool {
        let drops = stats.output_dropped_frames;
        let Some((last, previous)) = self.previous else {
            self.previous = Some((now, drops));
            return false;
        };
        let elapsed = now.saturating_duration_since(last);
        if elapsed < Duration::from_secs(1) {
            return false;
        }
        self.previous = Some((now, drops));
        if elapsed > Duration::from_secs(3) || drops < previous {
            self.slow = 0;
            return false;
        }
        let expected = fps.filter(|v| v.is_finite() && *v > 0.);
        let missed = drops.zip(previous).map_or(0, |(n, old)| n.saturating_sub(old));
        let dropping =
            missed >= 2 && missed as f64 >= expected.unwrap_or(30.) * elapsed.as_secs_f64() * 0.05;
        let slow = stats
            .render_fps
            .zip(expected)
            .is_some_and(|(actual, target)| actual > 0. && actual < target * 0.85);
        self.slow = if dropping || slow { self.slow + 1 } else { 0 };
        if self.slow < 3 {
            return false;
        }
        *self = Self::default();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn performance_fallback_preserves_the_preset_family() {
        use SuperResolution::*;
        assert_eq!(Quality.lighter(), Efficiency);
        assert_eq!(Efficiency.lighter(), Off);
        assert_eq!(Text.lighter(), Fsrcnnx);
        assert_eq!(Fsrcnnx.lighter(), Eco);
        assert_eq!(Eco.lighter(), Fsr);
        assert_eq!(Fsr.lighter(), Off);
        assert_eq!(Off.lighter(), Off);
    }

    #[test]
    fn only_consecutive_slow_windows_trigger_a_downgrade() {
        let mut monitor = PerformanceMonitor::default();
        let start = Instant::now();
        let mut sample = |second, fps, drops| {
            monitor.overloaded(
                start + Duration::from_secs(second),
                &PlaybackStats {
                    render_fps: Some(fps),
                    output_dropped_frames: Some(drops),
                    ..Default::default()
                },
                Some(60.),
            )
        };
        assert!(!sample(0, 60., 100));
        assert!(!sample(1, 60., 104));
        assert!(!sample(1, 60., 104));
        assert!(!sample(2, 60., 108));
        assert!(!sample(3, 60., 108));
        assert!(!sample(4, 60., 112));
        assert!(!sample(5, 60., 116));
        assert!(sample(6, 60., 120));
        assert!(!sample(7, 40., 120));
        assert!(!sample(8, 40., 120));
        assert!(!sample(9, 40., 120));
        assert!(!sample(13, 40., 120));
        assert!(!sample(14, 40., 120));
        assert!(!sample(15, 40., 120));
        assert!(sample(16, 40., 120));
    }
}
