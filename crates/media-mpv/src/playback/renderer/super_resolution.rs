#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::{ffi::CString, fs, path::Path, ptr};

use libmpv2::{Mpv, events::Event};
use libmpv2_sys as sys;
use media_core::playback::{
    Enhancement, EnhancementPipeline as Pipeline, EnhancementState, PerformanceMonitor, SuperResolution,
};
use tempfile::TempDir;

use super::check;
use crate::playback::dimensions;

type Shader = (&'static str, &'static [u8]);

macro_rules! shader {
    ($path:literal) => {
        ($path, include_bytes!(concat!("shaders/", $path)) as &[u8])
    };
}

const CLAMP: Shader = shader!("Anime4K_Clamp_Highlights.glsl");
const SMALL: Shader = shader!("Anime4K_Upscale_CNN_x2_S.glsl");
const DOWN: Shader = shader!("Anime4K_AutoDownscalePre_x2.glsl");

const FSRCNNX: Shader = shader!("fsrcnnx/FSRCNNX_x2_8-0-4-1.glsl");
const CFL: Shader = shader!("CfL_Prediction.glsl");
const ART: Shader = shader!("ArtCNN_C4F16.glsl");

const ART_FRAGMENT: Shader = shader!("ArtCNN_C4F16_Fragment.glsl");

fn stages(pipeline: Pipeline, compute: bool) -> &'static [Shader] {
    match pipeline {
        Pipeline::FsrcnnxCfl => &[
            #[cfg(target_os = "macos")]
            shader!("Normalize_YUV.glsl"),
            CFL,
            FSRCNNX,
        ],
        Pipeline::ArtCnn if compute => &[ART],
        Pipeline::ArtCnnCfl if compute => &[CFL, ART],
        Pipeline::ArtCnn => &[
            #[cfg(target_os = "macos")]
            shader!("Normalize_YUV.glsl"),
            ART_FRAGMENT,
        ],
        Pipeline::ArtCnnCfl => &[
            #[cfg(target_os = "macos")]
            shader!("Normalize_YUV.glsl"),
            CFL,
            ART_FRAGMENT,
        ],
        Pipeline::Preset(mode) => match mode {
            SuperResolution::Off => &[],
            SuperResolution::Fsr => &[shader!("fsr/FSR_EASU.glsl"), shader!("fsr/FSR_RCAS.glsl")],
            SuperResolution::Fsrcnnx | SuperResolution::Eco | SuperResolution::Text => &[FSRCNNX],
            SuperResolution::Efficiency => {
                &[CLAMP, shader!("Anime4K_Restore_CNN_Soft_S.glsl"), SMALL, DOWN]
            }
            SuperResolution::Quality => &[
                CLAMP,
                shader!("Anime4K_Restore_CNN_L.glsl"),
                shader!("Anime4K_Upscale_CNN_x2_M.glsl"),
                DOWN,
                shader!("Anime4K_AutoDownscalePre_x4.glsl"),
                SMALL,
            ],
        },
    }
}

struct Shaders {
    directory: TempDir,
    logs: Mpv,
}

impl Shaders {
    fn new(mpv: &Mpv) -> Result<Self, String> {
        let directory = tempfile::tempdir().map_err(|e| e.to_string())?;
        let logs = mpv.create_client(None).map_err(|e| e.to_string())?;
        check(unsafe { sys::mpv_request_log_messages(logs.ctx.as_ptr(), c"warn".as_ptr()) })?;
        Ok(Self { directory, logs })
    }

    fn paths(&self, pipeline: Pipeline, compute: bool) -> Result<Vec<CString>, String> {
        let write = |name: &str, bytes: &[u8]| -> std::io::Result<_> {
            let path = self.directory.path().join(name);
            if !path.exists() {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&path, bytes)?;
            }
            Ok(path)
        };
        let notices: &[Shader] = match pipeline {
            Pipeline::FsrcnnxCfl
            | Pipeline::Preset(
                SuperResolution::Fsrcnnx | SuperResolution::Eco | SuperResolution::Text,
            ) => &[shader!("fsrcnnx/COPYING"), shader!("fsrcnnx/COPYING.LESSER")],
            Pipeline::Preset(SuperResolution::Fsr) => &[shader!("fsr/LICENSE.AMD")],
            _ => &[],
        };
        for &(name, bytes) in notices {
            write(name, bytes).map_err(|e| e.to_string())?;
        }
        stages(pipeline, compute)
            .iter()
            .map(|&(name, bytes)| {
                let path = write(name, bytes).map_err(|e| e.to_string())?;
                shader_path(&path)
            })
            .collect()
    }

    fn drain_errors(&self) -> bool {
        let mut failed = false;
        while let Some(event) = self.logs.wait_event(0.) {
            match event {
                Ok(Event::LogMessage { prefix, text, .. }) => failed |= shader_error(prefix, text),
                Ok(Event::QueueOverflow) => failed = true,
                _ => {}
            }
        }
        failed
    }
}

fn shader_error(prefix: &str, text: &str) -> bool {
    let message = text.to_ascii_lowercase();
    if message.contains(".glsl") && (message.contains("failed") || message.contains("cannot open")) {
        return true;
    }
    (prefix.starts_with("libmpv") || prefix.starts_with("vo/") || prefix.starts_with("gpu"))
        && [
            "shader",
            "glsl",
            "compilation",
            "linking",
            "unrecognized command",
            "unrecognized param",
            "hook tried to overwrite",
            "error while parsing",
            "rpn expression",
            "dumb mode",
            "failed to create render pass",
            "unknown hook",
            "no hooks",
            "failed to compile",
            "too many passes",
        ]
        .iter()
        .any(|s| message.contains(s))
}

#[derive(Default)]
struct Capabilities {
    compute: bool,
    chroma: bool,
    rgb: bool,
}

impl Capabilities {
    fn inspect(&mut self, mpv: &Mpv) {
        self.rgb = mpv
            .get_property::<String>("video-out-params/colormatrix")
            .is_ok_and(|v| v == "rgb");
        let format = mpv
            .get_property::<String>("video-out-params/hw-pixelformat")
            .or_else(|_| mpv.get_property::<String>("video-out-params/pixelformat"));
        self.chroma = format.is_ok_and(|v| matches!(v.as_str(), "yuv420p" | "nv12"));
    }

    fn pipeline(&self, mode: SuperResolution) -> Pipeline {
        use SuperResolution::{Text, Fsrcnnx};
        match mode {
            Text if self.chroma => Pipeline::ArtCnnCfl,
            Text => Pipeline::ArtCnn,
            Fsrcnnx if self.chroma => Pipeline::FsrcnnxCfl,
            _ => Pipeline::Preset(mode),
        }
    }
}

pub(in crate::playback) struct SuperResolutionState {
    pub available: bool,
    pub status: Enhancement,
    pub monitor: PerformanceMonitor,
    shaders: Option<Shaders>,
    submitted: Option<Pipeline>,
    source: Option<[u32; 2]>,
    caps: Capabilities,
    basic_only: bool,
    saved_cscale: Option<String>,
}

impl SuperResolutionState {
    pub fn new(mode: SuperResolution, available: bool, compute: bool) -> Self {
        let mut this = Self {
            available,
            status: Enhancement::default(),
            monitor: PerformanceMonitor::default(),
            shaders: None,
            submitted: None,
            source: None,
            caps: Capabilities { compute, ..Default::default() },
            basic_only: false,
            saved_cscale: None,
        };
        this.request(mode);
        this
    }

    pub fn request(&mut self, mode: SuperResolution) {
        self.basic_only = false;
        self.status = Enhancement {
            pipeline: None,
            requested: mode,
            selected: mode,
            state: if mode == SuperResolution::Off {
                EnhancementState::Off
            } else if self.available {
                EnhancementState::Pending
            } else {
                EnhancementState::Unavailable
            },
        };
        self.invalidate();
    }

    pub fn invalidate(&mut self) {
        self.source = None;
        self.monitor = PerformanceMonitor::default();
    }

    pub fn downgrade(&mut self) {
        self.status.selected = match (self.status.selected, self.submitted) {
            (
                SuperResolution::Text | SuperResolution::Fsrcnnx,
                Some(Pipeline::Preset(SuperResolution::Fsrcnnx)),
            ) => SuperResolution::Fsr,
            (mode, _) => mode.lighter(),
        };
        self.status.pipeline = None;
        self.status.state = EnhancementState::Pending;
    }

    pub fn active(&self) -> bool {
        self.submitted.is_some()
    }

    pub fn failed(&self) -> bool {
        self.active() && self.shaders.as_ref().is_some_and(Shaders::drain_errors)
    }

    pub fn fallback(&mut self, mpv: &Mpv) -> Result<(), String> {
        self.monitor = PerformanceMonitor::default();
        if !self.basic_only
            && matches!(
                self.submitted,
                Some(Pipeline::ArtCnn | Pipeline::ArtCnnCfl | Pipeline::FsrcnnxCfl)
            )
        {
            self.basic_only = true;
            let basic = Pipeline::Preset(SuperResolution::Fsrcnnx);
            if self.apply(mpv, Some(basic)).is_ok() {
                eprintln!("扩展超分着色器加载失败，已切换到 FSRCNNX 8");
                self.submitted = Some(basic);
                self.status.pipeline = self.submitted;
                self.status.state = EnhancementState::Recovered;
                return Ok(());
            }
        }
        eprintln!("超分着色器加载失败（{}），已回退到原画", self.status.selected.label());
        self.status.state = EnhancementState::Failed;
        self.status.pipeline = None;
        self.apply(mpv, None)?;
        self.submitted = None;
        Ok(())
    }

    pub fn update(&mut self, mpv: &Mpv, size: [u32; 2], limit: u32) -> Result<bool, String> {
        if !self.available || self.status.state == EnhancementState::Failed {
            return Ok(false);
        }
        let mode = self.status.selected;
        let state = if mode == SuperResolution::Off {
            EnhancementState::Off
        } else {
            if self.source.is_none() {
                self.source = dimensions(mpv, "video-out-params/w", "video-out-params/h");
                if self.source.is_some()
                    && matches!(
                        mode,
                        SuperResolution::Fsrcnnx | SuperResolution::Eco | SuperResolution::Text
                    )
                {
                    self.caps.inspect(mpv);
                }
            }
            if self.caps.rgb
                && matches!(
                    mode,
                    SuperResolution::Fsrcnnx | SuperResolution::Eco | SuperResolution::Text
                )
            {
                EnhancementState::Unavailable
            } else {
                decide(mode, self.source, size, limit)
            }
        };
        let recovered = self.basic_only
            && state == EnhancementState::Submitted
            && matches!(mode, SuperResolution::Fsrcnnx | SuperResolution::Text);
        self.status.state = if recovered {
            EnhancementState::Recovered
        } else {
            state
        };
        let next = match self.status.state {
            EnhancementState::Submitted => Some(self.caps.pipeline(mode)),
            EnhancementState::Recovered => Some(Pipeline::Preset(SuperResolution::Fsrcnnx)),
            _ => None,
        };
        self.status.pipeline = next;
        if next == self.submitted {
            return Ok(false);
        }
        self.monitor = PerformanceMonitor::default();
        self.submitted = next;
        if let Err(error) = self.apply(mpv, next) {
            eprintln!("无法设置超分着色器（{error}）");
            self.fallback(mpv)?;
        }
        Ok(true)
    }

    fn apply(&mut self, mpv: &Mpv, pipeline: Option<Pipeline>) -> Result<(), String> {
        if pipeline == Some(Pipeline::Preset(SuperResolution::Eco)) {
            let previous = mpv.get_property::<String>("cscale").map_err(|e| e.to_string())?;
            mpv.set_property("cscale", "bilinear").map_err(|e| e.to_string())?;
            self.saved_cscale = Some(previous);
        } else if let Some(previous) = self.saved_cscale.as_deref() {
            mpv.set_property("cscale", previous).map_err(|e| e.to_string())?;
            self.saved_cscale = None;
        }
        let Some(pipeline) = pipeline else {
            return submit(mpv, &[]);
        };
        let shaders = match &mut self.shaders {
            Some(shaders) => {
                shaders.drain_errors();
                shaders
            }
            None => self.shaders.insert(Shaders::new(mpv)?),
        };
        let paths = shaders.paths(pipeline, self.caps.compute)?;
        submit(mpv, &paths)
    }
}

fn decide(
    mode: SuperResolution,
    source: Option<[u32; 2]>,
    size: [u32; 2],
    limit: u32,
) -> EnhancementState {
    let Some(source) = source else {
        return EnhancementState::Pending;
    };
    if !mode.needs_upscale(source, size) {
        return EnhancementState::Bypassed;
    }
    if !mode.fits(source, size, limit) {
        EnhancementState::Unavailable
    } else {
        EnhancementState::Submitted
    }
}

fn shader_path(path: &Path) -> Result<CString, String> {
    #[cfg(unix)]
    let bytes = path.as_os_str().as_bytes();
    #[cfg(windows)]
    let bytes = path.to_str().ok_or("播放器无法识别 shader 路径")?.as_bytes();
    CString::new(bytes).map_err(|error| error.to_string())
}

fn submit(mpv: &Mpv, paths: &[CString]) -> Result<(), String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if !paths.is_empty() {
        mpv.set_property("options/gpu-dumb-mode", "auto")
            .map_err(|e| e.to_string())?;
    }
    let mut values: Vec<_> = paths
        .iter()
        .map(|path| sys::mpv_node {
            u: sys::mpv_node__bindgen_ty_1 { string: path.as_ptr().cast_mut() },
            format: sys::mpv_format_MPV_FORMAT_STRING,
        })
        .collect();
    let mut list = sys::mpv_node_list {
        num: values.len() as i32,
        values: values.as_mut_ptr(),
        keys: ptr::null_mut(),
    };
    let mut node = sys::mpv_node {
        u: sys::mpv_node__bindgen_ty_1 { list: &mut list },
        format: sys::mpv_format_MPV_FORMAT_NODE_ARRAY,
    };
    check(unsafe {
        sys::mpv_set_property(
            mpv.ctx.as_ptr(),
            c"glsl-shaders".as_ptr(),
            sys::mpv_format_MPV_FORMAT_NODE,
            ptr::from_mut(&mut node).cast(),
        )
    })?;
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if paths.is_empty() {
        mpv.set_property("options/gpu-dumb-mode", "yes")
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
