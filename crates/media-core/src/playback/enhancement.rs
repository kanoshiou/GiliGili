use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use video_frame::{Presentation, VideoRange};

use super::PlaybackStats;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EnhancementPreset {
    #[default]
    #[serde(alias = "off")]
    Original,
    #[serde(alias = "adaptive", alias = "apple")]
    Automatic,
    #[serde(alias = "fsr")]
    Eco,
    #[serde(alias = "fsrcnnx", alias = "text")]
    General,
    #[serde(alias = "efficiency", alias = "quality")]
    Anime,
}

impl EnhancementPreset {
    pub const ALL: [Self; 5] = [Self::Original, Self::Automatic, Self::Eco, Self::General, Self::Anime];

    pub fn mode(self) -> SuperResolution {
        match self {
            Self::Original => SuperResolution::Off,
            Self::Automatic => SuperResolution::Automatic,
            Self::Eco => SuperResolution::Eco,
            Self::General => SuperResolution::Fsrcnnx,
            Self::Anime => SuperResolution::Quality,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HdrOutput {
    Off,
    #[default]
    Auto,
    Expand,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SuperResolution {
    #[default]
    Off,
    Automatic,
    Apple,
    Fsr,
    Fsrcnnx,
    Eco,
    Text,
    Efficiency,
    Quality,
}

impl SuperResolution {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "原画",
            Self::Automatic => "自动",
            Self::Apple => "Apple 低延迟",
            Self::Fsr => "AMD FSR 1.0",
            Self::Fsrcnnx => "通用增强",
            Self::Eco => "省电",
            Self::Text => "文字增强",
            Self::Efficiency => "Anime4K 性能",
            Self::Quality => "动漫增强",
        }
    }

    pub fn lighter(self) -> Self {
        match self {
            Self::Quality => Self::Efficiency,
            Self::Text => Self::Fsrcnnx,
            Self::Fsrcnnx => Self::Eco,
            Self::Automatic | Self::Fsr => Self::Eco,
            Self::Apple | Self::Efficiency | Self::Eco | Self::Off => Self::Off,
        }
    }

    pub fn fits(self, source: [u32; 2], output: [u32; 2], limit: u32) -> bool {
        if output.into_iter().any(|axis| axis > limit) {
            return false;
        }
        let doubled = matches!(self, Self::Efficiency | Self::Quality | Self::Fsrcnnx | Self::Text);
        !doubled || source.into_iter().all(|axis| axis <= limit / 2)
    }

    pub fn needs_upscale(self, source: [u32; 2], output: [u32; 2]) -> bool {
        let threshold = match self {
            Self::Off => return false,
            Self::Automatic | Self::Apple | Self::Eco | Self::Fsr => 10,
            Self::Efficiency | Self::Quality => 12,
            Self::Fsrcnnx | Self::Text => 13,
        };
        source
            .into_iter()
            .zip(output)
            .all(|(input, target)| input > 0 && u64::from(target) * 10 > u64::from(input) * threshold)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnhancementPipeline {
    D3d11,
    Bilinear,
    Preset(SuperResolution),
    FsrcnnxCfl,
    ArtCnn,
    ArtCnnCfl,
    Anime4kX2S,
    Anime4kX2M,
    Spatial([u32; 2]),
}

impl EnhancementPipeline {
    pub fn adaptive(source: [u32; 2], target: [u32; 2]) -> Option<Self> {
        if source.into_iter().zip(target).any(|(s, t)| s == 0 || t <= s) {
            return None;
        }
        let short = source[0].min(source[1]);
        let long = source[0].max(source[1]);
        if long > 1920 || short > 1080 {
            return None;
        }
        if short <= 540 && long <= 960 {
            return Some(Self::Preset(SuperResolution::Apple));
        }
        if short <= 720 {
            let [w, h] = source.map(|v| v * 3 / 2);
            return Some(Self::Spatial([target[0].min(w), target[1].min(h)]));
        }
        Some(Self::Spatial(target))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Preset(SuperResolution::Fsrcnnx) => "FSRCNNX 8",
            Self::D3d11 => "D3D11 自适应锐化",
            Self::Bilinear => "双线性缩放",
            Self::Preset(SuperResolution::Quality) => "Anime4K 质量",
            Self::Preset(mode) => mode.label(),
            Self::FsrcnnxCfl => "FSRCNNX 8 + CfL",
            Self::ArtCnn => "ArtCNN C4F16",
            Self::ArtCnnCfl => "ArtCNN C4F16 + CfL",
            Self::Anime4kX2S => "Anime4K ×2 S",
            Self::Spatial(_) => "Metal 空间缩放",
            Self::Anime4kX2M => "Anime4K ×2 M",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FrameBackend {
    #[default]
    Pixels,
    CoreVideo,
    D3d11,
    DmaBuf,
}

#[derive(Clone, Copy, Default)]
pub struct VideoCapabilities {
    pub backend: FrameBackend,
    pub native_filters: bool,
    pub apple_unavailable: bool,
    pub compute: bool,
    pub chroma: bool,
    pub rgb: bool,
    pub bit_depth: Option<u8>,
    pub range: Option<super::DynamicRange>,
}

impl VideoCapabilities {
    pub fn presentation(self, hdr: HdrOutput, pipeline: Option<EnhancementPipeline>) -> Presentation {
        use super::DynamicRange::*;
        let range = match (self.backend, hdr, self.range) {
            (FrameBackend::Pixels, _, _) | (_, HdrOutput::Off, _) => VideoRange::Sdr,
            (_, _, Some(Pq | Hdr10 | Hlg)) => VideoRange::Pq,
            (_, HdrOutput::Expand, Some(Sdr)) => VideoRange::Expand,
            _ => VideoRange::Sdr,
        };
        Presentation {
            range,
            sharpen: matches!(pipeline, Some(EnhancementPipeline::D3d11)),
        }
    }

    pub fn render_size(
        self,
        pipeline: Option<EnhancementPipeline>,
        source: Option<[u32; 2]>,
        size: [u32; 2],
    ) -> [u32; 2] {
        if self.backend != FrameBackend::Pixels
            && matches!(pipeline, Some(EnhancementPipeline::D3d11 | EnhancementPipeline::Bilinear))
        {
            source.unwrap_or(size)
        } else {
            size
        }
    }

    pub fn pipeline(self, mode: SuperResolution) -> EnhancementPipeline {
        use EnhancementPipeline::*;
        use SuperResolution::*;
        match mode {
            Automatic => match self.backend {
                FrameBackend::D3d11 => D3d11,
                FrameBackend::CoreVideo | FrameBackend::DmaBuf | FrameBackend::Pixels => Preset(Fsr),
            },
            Eco => Bilinear,
            Text if self.chroma => ArtCnnCfl,
            Text => ArtCnn,
            Fsrcnnx if self.chroma => FsrcnnxCfl,
            _ => Preset(mode),
        }
    }

    pub fn select(
        self,
        mode: SuperResolution,
        source: Option<[u32; 2]>,
        size: [u32; 2],
        limit: u32,
    ) -> (EnhancementState, Option<EnhancementPipeline>) {
        use EnhancementState::*;
        use SuperResolution as Mode;
        if mode == Mode::Off {
            return (Off, None);
        }
        let Some(source) = source else {
            return (Pending, None);
        };
        if !mode.needs_upscale(source, size) {
            return (Bypassed, None);
        }
        if !mode.fits(source, size, limit) || self.rgb && matches!(mode, Mode::Text | Mode::Fsrcnnx) {
            return (Unavailable, None);
        }
        let native = self.backend == FrameBackend::CoreVideo && self.native_filters;
        if native
            && mode == Mode::Automatic
            && matches!(self.range, Some(super::DynamicRange::Pq | super::DynamicRange::Hdr10))
        {
            return (Direct, None);
        }
        let native = native
            && self.bit_depth.is_none_or(|depth| depth == 8)
            && matches!(self.range, None | Some(super::DynamicRange::Sdr));
        let fits_native = native
            && source[0].max(source[1]) <= 4096
            && u64::from(source[0]) * u64::from(source[1]) <= 1920 * 1080;
        let mode = match mode {
            Mode::Automatic if native => {
                let pipeline = match EnhancementPipeline::adaptive(source, size) {
                    Some(EnhancementPipeline::Preset(Mode::Apple)) if self.apple_unavailable => {
                        Some(EnhancementPipeline::Spatial(size))
                    }
                    other => other,
                };
                return (if pipeline.is_some() { Submitted } else { Bypassed }, pipeline);
            }
            Mode::Apple if !native => return (Unavailable, None),
            Mode::Efficiency if fits_native => {
                return (Submitted, Some(EnhancementPipeline::Anime4kX2S));
            }
            Mode::Quality if fits_native => return (Submitted, Some(EnhancementPipeline::Anime4kX2M)),
            Mode::Automatic
                if self.backend == FrameBackend::D3d11
                    && !self.rgb
                    && Mode::Fsrcnnx.fits(source, size, limit)
                    && source.into_iter().zip(size).all(|(n, out)| out >= n.saturating_mul(2)) =>
            {
                Mode::Fsrcnnx
            }
            Mode::Fsrcnnx if self.compute => Mode::Text,
            other => other,
        };
        (Submitted, Some(self.pipeline(mode)))
    }
}

impl EnhancementPipeline {
    pub fn uses_mpv(self) -> bool {
        !matches!(
            self,
            Self::D3d11
                | Self::Bilinear
                | Self::Spatial(_)
                | Self::Anime4kX2M
                | Self::Anime4kX2S
                | Self::Preset(SuperResolution::Apple)
        )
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
    fn selection_matches_frame_transport_and_texture_limits() {
        use EnhancementPipeline::*;
        use FrameBackend::{CoreVideo, DmaBuf};
        use SuperResolution::*;
        for (backend, native_filters, expected) in [
            (CoreVideo, true, Preset(Apple)),
            (CoreVideo, false, Preset(Fsr)),
            (FrameBackend::D3d11, false, D3d11),
            (DmaBuf, false, Preset(Fsr)),
        ] {
            let caps = VideoCapabilities { backend, native_filters, ..Default::default() };
            let select = |mode, size| caps.select(mode, Some([640, 360]), size, 4096).1;
            assert_eq!(select(Automatic, [960, 540]), Some(expected));
            assert_eq!(select(Automatic, [640, 360]), None);
            assert_eq!(select(Off, [1280, 720]), None);
            assert_eq!(select(Eco, [1280, 720]), Some(Bilinear));
            assert_eq!(select(Fsrcnnx, [1280, 720]), Some(Preset(Fsrcnnx)));
            assert_eq!(
                select(Quality, [1280, 720]),
                Some(if native_filters {
                    Anime4kX2M
                } else {
                    Preset(Quality)
                })
            );
        }
        let caps = VideoCapabilities {
            backend: FrameBackend::D3d11,
            chroma: true,
            ..Default::default()
        };
        assert_eq!(
            caps.select(Automatic, Some([640, 360]), [1280, 720], 4096).1,
            Some(FsrcnnxCfl)
        );
        assert_eq!(caps.select(Eco, Some([3000, 1500]), [4000, 2000], 4096).1, Some(Bilinear));
        assert_eq!(
            caps.select(Fsrcnnx, Some([3000, 1500]), [4000, 2000], 4096).0,
            EnhancementState::Unavailable
        );
    }

    #[test]
    fn automatic_keeps_pq_native_and_uses_metal_if_the_apple_scaler_is_unavailable() {
        use super::super::DynamicRange::Pq;
        let mut caps = VideoCapabilities {
            backend: FrameBackend::CoreVideo,
            native_filters: true,
            apple_unavailable: true,
            ..Default::default()
        };
        let input = Some([640, 360]);
        let output = [1280, 720];
        let select =
            |caps: VideoCapabilities| caps.select(SuperResolution::Automatic, input, output, 4096);
        assert_eq!(select(caps).1, Some(EnhancementPipeline::Spatial(output)));
        caps.range = Some(Pq);
        assert_eq!(select(caps), (EnhancementState::Direct, None));
        let anime =
            |caps: VideoCapabilities| caps.select(SuperResolution::Quality, input, output, 4096).1;
        assert_eq!(anime(caps), Some(EnhancementPipeline::Preset(SuperResolution::Quality)));
        caps.range = Some(super::super::DynamicRange::Sdr);
        caps.bit_depth = Some(10);
        assert_eq!(anime(caps), Some(EnhancementPipeline::Preset(SuperResolution::Quality)));
        caps.bit_depth = Some(8);
        assert_eq!(anime(caps), Some(EnhancementPipeline::Anime4kX2M));
        assert_eq!(
            caps.render_size(Some(EnhancementPipeline::Bilinear), input, output),
            [640, 360]
        );
        caps.backend = FrameBackend::Pixels;
        assert_eq!(caps.render_size(Some(EnhancementPipeline::Bilinear), input, output), output);
    }

    #[test]
    fn expansion_only_applies_to_known_sdr_on_shared_surfaces() {
        use super::super::DynamicRange::*;
        for backend in [FrameBackend::CoreVideo, FrameBackend::D3d11, FrameBackend::DmaBuf] {
            let range = |source, hdr| {
                VideoCapabilities { backend, range: source, ..Default::default() }
                    .presentation(hdr, None)
                    .range
            };
            assert_eq!(range(Some(Sdr), HdrOutput::Auto), VideoRange::Sdr);
            assert_eq!(range(Some(Sdr), HdrOutput::Expand), VideoRange::Expand);
            assert_eq!(range(None, HdrOutput::Expand), VideoRange::Sdr);
            for source in [Pq, Hdr10, Hlg] {
                assert_eq!(range(Some(source), HdrOutput::Expand), VideoRange::Pq);
                assert_eq!(range(Some(source), HdrOutput::Auto), VideoRange::Pq);
                assert_eq!(range(Some(source), HdrOutput::Off), VideoRange::Sdr);
            }
        }
        let fallback = VideoCapabilities { range: Some(Pq), ..Default::default() };
        assert_eq!(fallback.presentation(HdrOutput::Expand, None).range, VideoRange::Sdr);
    }

    #[test]
    fn adaptive_scaling_uses_source_and_physical_target_dimensions() {
        use EnhancementPipeline::*;
        for (source, target, expected) in [
            ([640, 360], [1280, 720], Some(Preset(SuperResolution::Apple))),
            ([854, 480], [1708, 960], Some(Preset(SuperResolution::Apple))),
            ([960, 540], [1920, 1080], Some(Preset(SuperResolution::Apple))),
            ([1280, 720], [1920, 1080], Some(Spatial([1920, 1080]))),
            ([1280, 720], [3840, 2160], Some(Spatial([1920, 1080]))),
            ([1280, 720], [1600, 900], Some(Spatial([1600, 900]))),
            ([1920, 1080], [2560, 1440], Some(Spatial([2560, 1440]))),
            ([1920, 1080], [3840, 2160], Some(Spatial([3840, 2160]))),
            ([3840, 2160], [3840, 2160], None),
            ([3840, 2160], [7680, 4320], None),
            ([1920, 1080], [1280, 720], None),
        ] {
            assert_eq!(EnhancementPipeline::adaptive(source, target), expected);
            assert_eq!(
                EnhancementPipeline::adaptive([source[1], source[0]], [target[1], target[0]]),
                match expected {
                    Some(Spatial([w, h])) => Some(Spatial([h, w])),
                    other => other,
                }
            );
        }
    }

    #[test]
    fn performance_fallback_preserves_the_preset_family() {
        use SuperResolution::*;
        assert_eq!(Quality.lighter(), Efficiency);
        assert_eq!(Efficiency.lighter(), Off);
        assert_eq!(Text.lighter(), Fsrcnnx);
        assert_eq!(Fsrcnnx.lighter(), Eco);
        assert_eq!(Automatic.lighter(), Eco);
        assert_eq!(Fsr.lighter(), Eco);
        assert_eq!(Eco.lighter(), Off);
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
