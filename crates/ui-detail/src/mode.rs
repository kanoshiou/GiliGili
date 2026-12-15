use std::path::{Path, PathBuf};

use app_core::{links::VideoLink, offline::Kind, pgc::SeasonKind};
use ui_core::preferences::media::{PlaybackLayout, PlaybackLayouts};

use super::{
    DetailView,
    history::SeasonVisit,
    offline::{CachedPlayback, LocalInfo},
    pgc::SeasonPlayback,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PlaybackKind {
    Vod,
    Season(SeasonKind),
    OfflineVideo,
    OfflineAudio,
    LocalFile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum LayoutChoice {
    PendingVideo(PlaybackLayouts),
    Selected(PlaybackLayout),
}

impl LayoutChoice {
    pub(super) fn is_theater(self) -> bool {
        match self {
            Self::PendingVideo(layouts) => layouts.video == PlaybackLayout::Theater,
            Self::Selected(layout) => layout == PlaybackLayout::Theater,
        }
    }

    pub(super) fn resolve(&mut self, kind: PlaybackKind) {
        if let Self::PendingVideo(layouts) = *self {
            *self = Self::Selected(kind.default_layout(layouts));
        }
    }

    pub(super) fn toggle(&mut self) {
        *self = Self::Selected(if self.is_theater() {
            PlaybackLayout::Standard
        } else {
            PlaybackLayout::Theater
        });
    }
}

impl PlaybackKind {
    fn default_layout(self, layouts: PlaybackLayouts) -> PlaybackLayout {
        match self {
            Self::Season(SeasonKind::Anime | SeasonKind::Film) => layouts.bangumi,
            Self::OfflineAudio => PlaybackLayout::Standard,
            Self::Vod | Self::Season(SeasonKind::Course) | Self::OfflineVideo | Self::LocalFile => {
                layouts.video
            }
        }
    }

    pub(super) fn is_online(self) -> bool {
        matches!(self, Self::Vod | Self::Season(_))
    }

    pub(super) fn is_offline(self) -> bool {
        matches!(self, Self::OfflineVideo | Self::OfflineAudio)
    }

    pub(super) fn is_local_file(self) -> bool {
        self == Self::LocalFile
    }

    pub(super) fn supports_online_history_sync(self) -> bool {
        self == Self::Vod
    }

    pub(super) fn supports_danmaku_controls(self) -> bool {
        self.supports_online_danmaku() || self.uses_cached_danmaku()
    }

    pub(super) fn supports_online_danmaku(self) -> bool {
        self.is_online()
    }

    pub(super) fn uses_cached_danmaku(self) -> bool {
        self == Self::OfflineVideo
    }

    pub(super) fn supports_danmaku_send(self) -> bool {
        self.is_online()
    }

    pub(super) fn supports_comments(self) -> bool {
        self.is_online()
    }

    pub(super) fn supports_automatic_comments(self) -> bool {
        self.supports_comments() && self != Self::Season(SeasonKind::Course)
    }

    pub(super) fn supports_download_panel(self) -> bool {
        matches!(self, Self::Vod | Self::Season(SeasonKind::Anime | SeasonKind::Film))
    }

    pub(super) fn supports_video_actions(self) -> bool {
        matches!(self, Self::Vod | Self::Season(SeasonKind::Anime | SeasonKind::Film))
    }

    pub(super) fn supports_related_videos(self) -> bool {
        matches!(self, Self::Vod | Self::Season(SeasonKind::Anime | SeasonKind::Film))
    }

    pub(super) fn supports_online_timeline(self) -> bool {
        self.is_online()
    }

    pub(super) fn supports_cast(self) -> bool {
        self.is_online()
    }

    pub(super) fn supports_external_web_link(self) -> bool {
        self.is_online() || self.is_offline()
    }

    pub(super) fn uses_numbered_resume_hint(self) -> bool {
        matches!(self, Self::Vod | Self::OfflineVideo)
    }
}

pub(super) enum PlaybackMode {
    Vod {
        link: VideoLink,
        restore_season: Option<SeasonVisit>,
    },
    Season {
        link: VideoLink,
        playback: SeasonPlayback,
    },
    Offline {
        link: VideoLink,
        playback: CachedPlayback,
        info: LocalInfo,
    },
    LocalFile {
        path: PathBuf,
        info: LocalInfo,
    },
}

impl PlaybackMode {
    pub(super) fn vod(link: VideoLink) -> Self {
        Self::Vod { link, restore_season: None }
    }

    pub(super) fn opening_layout(&self, layouts: PlaybackLayouts) -> LayoutChoice {
        match self.kind() {
            PlaybackKind::Vod => LayoutChoice::PendingVideo(layouts),
            kind => LayoutChoice::Selected(kind.default_layout(layouts)),
        }
    }

    fn kind(&self) -> PlaybackKind {
        match self {
            Self::Vod { .. } => PlaybackKind::Vod,
            Self::Season { playback, .. } => PlaybackKind::Season(playback.work.kind),
            Self::Offline { playback, .. } => match playback.playlist.current().kind {
                Kind::Video => PlaybackKind::OfflineVideo,
                Kind::Audio => PlaybackKind::OfflineAudio,
            },
            Self::LocalFile { .. } => PlaybackKind::LocalFile,
        }
    }

    pub(super) fn video_link(&self) -> Option<&VideoLink> {
        match self {
            Self::Vod { link, .. } | Self::Season { link, .. } | Self::Offline { link, .. } => {
                Some(link)
            }
            Self::LocalFile { .. } => None,
        }
    }

    pub(super) fn video_link_mut(&mut self) -> Option<&mut VideoLink> {
        match self {
            Self::Vod { link, .. } | Self::Season { link, .. } | Self::Offline { link, .. } => {
                Some(link)
            }
            Self::LocalFile { .. } => None,
        }
    }

    pub(super) fn file_path(&self) -> Option<&Path> {
        match self {
            Self::LocalFile { path, .. } => Some(path),
            _ => None,
        }
    }

    pub(super) fn season(&self) -> Option<&SeasonPlayback> {
        match self {
            Self::Season { playback, .. } => Some(playback),
            _ => None,
        }
    }

    pub(super) fn season_mut(&mut self) -> Option<&mut SeasonPlayback> {
        match self {
            Self::Season { playback, .. } => Some(playback),
            _ => None,
        }
    }

    pub(super) fn cached(&self) -> Option<&CachedPlayback> {
        match self {
            Self::Offline { playback, .. } => Some(playback),
            _ => None,
        }
    }

    pub(super) fn cached_mut(&mut self) -> Option<&mut CachedPlayback> {
        match self {
            Self::Offline { playback, .. } => Some(playback),
            _ => None,
        }
    }

    pub(super) fn local_info(&self) -> Option<&LocalInfo> {
        match self {
            Self::Offline { info, .. } | Self::LocalFile { info, .. } => Some(info),
            _ => None,
        }
    }

    pub(super) fn local_info_mut(&mut self) -> Option<&mut LocalInfo> {
        match self {
            Self::Offline { info, .. } | Self::LocalFile { info, .. } => Some(info),
            _ => None,
        }
    }

    pub(super) fn season_to_restore(&self) -> Option<SeasonVisit> {
        match self {
            Self::Vod { restore_season, .. } => *restore_season,
            _ => None,
        }
    }
}

impl DetailView {
    pub(super) fn playback_kind(&self) -> PlaybackKind {
        self.mode.kind()
    }

    pub(super) fn external_video_link(&self) -> Option<&VideoLink> {
        self.mode
            .video_link()
            .filter(|_| self.playback_kind().supports_external_web_link())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        LayoutChoice, PlaybackKind, PlaybackKind::*, PlaybackLayout::*, PlaybackLayouts, SeasonKind,
    };

    const ANIME: PlaybackKind = Season(SeasonKind::Anime);
    const FILM: PlaybackKind = Season(SeasonKind::Film);
    const COURSE: PlaybackKind = Season(SeasonKind::Course);

    #[test]
    fn layouts_distinguish_series_from_videos_and_exclude_audio() {
        for (video, bangumi) in [(Standard, Theater), (Theater, Standard)] {
            let layouts = PlaybackLayouts { video, bangumi, live: Theater };
            for kind in [Vod, COURSE, LocalFile, OfflineVideo] {
                assert_eq!(kind.default_layout(layouts), video);
            }
            for kind in [ANIME, FILM] {
                assert_eq!(kind.default_layout(layouts), bangumi);
            }
            assert_eq!(OfflineAudio.default_layout(layouts), Standard);
        }
    }

    #[test]
    fn redirected_video_uses_the_series_layout_only_on_first_resolution() {
        let layouts = PlaybackLayouts { bangumi: Theater, ..Default::default() };
        let mut layout = LayoutChoice::PendingVideo(layouts);
        assert!(!layout.is_theater());
        layout.resolve(ANIME);
        assert!(layout.is_theater());
        layout.toggle();
        layout.resolve(FILM);
        assert!(!layout.is_theater());
        assert_eq!(layouts.bangumi, Theater);
    }

    #[test]
    fn manual_choice_during_loading_wins_over_the_resolved_default() {
        let layouts = PlaybackLayouts { video: Theater, bangumi: Theater, live: Standard };
        let mut layout = LayoutChoice::PendingVideo(layouts);
        assert!(layout.is_theater());
        layout.toggle();
        layout.resolve(ANIME);
        assert!(!layout.is_theater());
    }

    const MODES: [(&str, PlaybackKind); 7] = [
        ("UGC", Vod),
        ("anime", ANIME),
        ("film", FILM),
        ("course", COURSE),
        ("offline video", OfflineVideo),
        ("offline audio", OfflineAudio),
        ("local file", LocalFile),
    ];

    type Capability = (fn(PlaybackKind) -> bool, &'static [PlaybackKind]);

    fn assert_capabilities(cases: &[(&str, Capability)]) {
        for &(capability, (supports, expected)) in cases {
            for (mode, kind) in MODES {
                assert_eq!(supports(kind), expected.contains(&kind), "{mode}: {capability}");
            }
        }
    }

    #[test]
    fn online_operations_require_the_right_playback_kind() {
        use PlaybackKind as K;

        let standard_video = &[Vod, ANIME, FILM];
        let online = &[Vod, ANIME, FILM, COURSE];
        assert_capabilities(&[
            ("online", (K::is_online, online)),
            (
                "merge and sync online watch history",
                (K::supports_online_history_sync, &[Vod]),
            ),
            ("fetch danmaku", (K::supports_online_danmaku, online)),
            ("send danmaku", (K::supports_danmaku_send, online)),
            ("open linked comments", (K::supports_comments, online)),
            (
                "show comments automatically",
                (K::supports_automatic_comments, standard_video),
            ),
            ("open the download panel", (K::supports_download_panel, standard_video)),
            ("run video actions", (K::supports_video_actions, standard_video)),
            ("offer recommendations", (K::supports_related_videos, standard_video)),
            ("fetch chapters and heatmap", (K::supports_online_timeline, online)),
            ("cast", (K::supports_cast, online)),
        ]);
    }

    #[test]
    fn cached_features_do_not_imply_online_access() {
        use PlaybackKind as K;

        assert_capabilities(&[
            ("offline", (K::is_offline, &[OfflineVideo, OfflineAudio])),
            ("local file", (K::is_local_file, &[LocalFile])),
            (
                "display danmaku controls",
                (K::supports_danmaku_controls, &[Vod, ANIME, FILM, COURSE, OfflineVideo]),
            ),
            ("read cached danmaku", (K::uses_cached_danmaku, &[OfflineVideo])),
            (
                "link to original video",
                (
                    K::supports_external_web_link,
                    &[Vod, ANIME, FILM, COURSE, OfflineVideo, OfflineAudio],
                ),
            ),
            (
                "number the part in the resume hint",
                (K::uses_numbered_resume_hint, &[Vod, OfflineVideo]),
            ),
        ]);
    }
}
