mod panel;

use ui_core::network::{Priority, ReadExecutor};
use std::{num::NonZeroU64, time::Instant};

use app_core::{
    RequestError,
    links::Bvid,
    segments::{
        Behavior, CommunitySegment, Connection, Interval, PgcSegment, Policy, Preferences, SegmentSpec,
    },
};
use gpui_kit::{Context, Entity, Rgba, Task, rgb};

use media_core::playback::{Command, Phase};

use super::{DetailView, Playback, Progress};
use ui_core::sponsor;
use ui_kit::ui::{Palette, theme::segment_color};

#[derive(Clone, PartialEq, Eq)]
struct Video {
    bvid: Bvid,
    cid: NonZeroU64,
    is_pgc: bool,
}

#[derive(Default)]
pub(super) struct Segments {
    prefs: Preferences,
    video: Option<Video>,
    clips: Clips,
    request: Option<Task<()>>,
    error: Option<RequestError>,
    run: SegmentRun,
    panel: panel::Panel,
    preview: Option<Preview>,
}

struct Preview {
    end: f64,
    revision: u64,
}

#[derive(Default)]
struct Clips {
    community: Vec<CommunitySegment>,
    pgc: Vec<PgcSegment>,
}

pub(super) struct SegmentMarker {
    pub behavior: Behavior,
    pub label: &'static str,
    pub color: Rgba,
}

#[derive(Clone, Copy)]
enum Clip<'a> {
    Community(&'a CommunitySegment),
    Pgc(PgcSegment),
}

#[derive(PartialEq)]
enum ClipKey {
    Community(String),
    Unidentified(SegmentSpec),
    Pgc(PgcSegment),
}

impl Clip<'_> {
    fn behavior(self, duration: f64) -> Option<Behavior> {
        if !duration.is_finite() || duration <= 0. {
            return None;
        }
        let behavior = match self {
            Self::Community(segment) => segment.spec.behavior(),
            Self::Pgc(segment) => Behavior::Skip(segment.interval),
        };
        let bounded = |interval: Interval| Interval::new(interval.start(), interval.end().min(duration));
        match behavior {
            Behavior::Skip(interval) => bounded(interval).map(Behavior::Skip),
            Behavior::Mute(interval) => bounded(interval).map(Behavior::Mute),
            Behavior::Poi(point) if point > duration => None,
            Behavior::Full | Behavior::Poi(_) => Some(behavior),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Community(segment) => segment.spec.category().label(),
            Self::Pgc(segment) => segment.kind.label(),
        }
    }

    fn policy(self, prefs: &Preferences, behavior: Behavior) -> Policy {
        let policy = match self {
            Self::Community(segment) if prefs.enabled => prefs.for_category(segment.spec.category()),
            Self::Community(_) => Policy::Disabled,
            Self::Pgc(segment) => prefs.for_pgc(segment.kind),
        };
        if policy != Policy::Disabled
            && let Some(interval) = behavior.interval()
            && (matches!(self, Self::Community(_))
                && interval.end() - interval.start() < prefs.min_duration)
        {
            return Policy::ShowOnly;
        }
        policy
    }

    fn key(self) -> ClipKey {
        match self {
            Self::Community(segment) => match &segment.uuid {
                Some(id) => ClipKey::Community(id.clone()),
                None => ClipKey::Unidentified(segment.spec),
            },
            Self::Pgc(segment) => ClipKey::Pgc(segment),
        }
    }

    fn matches(self, key: &ClipKey) -> bool {
        match (self, key) {
            (Self::Community(segment), ClipKey::Community(id)) => segment.uuid.as_ref() == Some(id),
            (Self::Community(segment), ClipKey::Unidentified(spec)) => {
                segment.uuid.is_none() && &segment.spec == spec
            }
            (Self::Pgc(segment), ClipKey::Pgc(candidate)) => &segment == candidate,
            _ => false,
        }
    }
}

impl Clips {
    fn visible<'a>(
        &'a self,
        prefs: &'a Preferences,
        duration: f64,
    ) -> impl Iterator<Item = (Clip<'a>, Behavior, Policy)> {
        self.community
            .iter()
            .map(Clip::Community)
            .chain(self.pgc.iter().copied().map(Clip::Pgc))
            .filter_map(move |clip| {
                let behavior = clip.behavior(duration)?;
                let policy = clip.policy(prefs, behavior);
                (policy != Policy::Disabled).then_some((clip, behavior, policy))
            })
    }
}

#[derive(Default)]
struct SegmentRun {
    consumed: Vec<ClipKey>,
    once_mutes: Vec<Interval>,
    manual_mute: Option<Interval>,
    muted: bool,
    last_skip: Option<(f64, u64)>,
}

impl SegmentRun {
    fn skip_target(
        &mut self,
        clips: &Clips,
        prefs: &Preferences,
        position: f64,
        duration: f64,
        seek_revision: u64,
    ) -> Option<f64> {
        let mut end = None;
        for (clip, behavior, policy) in clips.visible(prefs, duration) {
            let Behavior::Skip(interval) = behavior else {
                continue;
            };
            if !interval.contains(position) {
                continue;
            }
            if self.last_skip.is_some_and(|(last_end, revision)| {
                seek_revision == revision && interval.end() <= last_end
            }) {
                continue;
            }
            match policy {
                Policy::AlwaysSkip => {}
                Policy::SkipOnce if !self.consumed.iter().any(|key| clip.matches(key)) => {
                    self.consumed.push(clip.key());
                }
                _ => continue,
            }
            end = Some(interval.end().max(end.unwrap_or_default()));
        }
        end
    }

    fn mute_at(
        &mut self,
        clips: &Clips,
        prefs: &Preferences,
        position: f64,
        duration: f64,
        playing: bool,
    ) -> bool {
        self.once_mutes.retain(|interval| interval.contains(position));
        self.manual_mute = self.manual_mute.filter(|interval| interval.contains(position));
        let mut always = false;
        for (clip, behavior, policy) in clips.visible(prefs, duration) {
            let Behavior::Mute(interval) = behavior else {
                continue;
            };
            if !interval.contains(position) {
                continue;
            }
            match policy {
                Policy::AlwaysSkip => always |= playing || self.muted,
                Policy::SkipOnce if playing && !self.consumed.iter().any(|key| clip.matches(key)) => {
                    self.consumed.push(clip.key());
                    self.once_mutes.push(interval);
                }
                _ => {}
            }
        }
        always || !self.once_mutes.is_empty() || self.manual_mute.is_some()
    }
}

impl DetailView {
    pub(super) fn sponsor_changed(&mut self, state: Entity<Connection>, cx: &mut Context<Self>) {
        if state.read(cx).issue().is_none() {
            self.segments.error = None;
        }
        cx.notify();
    }

    pub(super) fn segment_notice(&self, cx: &Context<Self>) -> Option<sponsor::Notice> {
        self.segments
            .community_enabled()
            .then(|| sponsor::notice(&self.segments.prefs, cx))
            .flatten()
    }

    pub fn set_segment_preferences(&mut self, prefs: &Preferences, cx: &mut Context<Self>) {
        if &self.segments.prefs == prefs {
            return;
        }
        let reload =
            self.segments.prefs.enabled != prefs.enabled || self.segments.prefs.server != prefs.server;
        let changed_server = self.segments.prefs.server != prefs.server;
        self.release_segment_effects();
        self.segments.prefs = prefs.clone();
        if reload {
            self.segments.request.take();
            self.segments.clips.community.clear();
            self.segments.error = None;
            if changed_server {
                self.segments.run.consumed.retain(|key| matches!(key, ClipKey::Pgc(_)));
            }
            if prefs.enabled {
                self.fetch_segments(false, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn select_segment_video(
        &mut self,
        bvid: Bvid,
        cid: NonZeroU64,
        is_pgc: bool,
        cx: &mut Context<Self>,
    ) {
        let video = Video { bvid, cid, is_pgc };
        if self.segments.video.as_ref() != Some(&video) {
            self.clear_segments();
            self.segments.video = Some(video);
            if self.segments.prefs.enabled {
                self.fetch_segments(false, cx);
            }
        }
    }

    pub(super) fn set_pgc_segments(&mut self, pgc: Vec<PgcSegment>) {
        self.segments.clips.pgc = pgc;
    }

    pub(super) fn clear_segments(&mut self) {
        self.cancel_segment_preview();
        self.release_segment_effects();
        self.segments.request.take();
        self.segments.video = None;
        self.segments.clips = Clips::default();
        self.segments.run = SegmentRun::default();
        self.segments.error = None;
        self.segments.panel = panel::Panel::default();
    }

    fn fetch_segments(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(video) = self
            .segments
            .video
            .clone()
            .filter(|_| self.segments.community_enabled())
        else {
            return;
        };
        let Some(server) = self.segments.prefs.configured_server() else {
            return;
        };
        let Some(attempt) =
            sponsor::connection(cx).update(cx, |state, _| state.begin(&server, Instant::now()))
        else {
            return;
        };
        self.segments.error = None;
        let api = self.api.clone();
        self.segments.request = Some(cx.spawn(async move |view, cx| {
            let response = cx
                .background_executor()
                .spawn_read(Priority::page(!refresh), async move {
                    api.segments()
                        .community_segments(&server, &video.bvid, video.cid, refresh)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                sponsor::finish(attempt, response.as_ref().map(|_| ()).map_err(|error| *error), cx);
                view.segments.request = None;
                match response {
                    Ok(clips) => view.segments.clips.community = clips,
                    Err(error) => view.segments.error = Some(error.into()),
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn update_segments(&mut self) {
        let Playback::Active { status, progress, .. } = &self.playback else {
            return;
        };
        if !matches!(progress, Progress::Following) || status.confirmed_position.is_none() {
            return;
        }
        let (position, duration, revision) = (status.position, status.duration, status.seek_revision);
        if let Some(preview) = &self.segments.preview {
            if revision >= preview.revision && (position >= preview.end || status.phase == Phase::Ended)
            {
                self.cancel_segment_preview();
            }
            return;
        }
        if self.editing_segments() || self.interaction_waiting() {
            self.set_segment_mute(false);
            return;
        }
        if status.phase == Phase::Ended {
            self.release_segment_effects();
            return;
        }
        let playing = status.phase == Phase::Playing;
        let Segments { clips, prefs, run, .. } = &mut self.segments;
        if playing && let Some(end) = run.skip_target(clips, prefs, position, duration, revision) {
            self.seek_to(end);
            self.segments.run.last_skip = Some((end, self.seek_revision));
            return;
        }
        let muted = run.mute_at(clips, prefs, position, duration, playing);
        self.set_segment_mute(muted);
    }

    fn set_segment_mute(&mut self, muted: bool) {
        if self.segments.run.muted != muted {
            self.segments.run.muted = muted;
            if let Playback::Active { player, .. } = &self.playback {
                player.send(Command::SetSegmentMute(muted));
            }
        }
    }

    pub(super) fn moving_segment_position(&mut self) {
        self.segments.run.last_skip = None;
        self.set_segment_mute(false);
    }

    pub(super) fn release_segment_effects(&mut self) {
        self.segments.run.manual_mute = None;
        self.segments.run.once_mutes.clear();
        self.moving_segment_position();
    }

    pub(super) fn previewing_segment(&self) -> bool {
        self.segments.preview.is_some()
    }

    pub(super) fn cancel_segment_preview(&mut self) {
        if self.segments.preview.take().is_some()
            && let Playback::Active { player, .. } = &self.playback
        {
            player.send(Command::SetPaused(true));
        }
    }

    fn preview_segment(&mut self, start: f64, end: f64) {
        self.seek_to(start);
        if let Playback::Active {
            player,
            progress: Progress::Seeking { revision, .. },
            ..
        } = &self.playback
        {
            self.segments.preview = Some(Preview { end, revision: *revision });
            player.send(Command::SetPaused(false));
        }
    }

    pub(super) fn skip_manual_segment(&mut self) -> bool {
        let Some(Behavior::Skip(interval)) = self
            .manual_segments()
            .find(|behavior| matches!(behavior, Behavior::Skip(_)))
        else {
            return false;
        };
        self.seek_to(interval.end());
        true
    }

    pub(super) fn manual_skip_available(&self) -> bool {
        self.manual_segments()
            .any(|behavior| matches!(behavior, Behavior::Skip(_)))
    }

    pub(super) fn manual_segment(&self) -> Option<Behavior> {
        self.manual_segments().next()
    }

    fn manual_segments(&self) -> impl Iterator<Item = Behavior> {
        let status = match &self.playback {
            Playback::Active { status, progress: Progress::Following, .. }
                if status.confirmed_position.is_some()
                    && !self.editing_segments()
                    && !self.interaction_waiting()
                    && !self.previewing_segment() =>
            {
                Some(status)
            }
            _ => None,
        };
        status.into_iter().flat_map(|status| {
            self.segments
                .clips
                .visible(&self.segments.prefs, status.duration)
                .filter_map(|(_, behavior, policy)| {
                    let interval = behavior.interval()?;
                    (policy == Policy::Manual
                        && interval.contains(status.position)
                        && self.segments.run.manual_mute != Some(interval))
                    .then_some(behavior)
                })
        })
    }

    fn use_manual_segment(&mut self) {
        match self.manual_segment() {
            Some(Behavior::Skip(interval)) => {
                self.seek_to(interval.end());
            }
            Some(Behavior::Mute(interval)) => {
                self.segments.run.manual_mute = Some(interval);
                self.set_segment_mute(true);
            }
            _ => {}
        }
    }

    pub(super) fn segment_markers(&self, duration: f64) -> impl Iterator<Item = SegmentMarker> {
        self.segments
            .clips
            .visible(&self.segments.prefs, duration)
            .map(|(clip, behavior, _)| SegmentMarker {
                behavior,
                label: clip.label(),
                color: match clip {
                    Clip::Community(segment) => segment_color(segment.spec.category()),
                    Clip::Pgc(_) => rgb(Palette::DARK.success.ink),
                },
            })
    }
}

impl Segments {
    fn community_enabled(&self) -> bool {
        self.prefs.enabled && self.video.as_ref().is_some_and(|video| !video.is_pgc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::segments::{Action, Category, PgcKind};

    #[test]
    fn overlap_skips_once_but_always_reapplies_after_user_seek() {
        let community = [("once", 2., 4., Category::Sponsor), ("always", 3., 6., Category::Intro)]
            .into_iter()
            .map(|(id, start, end, category)| CommunitySegment {
                spec: SegmentSpec::new(category, Action::Skip, [start, end]).unwrap(),
                uuid: Some(id.into()),
                description: None,
            })
            .collect();
        let clips = Clips { community, pgc: vec![] };
        let mut prefs = Preferences { enabled: true, ..Preferences::default() };
        prefs.categories.insert(Category::Intro, Policy::AlwaysSkip);
        let mut run = SegmentRun::default();
        assert_eq!(run.skip_target(&clips, &prefs, 3.5, 20., 1), Some(6.));
        run.last_skip = Some((6., 2));
        assert_eq!(run.skip_target(&clips, &prefs, 5.95, 20., 2), None);
        assert_eq!(run.skip_target(&clips, &prefs, 2.5, 20., 3), None);
        assert_eq!(run.skip_target(&clips, &prefs, 3.5, 20., 3), Some(6.));
    }

    #[test]
    fn mute_once_releases_at_end_and_pgc_policy_is_independent() {
        let clips = Clips {
            community: vec![CommunitySegment {
                spec: SegmentSpec::new(Category::Jumpscare, Action::Mute, [2., 4.]).unwrap(),
                uuid: None,
                description: None,
            }],
            pgc: vec![
                PgcSegment {
                    kind: PgcKind::Opening,
                    interval: Interval::new(0., 2.).unwrap(),
                },
                PgcSegment {
                    kind: PgcKind::Ending,
                    interval: Interval::new(8., 10.).unwrap(),
                },
            ],
        };
        let mut prefs = Preferences {
            enabled: true,
            opening: Policy::AlwaysSkip,
            ending: Policy::Manual,
            ..Preferences::default()
        };
        let mut run = SegmentRun::default();
        assert!(!run.mute_at(&clips, &prefs, 2.5, 10., false));
        assert!(run.mute_at(&clips, &prefs, 2.5, 10., true));
        assert!(run.mute_at(&clips, &prefs, 3., 10., false));
        assert!(!run.mute_at(&clips, &prefs, 4., 10., true));
        assert!(!run.mute_at(&clips, &prefs, 2.5, 10., true));
        prefs.enabled = false;
        assert_eq!(run.skip_target(&clips, &prefs, 0.5, 10., 0), Some(2.));
        assert_eq!(run.skip_target(&clips, &prefs, 8.5, 9.9, 0), None);
        prefs.ending = Policy::AlwaysSkip;
        assert_eq!(run.skip_target(&clips, &prefs, 8.5, 9.9, 0), Some(9.9));
        assert_eq!(run.skip_target(&clips, &prefs, 7.9, 7.9, 0), None);
    }
}
