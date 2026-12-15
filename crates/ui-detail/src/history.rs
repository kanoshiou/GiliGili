use std::{future::Future, path::PathBuf, pin::Pin, sync::Arc};

use app_core::{
    Episode, VideoCard, VideoDetail,
    links::{CommentAnchor, VideoId, VideoLink},
    offline::Key,
    pgc::{Season, SeasonLink},
};
use gpui_kit::{App, Context, Entity, RenderImage, ScrollHandle, Window, point, px};
use media_core::{
    playback::{Phase, Start},
    playlist::{Order, Playlist},
};
use smallvec::smallvec;

use ui_core::snapshot::Load;
use ui_core::incognito::Incognito;
use ui_comments::HistoryComments;
use ui_core::preferences::{feed::Filters, media::EnhancementPreset};
use ui_kit::ui::player::shutdown;

use super::{
    DetailView, LocalInfo, Playback, PlaybackKind, PlaybackMode, ReadyVideo, RestartPlayback,
    SeasonPlayback, SidebarTab,
    episodes::{EpisodeQueue, EpisodeQueueSnapshot, EpisodeQueueVisit},
    options::Picture,
};

const HISTORY_POSTER_WIDTH: u32 = 640;
const HISTORY_POSTER_HEIGHT: u32 = 360;
const HISTORY_POSTER_BYTES: usize = 60 * 1024;

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) struct SeasonVisit {
    pub(super) episode: SeasonLink,
    pub(super) order: Order,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum VisitSource {
    Online {
        link: VideoLink,
        season: Option<SeasonVisit>,
        comments: Option<(VideoId, CommentAnchor)>,
        queue: EpisodeQueueVisit,
    },
    Offline {
        key: Key,
        order: Order,
    },
    File(PathBuf),
}

pub struct DetailVisit {
    saved: SavedPlayback,
    scope: ui_core::playback::ResumeScope,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct SavedPlayback {
    source: VisitSource,
    restart: Option<RestartPlayback>,
    audio_only: bool,
    layout: super::LayoutChoice,
    card: Option<VideoCard>,
}

impl SavedPlayback {
    pub fn into_visit(self, cx: &App) -> DetailVisit {
        DetailVisit {
            saved: self,
            scope: ui_core::playback::ResumeScope::read(cx),
        }
    }

    pub fn available(&self) -> bool {
        if let VisitSource::File(path) = &self.source {
            return path.is_absolute() && path.is_file();
        }
        true
    }
}

struct SeasonSnapshot {
    work: Arc<Season>,
    section: usize,
    episode: usize,
    shown_section: usize,
    order: Order,
    scroll: ScrollPosition,
}

enum SnapshotSource {
    Online {
        queue: EpisodeQueueSnapshot,
        season: Option<SeasonSnapshot>,
    },
    Offline(Playlist<Key>),
}

pub struct DetailSnapshot {
    source: SnapshotSource,
    video: ReadyVideo,
    card: Option<VideoCard>,
    related: Option<(Filters, ui_core::feed::PlatformBlocks, Vec<VideoCard>)>,
    comments: Option<Arc<HistoryComments>>,
    scroll: ScrollPosition,
    episode_scroll: ScrollPosition,
    sidebar_tab: Option<SidebarTab>,
    sidebar_width: Option<f32>,
    picture: Picture,
    current_rate: Option<u16>,
    super_resolution: Option<EnhancementPreset>,
    repeat_current: Option<bool>,
    poster: Option<Arc<[u8]>>,
}

impl DetailSnapshot {
    pub fn estimated_bytes(&self) -> usize {
        let video = &self.video.detail;
        let source = match &self.source {
            SnapshotSource::Online { queue, season } => {
                queue.playlist.as_ref().map_or(0, |list| episodes_bytes(list.entries()))
                    + queue
                        .related_seen
                        .iter()
                        .map(|bvid| std::mem::size_of_val(bvid) + bvid.as_str().len())
                        .sum::<usize>()
                    + season.as_ref().map_or(0, |season| season_bytes(&season.work))
            }
            SnapshotSource::Offline(playlist) => playlist
                .entries()
                .iter()
                .map(|key| std::mem::size_of_val(key) + key.bvid.as_str().len())
                .sum(),
        };
        std::mem::size_of::<Self>()
            + source
            + video_bytes(video)
            + self.card.as_ref().map_or(0, card_bytes)
            + self.related.as_ref().map_or(0, |(filters, _, cards)| {
                cards.iter().map(card_bytes).sum::<usize>()
                    + filters
                        .titles
                        .iter()
                        .chain(&filters.categories)
                        .map(|name| std::mem::size_of_val(name) + name.len())
                        .sum::<usize>()
                    + filters
                        .title_pattern
                        .as_ref()
                        .map_or(0, |pattern| pattern.as_str().len())
            })
            + self.comments.as_ref().map_or(0, |comments| comments.estimated_bytes())
            + self.video.start.as_ref().err().map_or(0, String::len)
            + self.video.saved.as_ref().err().map_or(0, String::len)
            + self.poster.as_ref().map_or(0, |poster| poster.len())
    }

    pub fn set_poster(&mut self, bytes: Arc<[u8]>) {
        self.poster = Some(bytes);
    }
}

#[derive(Copy, Clone)]
struct ScrollPosition {
    x: f32,
    y: f32,
}

impl ScrollPosition {
    fn from_handle(handle: &ScrollHandle) -> Self {
        let offset = handle.offset();
        Self { x: f32::from(offset.x), y: f32::from(offset.y) }
    }

    fn restore(self, handle: &ScrollHandle) {
        handle.set_offset(point(px(self.x), px(self.y)));
    }
}

pub(super) struct HistoryPoster {
    bytes: Arc<[u8]>,
    pub(super) image: Arc<RenderImage>,
}

impl HistoryPoster {
    fn new(bytes: Arc<[u8]>) -> Option<Self> {
        let mut bgra = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
            .ok()?
            .into_rgba8();
        for pixel in bgra.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Some(Self {
            bytes,
            image: Arc::new(RenderImage::new(smallvec![image::Frame::new(bgra)])),
        })
    }
}

type HistoryFrame = Pin<Box<dyn Future<Output = Option<Arc<[u8]>>> + Send>>;

impl DetailView {
    pub fn awaits_history_activation(&self) -> bool {
        self.history_pending
    }

    pub fn seed_history_poster(&mut self, snapshot: &DetailSnapshot) {
        self.history_poster = snapshot.poster.clone().and_then(HistoryPoster::new);
    }

    pub fn visit(&self, cx: &App) -> DetailVisit {
        let online = |link: &VideoLink, season| VisitSource::Online {
            link: link.clone(),
            season,
            comments: self.comment_link.clone(),
            queue: self.episode_queue.visit(),
        };
        let source = match &self.mode {
            PlaybackMode::Offline { playback: cached, .. } => VisitSource::Offline {
                key: cached.playlist.current().clone(),
                order: cached.playlist.order(),
            },
            PlaybackMode::LocalFile { path, .. } => VisitSource::File(path.clone()),
            PlaybackMode::Vod { link, restore_season } => online(link, *restore_season),
            PlaybackMode::Season { link, playback } => {
                let episode = playback.episode().id;
                online(
                    link,
                    Some(SeasonVisit {
                        episode: if playback.is_course() {
                            SeasonLink::Lesson(episode)
                        } else {
                            SeasonLink::Episode(episode)
                        },
                        order: playback.queue.order(),
                    }),
                )
            }
        };
        DetailVisit {
            saved: SavedPlayback {
                source,
                restart: self.restart_playback(cx),
                audio_only: self.media.audio_only,
                layout: self.layout,
                card: self.card.clone(),
            },
            scope: self
                .playback_scope
                .unwrap_or_else(|| ui_core::playback::ResumeScope::read(cx)),
        }
    }

    pub fn save_session(&self, cx: &App) -> Option<SavedPlayback> {
        let visit = self.visit(cx);
        if self.private_playback
            || cx.global::<Incognito>().is_enabled()
            || visit.scope != ui_core::playback::ResumeScope::read(cx)
            || visit.saved.restart.is_some_and(|restart| restart.private)
        {
            return None;
        }
        let mut saved = visit.saved;
        if let VisitSource::Online { queue, .. } = &mut saved.source {
            self.episode_queue.save_playlist(queue);
        }
        if let VisitSource::Online { link, .. } = &mut saved.source
            && let Load::Ready(video) = &self.detail
        {
            let detail = &video.detail;
            link.part = self.selected_part();
            saved.card = Some(VideoCard {
                bvid: detail.bvid.clone(),
                title: detail.title.clone(),
                owner: detail.owner.clone(),
                owner_id: detail.owner_id,
                cover: detail.cover.clone().or_else(|| self.player_cover().cloned()),
                duration: video
                    .start
                    .as_ref()
                    .ok()
                    .and_then(|start| detail.part(Some(start.part)).ok()?.duration),
                views: None,
            });
        }
        Some(saved)
    }

    pub fn snapshot(&self, cx: &App) -> Option<DetailSnapshot> {
        let Load::Ready(video) = &self.detail else {
            return None;
        };
        let source = match self.mode.cached() {
            Some(cached) => SnapshotSource::Offline(cached.playlist.clone()),
            None => SnapshotSource::Online {
                queue: self.episode_queue.snapshot(),
                season: self.mode.season().map(|season| SeasonSnapshot {
                    work: season.work.clone(),
                    section: season.section,
                    episode: *season.queue.current(),
                    shown_section: season.shown_section,
                    order: season.queue.order(),
                    scroll: ScrollPosition::from_handle(&season.scroll.0.borrow().base_handle),
                }),
            },
        };
        Some(DetailSnapshot {
            source,
            video: video.clone(),
            card: self.card.clone(),
            related: self.tools.history_related().map(|cards| {
                (
                    self.related_filters.clone(),
                    ui_core::feed::PlatformBlocks::current(cx),
                    cards,
                )
            }),
            comments: self
                .comments
                .as_ref()
                .and_then(|comments| comments.read(cx).history_snapshot())
                .map(Arc::new)
                .or_else(|| self.history_comments.clone()),
            scroll: ScrollPosition::from_handle(&self.scroll),
            episode_scroll: ScrollPosition::from_handle(&self.episode_scroll_handle()),
            sidebar_tab: self.sidebar_tab,
            sidebar_width: self.sidebar_width,
            picture: self.picture,
            current_rate: self.current_rate,
            super_resolution: self.media.super_resolution,
            repeat_current: self.repeat_current,
            poster: self.history_poster.as_ref().map(|poster| poster.bytes.clone()),
        })
    }

    pub fn restore_with_snapshot(
        visit: &DetailVisit,
        snapshot: Option<&DetailSnapshot>,
        timer: Entity<shutdown::Timer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = match &visit.saved.source {
            VisitSource::Online { link, season, comments, queue } => {
                let mut mode = PlaybackMode::Vod { link: link.clone(), restore_season: *season };
                let archived = snapshot.and_then(|snapshot| match &snapshot.source {
                    SnapshotSource::Online { queue, season } => {
                        if let Some(season) = season
                            && let Some((restored, _)) = SeasonPlayback::restore(
                                season.work.clone(),
                                season.section,
                                season.episode,
                                season.shown_section,
                                season.order,
                            )
                        {
                            season.scroll.restore(&restored.scroll.0.borrow().base_handle);
                            mode = PlaybackMode::Season { link: link.clone(), playback: restored };
                        }
                        Some(queue)
                    }
                    SnapshotSource::Offline(_) => None,
                });
                let mut view = Self::build(
                    mode,
                    snapshot
                        .and_then(|snapshot| snapshot.card.clone())
                        .or_else(|| visit.saved.card.clone()),
                    None,
                    None,
                    false,
                    timer,
                    window,
                    cx,
                );
                view.comment_link = comments.clone();
                view.episode_queue = EpisodeQueue::restore(queue, archived);
                view
            }
            VisitSource::Offline { key, order } => {
                let playlist = snapshot
                    .and_then(|snapshot| match &snapshot.source {
                        SnapshotSource::Offline(playlist) => Some(playlist.clone()),
                        SnapshotSource::Online { .. } => None,
                    })
                    .or_else(|| ui_downloads::cache::restore_cached_playlist(key, *order, cx))
                    .unwrap_or_else(|| Playlist::single(key.clone(), *order));
                Self::build_offline(playlist, timer, window, cx)
            }
            VisitSource::File(path) => Self::build(
                PlaybackMode::LocalFile { path: path.clone(), info: LocalInfo::new(cx) },
                None,
                None,
                None,
                false,
                timer,
                window,
                cx,
            ),
        };
        view.history_pending = true;
        view.media.audio_only = visit.saved.audio_only;
        view.layout = visit.saved.layout;
        view.fullscreen.on_start.cancel();
        view.playback_scope = Some(visit.scope);
        view.return_playback = visit
            .saved
            .restart
            .filter(|_| visit.scope == ui_core::playback::ResumeScope::read(cx));
        if let Some(snapshot) = snapshot {
            view.detail = Load::Ready(snapshot.video.clone());
            if view.playback_kind() == PlaybackKind::Vod {
                view.update_lists(cx);
            }
            if let Some((filters, blocks, cards)) = &snapshot.related
                && *blocks == ui_core::feed::PlatformBlocks::current(cx)
            {
                view.related_filters = filters.clone();
                view.tools.set_history_related(cards.clone());
            }
            view.history_comments = snapshot.comments.clone();
            snapshot.scroll.restore(&view.scroll);
            snapshot.episode_scroll.restore(&view.episode_scroll_handle());
            view.sidebar_tab = snapshot.sidebar_tab;
            view.sidebar_width = snapshot.sidebar_width;
            view.picture = snapshot.picture;
            view.current_rate = snapshot.current_rate;
            view.media.super_resolution = snapshot.super_resolution;
            view.repeat_current = snapshot.repeat_current;
            view.seed_history_poster(snapshot);
        }
        view
    }

    pub fn capture_history_frame(&self, cx: &App) -> Option<HistoryFrame> {
        if self.media.audio_only || !matches!(self.detail, Load::Ready(_)) {
            return None;
        }
        let Playback::Active { player, status, .. } = &self.playback else {
            return None;
        };
        if matches!(status.phase, Phase::Ended | Phase::Failed(_)) {
            return None;
        }
        let frame = self.frame.read(cx).current.as_ref()?;
        let capture = frame
            .capture_within(Some(player.as_ref()), Some([HISTORY_POSTER_WIDTH, HISTORY_POSTER_HEIGHT]));
        Some(Box::pin(async move {
            let image = capture.await.ok()?.into_rgba();
            encode_history_poster(image)
        }))
    }

    pub(super) fn clear_history_poster(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(poster) = self.history_poster.take() {
            cx.drop_image(poster.image, window);
        }
    }

    pub(super) fn restart_if_ready(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(resume) = self.return_playback else {
            return false;
        };
        if !self.playback_kind().is_local_file() && !matches!(self.detail, Load::Ready(_)) {
            return false;
        }
        self.return_playback = None;
        let mut start = resume.start;
        if let Some(selection) = resume.selection
            && let Load::Ready(video) = &mut self.detail
        {
            if video
                .detail
                .part(Some(selection.part))
                .is_ok_and(|part| part.cid == selection.cid)
            {
                video.start = Ok(selection);
                self.update_lists(cx);
            } else {
                start.position = None;
            }
        }
        self.play_from(start, window, cx);
        self.private_playback |= resume.private;
        true
    }

    pub(super) fn restart_is_private(&self) -> bool {
        self.return_playback.is_some_and(|restart| restart.private)
    }

    pub(super) fn restart_playback(&self, cx: &App) -> Option<RestartPlayback> {
        if let Some(restart) = self.return_playback {
            return Some(restart);
        }
        let selection = match &self.detail {
            Load::Ready(video) => video.start.as_ref().ok().copied(),
            _ => None,
        };
        if self.interaction.active_cid().is_some() {
            return None;
        }
        let mut start = match &self.playback {
            Playback::Active { status, .. } if status.phase != Phase::Ended => self.selection_start()?,
            Playback::Resolving(start) => *start,
            Playback::Idle if self.play_on_load => Start::default(),
            _ => return None,
        };
        start.paused &= !self.paused_while_hidden;
        Some(RestartPlayback {
            start,
            selection,
            private: self.private_playback || cx.global::<Incognito>().is_enabled(),
        })
    }
}

fn encode_history_poster(image: image::RgbaImage) -> Option<Arc<[u8]>> {
    let source = image::DynamicImage::ImageRgba8(image);
    for (width, height) in [
        (HISTORY_POSTER_WIDTH, HISTORY_POSTER_HEIGHT),
        (HISTORY_POSTER_WIDTH * 3 / 4, HISTORY_POSTER_HEIGHT * 3 / 4),
    ] {
        let image = source.thumbnail(width, height).into_rgb8();
        for quality in [78, 58, 38, 20] {
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality)
                .encode_image(&image)
                .ok()?;
            if bytes.len() <= HISTORY_POSTER_BYTES {
                return Some(bytes.into());
            }
        }
    }
    None
}

fn link_bytes(link: &VideoLink) -> usize {
    match &link.id {
        VideoId::Bv(bvid) => bvid.as_str().len(),
        VideoId::Av(_) => 0,
    }
}

fn episodes_bytes(episodes: &[Episode]) -> usize {
    std::mem::size_of_val(episodes)
        + episodes
            .iter()
            .map(|episode| episode.title.len() + link_bytes(&episode.link))
            .sum::<usize>()
}

fn card_bytes(card: &VideoCard) -> usize {
    std::mem::size_of_val(card)
        + card.title.len()
        + card.owner.len()
        + card.bvid.as_str().len()
        + card.cover.as_ref().map_or(0, String::len)
}

fn video_bytes(video: &VideoDetail) -> usize {
    std::mem::size_of_val(video)
        + video.bvid.as_str().len()
        + video.title.len()
        + video.owner.len()
        + video.owner_avatar.as_ref().map_or(0, String::len)
        + video.warning.as_ref().map_or(0, String::len)
        + video.description.len()
        + video.cover.as_ref().map_or(0, String::len)
        + video
            .parts
            .iter()
            .map(|part| std::mem::size_of_val(part) + part.title.len())
            .sum::<usize>()
        + video
            .staff
            .iter()
            .map(|staff| std::mem::size_of_val(staff) + staff.name.len() + staff.role.len())
            .sum::<usize>()
        + video.collection.as_ref().map_or(0, |collection| {
            std::mem::size_of_val(collection)
                + collection.title.len()
                + episodes_bytes(&collection.episodes)
        })
}

fn season_bytes(season: &Season) -> usize {
    std::mem::size_of_val(season)
        + season.title.len()
        + season.description.len()
        + [
            &season.subtitle,
            &season.cover,
            &season.update,
            &season.published,
            &season.stats.follow_text,
        ]
        .into_iter()
        .flatten()
        .map(String::len)
        .sum::<usize>()
        + season
            .owner
            .as_ref()
            .and_then(|owner| owner.name.as_ref())
            .map_or(0, String::len)
        + season
            .areas
            .iter()
            .chain(&season.styles)
            .map(|name| std::mem::size_of_val(name) + name.len())
            .sum::<usize>()
        + season
            .seasons
            .iter()
            .map(|choice| std::mem::size_of_val(choice) + choice.title.len())
            .sum::<usize>()
        + season
            .sections
            .iter()
            .map(|section| {
                std::mem::size_of_val(section)
                    + section.title.len()
                    + section
                        .episodes
                        .iter()
                        .map(|episode| {
                            std::mem::size_of_val(episode)
                                + episode.title.len()
                                + episode.bvid.as_ref().map_or(0, |bvid| bvid.as_str().len())
                                + [&episode.cover, &episode.badge, &episode.preview]
                                    .into_iter()
                                    .flatten()
                                    .map(String::len)
                                    .sum::<usize>()
                        })
                        .sum::<usize>()
            })
            .sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_snapshot_owns_only_sendable_data() {
        fn pure<T: Send + Sync>() {}
        pure::<DetailSnapshot>();
    }

    #[test]
    fn history_poster_fits_the_byte_budget_and_preserves_aspect_ratio() {
        let rgba = image::RgbaImage::from_fn(1280, 800, |x, y| {
            let value = x.wrapping_mul(10973) ^ y.wrapping_mul(13723);
            image::Rgba([value as u8, (value >> 8) as u8, (value >> 16) as u8, 255])
        });
        let poster = encode_history_poster(rgba).expect("a compressed history frame");
        assert!(poster.len() <= HISTORY_POSTER_BYTES);
        let jpg = image::load_from_memory(&poster).expect("JPEG");
        assert_eq!((jpg.width(), jpg.height()), (576, 360));
    }
}
