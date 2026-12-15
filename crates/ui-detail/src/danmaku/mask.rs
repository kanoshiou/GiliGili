use ui_core::network::{Priority, ReadExecutor};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

use app_core::danmaku::mask::{Segment, Track};
use gpui_kit::{Context, Task};

use super::{Account, DetailView};

#[derive(Default)]
pub(super) enum Mask {
    #[default]
    Idle,
    Loading {
        _task: Task<()>,
    },
    Missing,
    Failed,
    Ready(Timeline),
}

pub(super) struct Timeline {
    track: Arc<Track>,
    segments: BTreeMap<usize, SegmentLoad>,
}

enum SegmentLoad {
    Loading { _task: Task<()> },
    Ready(Arc<Segment>),
    Failed,
}

impl Mask {
    pub(super) fn segments(&self) -> [Option<Arc<Segment>>; 2] {
        let Self::Ready(timeline) = self else {
            return [None, None];
        };
        let mut segments = timeline.segments.values().filter_map(|segment| match segment {
            SegmentLoad::Ready(segment) => Some(segment.clone()),
            _ => None,
        });
        std::array::from_fn(|_| segments.next())
    }
}

impl DetailView {
    pub(super) fn update_danmaku_mask(&mut self, position: Duration, cx: &mut Context<Self>) {
        if !self.danmaku.avoid_subjects() {
            return;
        }
        let state = &mut self.danmaku;
        match &mut state.mask {
            Mask::Idle => {
                let Some(video) = state.video.clone() else {
                    return;
                };
                let cookie = state.account.as_ref().ok().and_then(Account::cookie);
                let api = self.api.clone();
                let task = cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn_read(Priority::Background, async move {
                            api.danmaku().danmaku_mask(&video.bvid, video.cid, cookie.as_ref())
                        })
                        .await;
                    let _ = view.update(cx, |view, cx| {
                        view.danmaku.mask = match result {
                            Ok(Some(track)) => Mask::Ready(Timeline {
                                track: Arc::new(track),
                                segments: BTreeMap::new(),
                            }),
                            Ok(None) => Mask::Missing,
                            Err(_) => Mask::Failed,
                        };
                        view.update_danmaku(cx);
                        cx.notify();
                    });
                });
                state.mask = Mask::Loading { _task: task };
            }
            Mask::Ready(timeline) => {
                let indexes = timeline.track.segments_near(position);
                timeline.segments.retain(|index, _| indexes.contains(&Some(*index)));
                for index in indexes.into_iter().flatten() {
                    timeline.segments.entry(index).or_insert_with(|| {
                        let track = timeline.track.clone();
                        SegmentLoad::Loading {
                            _task: cx.spawn(async move |view, cx| {
                                let segment = cx
                                    .background_executor()
                                    .spawn(async move { track.segment(index) })
                                    .await;
                                let _ = view.update(cx, |view, cx| {
                                    if let Mask::Ready(timeline) = &mut view.danmaku.mask
                                        && let Some(load) = timeline.segments.get_mut(&index)
                                    {
                                        *load = segment.map_or(SegmentLoad::Failed, |segment| {
                                            SegmentLoad::Ready(Arc::new(segment))
                                        });
                                        cx.notify();
                                    }
                                });
                            }),
                        }
                    });
                }
            }
            Mask::Loading { .. } | Mask::Missing | Mask::Failed => {}
        }
    }
}
