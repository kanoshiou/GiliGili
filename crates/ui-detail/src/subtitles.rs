mod overlay;
pub use ui_kit::ui::player::subtitles::caption;
mod panel;

use ui_core::network::{Priority, ReadExecutor};
use std::{
    fs::{self, File},
    io::{Read, Write},
    num::NonZeroU64,
    path::{Path, PathBuf},
};

use app_core::{
    Application,
    download::Subtitle,
    links::Bvid,
    subtitles::{OnlineTrack, SubtitleFormat},
};
use gpui_kit::{Context, PathPromptOptions, Pixels, Task, Window, component::WindowExt};

use media_core::playback::{Backend, Command, Player, Status, SubtitleFile};

use super::{DetailView, Playback};

#[derive(Default)]
pub(super) struct Subtitles {
    video: Option<(Bvid, NonZeroU64)>,
    tracks: Vec<Track>,
    selection: Selection,
    previous_selection: Selection,
    active: Option<usize>,
    revision: u64,
    pending: Option<(usize, Task<()>)>,
    catalog: Option<Task<()>>,
    catalog_error: Option<String>,
    dialog: Option<Task<()>>,
    export: Option<usize>,
    notice: Option<String>,
    drag: Option<Drag>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Selection {
    #[default]
    Default,
    Off,
    Track(usize),
}

struct Track {
    label: String,
    source: TrackSource,
    file: Option<SubtitleFile>,
}

#[derive(Clone)]
enum TrackSource {
    Online(OnlineTrack),
    Cached(Subtitle),
    Local,
}

struct Drag {
    origin: Pixels,
    start_margin: u16,
    margin: u16,
}

impl Subtitles {
    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn restore(&self, player: &dyn Player) {
        if self.revision != 0 {
            let file = self.active.and_then(|index| self.tracks[index].file.clone());
            player.send(Command::SetSubtitle { file, revision: self.revision });
        }
    }

    fn status<'a>(&self, status: &'a Status) -> Option<&'a Status> {
        (status.subtitle_revision == self.revision).then_some(status)
    }
}

impl DetailView {
    pub(super) fn load_subtitle_tracks(
        &mut self,
        bvid: &Bvid,
        aid: Option<NonZeroU64>,
        cid: NonZeroU64,
        cx: &mut Context<Self>,
    ) {
        if self
            .subtitles
            .video
            .as_ref()
            .is_some_and(|(video, part)| video == bvid && *part == cid)
        {
            return;
        }
        self.subtitles = Subtitles {
            video: Some((bvid.clone(), cid)),
            ..Subtitles::default()
        };
        if let Some(cached) = self.mode.cached() {
            self.subtitles.tracks = cached
                .info
                .subtitles
                .iter()
                .cloned()
                .map(|track| Track {
                    label: track.label.clone(),
                    source: TrackSource::Cached(track),
                    file: None,
                })
                .collect();
            self.sync_subtitles(cx);
            return;
        }
        let api = self.api.clone();
        let bvid = bvid.clone();
        self.subtitles.catalog = Some(cx.spawn(async move |view, cx| {
            let tracks = cx
                .background_executor()
                .spawn_read(Priority::Interactive, async move {
                    let account = api.playback_account()?;
                    api.subtitles()
                        .subtitle_tracks(&bvid, aid, cid, account.cookie.as_ref())
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.subtitles.catalog = None;
                match tracks {
                    Ok(tracks) => view.subtitles.tracks.extend(tracks.into_iter().map(|track| Track {
                        label: track.label.clone(),
                        source: TrackSource::Online(track),
                        file: None,
                    })),
                    Err(error) => view.subtitles.catalog_error = Some(error.to_string()),
                }
                view.sync_subtitles(cx);
                cx.notify();
            });
        }));
    }

    pub(super) fn sync_subtitles(&mut self, cx: &mut Context<Self>) {
        let target = match self.subtitles.selection {
            Selection::Off => None,
            Selection::Track(index) => Some(index),
            Selection::Default => self.options.subtitles.policy.select(
                self.subtitles.tracks.iter().map(|track| match &track.source {
                    TrackSource::Online(track) => track.automatic,
                    TrackSource::Cached(track) => track.automatic,
                    TrackSource::Local => false,
                }),
                self.player_volume().level == 0,
            ),
        };
        if self
            .subtitles
            .pending
            .as_ref()
            .is_some_and(|(index, _)| Some(*index) == target)
        {
            return;
        }
        self.subtitles.pending = None;
        if target == self.subtitles.active {
            return;
        }
        let Some(index) = target else {
            self.apply_subtitle(None, cx);
            return;
        };
        let track = &self.subtitles.tracks[index];
        if track.file.is_some() {
            self.apply_subtitle(Some(index), cx);
            return;
        }
        let source = track.source.clone();
        let Some((bvid, _)) = self.subtitles.video.clone() else {
            return;
        };
        let api = self.api.clone();
        let backend = ui_core::services::playback_backend(cx);
        self.subtitles.pending = Some((
            index,
            cx.spawn(async move |view, cx| {
                let result = cx
                    .background_executor()
                    .spawn_read(Priority::Interactive, async move {
                        let vtt = match source {
                            TrackSource::Cached(track) => track.vtt,
                            TrackSource::Online(track) => api
                                .subtitles()
                                .subtitle_text(&bvid, &track, SubtitleFormat::WebVtt)
                                .map_err(|error| error.to_string())?,
                            TrackSource::Local => unreachable!(),
                        };
                        backend.prepare_vtt(&vtt).map_err(|error| error.to_string())
                    })
                    .await;
                let _ = view.update(cx, |view, cx| {
                    view.subtitles.pending = None;
                    match result {
                        Ok(file) => {
                            view.subtitles.tracks[index].file = Some(file);
                            view.apply_subtitle(Some(index), cx);
                        }
                        Err(error) => {
                            view.subtitles.notice = Some(format!("字幕加载失败。{error}"));
                            cx.notify();
                        }
                    }
                });
            }),
        ));
    }

    pub(super) fn captions_available(&self) -> bool {
        !self.media.audio_only && !self.subtitles.tracks.is_empty()
    }

    pub(super) fn captions_menu_state(&self) -> Option<bool> {
        self.captions_available().then_some(
            self.subtitles.selection != Selection::Off
                && (self.subtitles.active.is_some() || self.subtitles.pending.is_some()),
        )
    }

    pub(super) fn toggle_captions(&mut self, cx: &mut Context<Self>) {
        let selection = match self.subtitles.selection {
            Selection::Off => self.subtitles.previous_selection,
            Selection::Default
                if self.subtitles.active.is_none() && self.subtitles.pending.is_none() =>
            {
                Selection::Track(0)
            }
            selection => {
                self.subtitles.previous_selection = self
                    .subtitles
                    .pending
                    .as_ref()
                    .map(|(index, _)| *index)
                    .or(self.subtitles.active)
                    .map_or(selection, Selection::Track);
                Selection::Off
            }
        };
        self.select_subtitle(selection, cx);
    }

    fn select_subtitle(&mut self, selection: Selection, cx: &mut Context<Self>) {
        self.subtitles.selection = selection;
        self.subtitles.notice = None;
        if let Playback::Active { status, .. } = &self.playback
            && self
                .subtitles
                .status(status)
                .is_some_and(|status| status.subtitle_error.is_some())
        {
            self.apply_subtitle(None, cx);
        }
        self.sync_subtitles(cx);
        cx.notify();
    }

    fn apply_subtitle(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        self.subtitles.active = index;
        self.subtitles.revision = self.subtitles.revision.wrapping_add(1);
        if let Playback::Active { player, .. } = &self.playback {
            self.subtitles.restore(player.as_ref());
        }
        cx.notify();
    }

    fn local_subtitle_available(&self) -> bool {
        !self.media.audio_only
            && (self.subtitles.video.is_some() || self.playback_kind().is_local_file())
    }

    fn choose_local_subtitle(&mut self, cx: &mut Context<Self>) {
        if !self.local_subtitle_available() || self.subtitles.dialog.is_some() {
            return;
        }
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("载入本地字幕".into()),
        });
        let api = self.api.clone();
        let backend = ui_core::services::playback_backend(cx);
        self.subtitles.dialog = Some(cx.spawn(async move |view, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => Some(
                        cx.background_executor()
                            .spawn(async move { local_track(path, &api, backend.as_ref()) })
                            .await,
                    ),
                    None => None,
                },
                Ok(Ok(None)) => None,
                Ok(Err(error)) => Some(Err(format!("无法打开字幕文件对话框。{error}"))),
                Err(_) => Some(Err("字幕文件对话框已关闭。".into())),
            };
            let _ = view.update(cx, |view, cx| {
                view.subtitles.dialog = None;
                match result {
                    Some(Ok(track)) => {
                        let index = view.subtitles.tracks.len();
                        view.subtitles.tracks.push(track);
                        view.select_subtitle(Selection::Track(index), cx);
                    }
                    Some(Err(error)) => view.subtitles.notice = Some(format!("字幕加载失败。{error}")),
                    None => {}
                }
                cx.notify();
            });
        }));
    }

    fn export_subtitle(&mut self, format: SubtitleFormat, window: &Window, cx: &mut Context<Self>) {
        let Some(index) = self.subtitles.export else {
            return;
        };
        let TrackSource::Online(track) = &self.subtitles.tracks[index].source else {
            return;
        };
        let Some((bvid, _)) = self.subtitles.video.clone() else {
            return;
        };
        if self.subtitles.dialog.is_some() {
            return;
        }
        let extension = match format {
            SubtitleFormat::WebVtt => "vtt",
            SubtitleFormat::Srt => "srt",
            SubtitleFormat::Json => "json",
        };
        let label: String = track
            .label
            .chars()
            .filter(|c| {
                !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            })
            .take(48)
            .collect();
        let name = format!("{bvid}-{label}.{extension}");
        let directory = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir);
        let prompt = cx.prompt_for_new_path(&directory, Some(&name));
        let track = track.clone();
        let api = self.api.clone();
        self.subtitles.dialog = Some(cx.spawn_in(window, async move |view, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(mut path))) => Some(
                    cx.background_executor()
                        .spawn(async move {
                            if path.extension().is_none() {
                                path.set_extension(extension);
                            }
                            let data = api
                                .subtitles()
                                .subtitle_text(&bvid, &track, format)
                                .map_err(|error| error.to_string())?;
                            save_export(&path, &data).map_err(|error| error.to_string())?;
                            Ok::<_, String>(path)
                        })
                        .await
                        .map_err(|error| format!("字幕导出失败。{error}")),
                ),
                Ok(Ok(None)) => None,
                Ok(Err(error)) => Some(Err(format!("无法打开字幕保存对话框。{error}"))),
                Err(_) => Some(Err("字幕保存对话框已关闭。".into())),
            };
            let _ = view.update_in(cx, |view, window, cx| {
                view.subtitles.dialog = None;
                view.subtitles.notice = match result {
                    Some(Ok(path)) => {
                        window.push_notification(format!("字幕已导出到 {}", path.display()), cx);
                        None
                    }
                    Some(Err(error)) => Some(error),
                    None => None,
                };
                cx.notify();
            });
        }));
    }
}

fn local_track(path: PathBuf, api: &Application, backend: &dyn Backend) -> Result<Track, String> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    let label = path
        .file_name()
        .ok_or("没有字幕文件名。")?
        .to_string_lossy()
        .into_owned();
    if !fs::metadata(&path).map_err(|error| error.to_string())?.is_file() {
        return Err("请选择字幕文件。".into());
    }
    let file = match extension.as_deref() {
        Some("vtt" | "srt" | "ass" | "ssa") => SubtitleFile::Local(path),
        Some("json" | "bcc" | "subtitle") => {
            const LIMIT: u64 = 4 * 1024 * 1024;
            let mut source = String::new();
            File::open(&path)
                .and_then(|file| file.take(LIMIT + 1).read_to_string(&mut source))
                .map_err(|error| error.to_string())?;
            if source.len() as u64 > LIMIT {
                return Err("字幕文件超过 4 MiB。".into());
            }
            let vtt = api.subtitles().import_bcc(&source)?;
            backend.prepare_vtt(&vtt).map_err(|error| error.to_string())?
        }
        _ => return Err("请选择 VTT、SRT、ASS、SSA 或哔哩哔哩 JSON 字幕。".into()),
    };
    Ok(Track {
        label,
        source: TrackSource::Local,
        file: Some(file),
    })
}

fn save_export(path: &Path, data: &str) -> std::io::Result<()> {
    let directory = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(data.as_bytes())?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}
