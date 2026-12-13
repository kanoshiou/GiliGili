use std::{sync::Arc, time::Duration};

use gpui_kit::{Bounds, Hsla, LineLayout, Pixels, Point, Rgba, Window, point, px, rgb, size};

use super::{Cue, Text};
use crate::ui::theme::player;

const INTERVAL: Duration = Duration::from_millis(500);
const APPEAR_SECONDS: f64 = 0.18;
const ACCENT_SECONDS: f64 = 0.42;
const ACCENT_COUNT: usize = 100;
const ACTIVE_FRACTION: f64 = 0.7;
const TEXT_GAP_EM: f32 = 0.64;
const DIGIT_GAP_EM: f32 = 0.08;

struct Step {
    at: f64,
    digits: Arc<LineLayout>,
    count: usize,
}

pub(super) struct Counter {
    bounds: Bounds<Pixels>,
    sign: Arc<LineLayout>,
    steps: Vec<Step>,
    visible: usize,
    opacity: f32,
    ink: Rgba,
}

impl Text {
    pub(super) fn add_counter(
        &mut self,
        cue: &Cue,
        font_size: f32,
        mut layout: impl FnMut(String, f32) -> Arc<LineLayout>,
    ) {
        let font_size = (font_size * 0.44).max(10.).min(font_size * 0.6);
        let sign = layout("×".into(), font_size);
        let mut steps = Vec::new();
        let mut digits_width = px(0.);
        let mut count = 1;
        for group in cue.occurrences[1..].chunk_by(|a, b| bucket(a.delay) == bucket(b.delay)) {
            count += group.len();
            let digits = layout(count.to_string(), font_size);
            digits_width = digits_width.max(digits.width);
            steps.push(Step {
                at: cue.position + bucket(group[0].delay) as f64 * INTERVAL.as_secs_f64(),
                digits,
                count,
            });
        }
        let gap = px(font_size * TEXT_GAP_EM - 2. + self.outline);
        let width = sign.width + digits_width + px(font_size * DIGIT_GAP_EM);
        let height = px(font_size * 1.4);
        let left = self.width - self.padding_x + gap;
        let top = (self.height - height) * 0.32;
        self.width += gap + width;
        self.counter = Some(Box::new(Counter {
            bounds: Bounds::new(point(left, top), size(width, height)),
            sign,
            steps,
            visible: 0,
            opacity: 0.,
            ink: rgb(player::INK),
        }));
    }
}

fn bucket(delay: Duration) -> u128 {
    delay.as_nanos().div_ceil(INTERVAL.as_nanos())
}

fn ease(elapsed: f64, duration: f64) -> f32 {
    let t = (elapsed / duration).clamp(0., 1.) as f32;
    t * t * (3. - 2. * t)
}

impl Counter {
    pub(super) fn fit_duration(&mut self, start: f64, end: f64) {
        let interval = INTERVAL.as_secs_f64();
        let last = start + ((end - start) * ACTIVE_FRACTION / interval).floor() * interval;
        let keep = self.steps.partition_point(|step| step.at < last);
        if keep < self.steps.len()
            && let Some(mut total) = self.steps.pop()
        {
            total.at = last;
            self.steps.truncate(keep);
            self.steps.push(total);
        }
    }

    pub(super) fn update(&mut self, position: f64, reduced: bool, accent: Rgba) -> bool {
        self.visible = if reduced {
            self.steps.len()
        } else {
            self.steps.partition_point(|step| step.at <= position)
        };
        let visible = &self.steps[..self.visible];
        let Some(first) = visible.first() else {
            return false;
        };
        let progress = |step: &Step, duration| {
            if reduced {
                1.
            } else {
                ease(position - step.at, duration)
            }
        };
        self.opacity = progress(first, APPEAR_SECONDS);
        let milestone = visible.iter().find(|step| step.count >= ACCENT_COUNT);
        let tint = milestone.map_or(0., |step| progress(step, ACCENT_SECONDS));
        self.ink = rgb(player::INK).blend(accent.opacity(tint));
        self.opacity < 1. || (milestone.is_some() && tint < 1.)
    }

    pub(super) fn next_change(&self) -> Option<f64> {
        self.steps.get(self.visible).map(|step| step.at)
    }

    pub(super) fn paint(
        &self,
        origin: Point<Pixels>,
        offset_x: Pixels,
        opacity: f32,
        window: &mut Window,
    ) {
        let Some(step) = self.steps[..self.visible].last() else {
            return;
        };
        let local = Bounds::new(origin + self.bounds.origin, self.bounds.size);
        let bounds = Bounds::new(local.origin + point(offset_x, px(0.)), local.size);
        let opacity = opacity * self.opacity;
        if opacity <= 0. || !bounds.intersects(&window.content_mask().bounds) {
            return;
        }
        let color: Hsla = self.ink.opacity(0.86 * opacity).into();
        let baseline = local.center().y + (self.sign.ascent - self.sign.descent) / 2.;
        for (line, x) in [
            (&self.sign, local.left()),
            (&step.digits, local.right() - step.digits.width),
        ] {
            for run in &line.runs {
                for glyph in run.glyphs.iter() {
                    let _ = window.paint_glyph(
                        point(x, baseline) + glyph.position,
                        run.font_id,
                        glyph.id,
                        line.font_size,
                        color,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Palette, player::danmaku::Occurrence};
    use app_core::danmaku::{Mode, Part};
    use std::num::NonZeroU64;

    fn counter() -> Box<Counter> {
        let cue = Cue {
            occurrences: (1..=176)
                .map(|id| Occurrence {
                    id: NonZeroU64::new(id).unwrap(),
                    delay: Duration::from_millis(match id {
                        1 => 0,
                        2 => 100,
                        3..=99 => 500,
                        100 => 501,
                        _ => 4700,
                    }),
                })
                .collect(),
            position: 10.,
            mode: Mode::Top,
            font_size: None,
            color: 0xffffff,
            colorful: false,
            parts: smallvec::smallvec![Part::Text("仙人指路".into())],
            advanced: None,
            own: false,
        };
        let layout = |label: String, size: f32| {
            Arc::new(LineLayout {
                font_size: px(size),
                width: px(size * label.chars().count() as f32),
                ascent: px(size * 0.8),
                descent: px(size * 0.2),
                runs: Vec::new(),
                len: label.len(),
            })
        };
        let mut text = Text::regular(&cue, 40., 2., 0., layout);
        text.add_counter(&cue, 40., layout);
        text.counter.unwrap()
    }

    #[test]
    fn groups_bursts_and_keeps_geometry_and_opacity_stable_at_one_hundred() {
        let mut counter = counter();
        let accent = rgb(Palette::DARK.player().accent);
        let bounds = counter.bounds;
        assert_eq!(counter.sign.font_size, px(17.6));
        assert!(!counter.update(10.4, false, accent));
        assert_eq!(counter.visible, 0);
        assert_eq!(counter.next_change(), Some(10.5));
        assert!(counter.update(10.55, false, accent));
        assert!(!counter.update(10.8, false, accent));
        assert_eq!(counter.steps[counter.visible - 1].count, 99);
        assert_eq!(counter.next_change(), Some(11.));
        assert!(counter.update(11.21, false, accent));
        assert_eq!(counter.steps[counter.visible - 1].count, 100);
        let midway = rgb(player::INK).blend(accent.opacity(0.5));
        assert!((counter.ink.r - midway.r).abs() < 0.001);
        assert_eq!(counter.opacity, 1.);
        assert_eq!(counter.bounds, bounds);
        assert!(!counter.update(11.5, false, accent));
        assert_eq!(counter.ink, accent);
        assert!(!counter.update(10.8, false, accent));
        assert_eq!(counter.ink, rgb(player::INK));
    }

    #[test]
    fn theme_changes_recolor_an_already_highlighted_count_without_restarting_it() {
        let mut counter = counter();
        let light = rgb(Palette::for_light(ui_core::preferences::LightTheme::Mint)
            .player()
            .accent);
        let dark = rgb(Palette::DARK.player().accent);
        assert_ne!(light, dark);
        assert!(!counter.update(11.5, false, light));
        assert_eq!(counter.ink, light);
        let before = (counter.bounds, counter.visible, counter.opacity, counter.next_change());
        assert!(!counter.update(11.5, false, dark));
        assert_eq!(counter.ink, dark);
        assert_eq!(
            before,
            (counter.bounds, counter.visible, counter.opacity, counter.next_change())
        );
        assert!(!counter.update(11.5, true, light));
        assert_eq!(counter.ink, light);
    }

    #[test]
    fn short_lifetimes_leave_time_for_the_total_and_reduced_motion_skips_transitions() {
        let mut counter = counter();
        let accent = rgb(Palette::DARK.player().accent);
        counter.fit_duration(10., 12.);
        assert!(!counter.update(11.6, false, accent));
        assert_eq!(counter.steps[counter.visible - 1].count, 176);
        assert_eq!(counter.next_change(), None);
        assert!(!counter.update(10., true, accent));
        assert_eq!(counter.visible, counter.steps.len());
        assert_eq!(counter.opacity, 1.);
        assert_eq!(counter.ink, accent);
        assert_eq!(counter.next_change(), None);
    }
}
