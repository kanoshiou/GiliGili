use std::time::{Duration, Instant};

use gpui_kit::{
    Bounds, ContentMask, Context, Hsla, LineCap, LineJoin, PathBuilder, PathStyle, Pixels,
    StrokeOptions, Window, canvas, point, prelude::*, px, rgb,
};

use super::{ARM_DISTANCE, Direction, Preview};
use crate::ui::{
    Palette,
    motion::{self, ease as ease_out},
};

const HEIGHT: f32 = 96.;
const WIDTH_SCALE: f32 = 2. / 3.;
const REVEAL_AT_ARM: f32 = 26.;
const OVERPULL: f32 = 14.;
const POP_DURATION: Duration = motion::PAGE;
const CANCEL_DURATION: Duration = motion::SIDEBAR;
const CONFIRM_DURATION: Duration = motion::MENU;

#[derive(Default)]
pub(crate) struct SwipeCue {
    phase: Phase,
}

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Idle,
    Following {
        snapshot: Snapshot,
        snap: Option<Instant>,
    },
    Exiting {
        snapshot: Snapshot,
        exit: Exit,
        started_at: Instant,
    },
}

#[derive(Clone, Copy, PartialEq)]
struct Snapshot {
    direction: Direction,
    reveal: f32,
    opacity: f32,
    armed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Exit {
    Cancelled,
    Confirmed,
}

struct Frame {
    snapshot: Snapshot,
    opacity: f32,
    scale_x: f32,
    scale_y: f32,
    translation: f32,
    arrow_scale: f32,
}

impl Snapshot {
    fn new(preview: Preview) -> Self {
        let distance = f32::from(preview.distance);
        let arm = f32::from(ARM_DISTANCE);
        let slope = REVEAL_AT_ARM / arm;
        let reveal = if distance <= arm {
            distance * slope
        } else {
            REVEAL_AT_ARM - OVERPULL * (-(distance - arm) * slope / OVERPULL).exp_m1()
        };
        Self {
            direction: preview.direction,
            reveal: reveal * WIDTH_SCALE,
            opacity: (distance / REVEAL_AT_ARM).min(1.),
            armed: preview.armed,
        }
    }
}

impl SwipeCue {
    pub(super) fn follow(&mut self, preview: Option<Preview>, cx: &mut Context<Self>) {
        if let Some(preview) = preview {
            let snap = match self.phase {
                Phase::Following { snapshot, snap }
                    if preview.armed && preview.direction == snapshot.direction =>
                {
                    snap
                }
                _ => None,
            };
            self.set(Phase::Following { snapshot: Snapshot::new(preview), snap }, cx);
        } else if matches!(self.phase, Phase::Following { .. }) {
            self.set(Phase::Idle, cx);
        }
    }

    pub(super) fn arm(&mut self, preview: Preview, cx: &mut Context<Self>) {
        self.set(
            Phase::Following {
                snapshot: Snapshot::new(preview),
                snap: (!cx.reduce_motion()).then(Instant::now),
            },
            cx,
        );
    }

    pub(super) fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Phase::Following { snapshot, .. } = self.phase {
            self.exit(snapshot, Exit::Cancelled, cx);
        }
    }

    pub(super) fn clear_unconfirmed(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Exiting { exit: Exit::Confirmed, .. }) {
            self.set(Phase::Idle, cx);
        }
    }

    pub(super) fn confirm(&mut self, preview: Preview, cx: &mut Context<Self>) {
        self.exit(Snapshot::new(preview), Exit::Confirmed, cx);
    }

    fn exit(&mut self, snapshot: Snapshot, exit: Exit, cx: &mut Context<Self>) {
        let phase = if cx.reduce_motion() {
            Phase::Idle
        } else {
            Phase::Exiting { snapshot, exit, started_at: Instant::now() }
        };
        self.set(phase, cx);
    }

    fn set(&mut self, phase: Phase, cx: &mut Context<Self>) {
        if self.phase != phase {
            self.phase = phase;
            cx.notify();
        }
    }

    fn sample(&mut self, now: Instant, reduce_motion: bool) -> Option<(Frame, bool)> {
        match &mut self.phase {
            Phase::Idle => None,
            Phase::Following { snapshot, snap } => {
                let arrow_scale = snap.and_then(|started_at| {
                    let progress = progress(now, started_at, POP_DURATION);
                    (!reduce_motion && progress < 1.).then(|| {
                        const PEAK: f32 = 0.35;
                        if progress < PEAK {
                            lerp(0.92, 1.26, ease_out(progress / PEAK))
                        } else {
                            lerp(1.26, 1., ease_out((progress - PEAK) / (1. - PEAK)))
                        }
                    })
                });
                if arrow_scale.is_none() {
                    *snap = None;
                }
                let mut frame = Frame::new(*snapshot);
                frame.arrow_scale = arrow_scale.unwrap_or(1.);
                Some((frame, arrow_scale.is_some()))
            }
            Phase::Exiting { snapshot, exit, started_at } => {
                let duration = match exit {
                    Exit::Cancelled => CANCEL_DURATION,
                    Exit::Confirmed => CONFIRM_DURATION,
                };
                let time = progress(now, *started_at, duration);
                if reduce_motion || time >= 1. {
                    self.phase = Phase::Idle;
                    return None;
                }
                let mut frame = Frame::new(*snapshot);
                match exit {
                    Exit::Cancelled => {
                        let eased = ease_out(time);
                        frame.opacity = 1. - eased;
                        frame.scale_x = 1. - eased;
                    }
                    Exit::Confirmed => {
                        let eased = ease_out(time);
                        let scale = lerp(1.04, 0.82, eased);
                        frame.opacity = 1. - eased;
                        frame.scale_x = scale;
                        frame.scale_y = scale;
                        frame.translation = 8. * eased + snapshot.reveal * (1. - scale);
                    }
                }
                Some((frame, true))
            }
        }
    }
}

impl Render for SwipeCue {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cue = self.sample(Instant::now(), cx.reduce_motion()).map(|(frame, moving)| {
            if moving {
                window.request_animation_frame();
            }
            let palette = Palette::current(window, cx);
            let color = if frame.snapshot.armed {
                palette.accent
            } else {
                palette.muted
            };
            (frame, Hsla::from(rgb(color)))
        });
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                if let Some((frame, color)) = cue {
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        frame.paint(bounds, color, window);
                    });
                }
            },
        )
        .absolute()
        .inset_0()
    }
}

impl Frame {
    fn new(snapshot: Snapshot) -> Self {
        Self {
            snapshot,
            opacity: 1.,
            scale_x: 1.,
            scale_y: 1.,
            translation: 0.,
            arrow_scale: 1.,
        }
    }

    fn paint(self, bounds: Bounds<Pixels>, color: Hsla, window: &mut Window) {
        let (edge, sign) = match self.snapshot.direction {
            Direction::Back => (bounds.left(), 1.),
            Direction::Forward => (bounds.right(), -1.),
        };
        let middle = bounds.top() + bounds.size.height / 2.;
        let width = self.snapshot.reveal;
        let at = |x: f32, y: f32| {
            point(
                edge + px(sign * (x * self.scale_x + self.translation)),
                middle + px((y - HEIGHT / 2.) * self.scale_y),
            )
        };
        let opacity = self.snapshot.opacity * self.opacity;
        let mut outline = PathBuilder::stroke(px(1.));
        outline.move_to(at(0., 2.));
        outline.cubic_bezier_to(at(width, 32.), at(0., 14.), at(width, 16.));
        outline.line_to(at(width, 64.));
        outline.cubic_bezier_to(at(0., 94.), at(width, 80.), at(0., 82.));
        if let Ok(path) = outline.build() {
            window.paint_path(path, color.opacity(0.68 * opacity));
        }

        let mut arrow = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
            line_width: 1.5,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..StrokeOptions::default()
        }));
        let arrow_at = |x, y| at(width / 2. + x * self.arrow_scale, HEIGHT / 2. + y * self.arrow_scale);
        arrow.move_to(arrow_at(2.5, -5.));
        arrow.line_to(arrow_at(-2.5, 0.));
        arrow.line_to(arrow_at(2.5, 5.));
        if let Ok(path) = arrow.build() {
            let arrow_opacity = (width / (16. * WIDTH_SCALE)).min(1.);
            window.paint_path(path, color.opacity(arrow_opacity * opacity));
        }
    }
}

fn progress(now: Instant, started_at: Instant, duration: Duration) -> f32 {
    (now.saturating_duration_since(started_at).as_secs_f32() / duration.as_secs_f32()).min(1.)
}

fn lerp(start: f32, end: f32, amount: f32) -> f32 {
    start + (end - start) * amount
}
