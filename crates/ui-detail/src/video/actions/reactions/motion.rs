use std::{
    f32::consts::{PI, TAU},
    time::Duration,
};

use gpui_kit::{
    AvailableSpace, Bounds, Hsla, LineCap, PathBuilder, PathStyle, Pixels, StrokeOptions,
    Transformation, Window,
    base::{POPUP_PRIORITY, Placement, Positioner},
    canvas,
    component::ActiveTheme,
    div, point,
    prelude::*,
    px, radians, size,
};

use ui_kit::ui;

use super::{BUTTON_HEIGHT, BUTTON_PAD, ICON_SIZE, Reaction, TripleFeedback, hold::ChargeFrame};

const COUNT_ROLL: Duration = ui::motion::PAGE;
const LIKE_PULSE: Duration = Duration::from_millis(280);
const FADE: Duration = ui::motion::MENU;
const COIN_FLIP: Duration = Duration::from_millis(320);
const COIN_LABEL: Duration = Duration::from_millis(400);
const SHAKE: Duration = Duration::from_millis(220);
const COIN_LIMIT_SHAKE: Duration = Duration::from_millis(200);
const WAVE_STEP: Duration = Duration::from_millis(56);
pub(super) const NOTICE_HOLD: Duration = Duration::from_millis(1200);
pub(super) const NOTICE_FADE: Duration = FADE;

#[derive(Clone, Copy)]
pub(in crate::video::actions) enum ReactionEffect {
    Like { selected: bool, previous_count: Option<u64> },
    Coin(u8),
    Triple(TripleFeedback),
    Rejected(Reaction),
    CoinLimit,
}

impl ReactionEffect {
    pub(super) fn is_running(self, age: Duration) -> bool {
        age < match self {
            Self::Like { selected: true, .. } => LIKE_PULSE,
            Self::Like { selected: false, .. } => FADE,
            Self::Coin(_) => COIN_LABEL,
            Self::Triple(_) => COIN_LABEL + 2 * WAVE_STEP,
            Self::Rejected(_) => SHAKE,
            Self::CoinLimit => COIN_LIMIT_SHAKE,
        }
    }
}

impl Reaction {
    fn wave_delay(self) -> Duration {
        match self {
            Self::Like => Duration::ZERO,
            Self::Coin => WAVE_STEP,
            Self::Favorite => 2 * WAVE_STEP,
        }
    }
}
#[derive(Default)]
pub(super) struct EffectFrame {
    pub(super) before_wave: bool,
    pulse: Option<f32>,
    coin_label: Option<(u8, f32)>,
    count_roll: Option<(u64, f32)>,
    pub(super) fade: f32,
    pub(super) shake: f32,
}

impl EffectFrame {
    pub(super) fn sample(reaction: Reaction, effect: ReactionEffect, age: Duration) -> Self {
        let mut frame = Self::default();
        match effect {
            ReactionEffect::Like { selected, previous_count } if reaction == Reaction::Like => {
                if selected {
                    frame.pulse = running(age, LIKE_PULSE);
                    frame.count_roll = previous_count.zip(running(age, COUNT_ROLL));
                } else {
                    frame.fade = running(age, FADE).map_or(0., |t| 1. - t);
                }
            }
            ReactionEffect::Coin(added) if reaction == Reaction::Coin => {
                frame.pulse = running(age, COIN_FLIP);
                frame.coin_label = running(age, COIN_LABEL).map(|t| (added, t));
            }
            ReactionEffect::Triple(result) if result.added(reaction) => {
                if let Some(age) = age.checked_sub(reaction.wave_delay()) {
                    let duration = if reaction == Reaction::Coin {
                        COIN_FLIP
                    } else {
                        LIKE_PULSE
                    };
                    frame.pulse = running(age, duration);
                    if reaction == Reaction::Coin {
                        frame.coin_label = running(age, COIN_LABEL).map(|t| (result.coins_added(), t));
                    }
                } else {
                    frame.before_wave = !reaction.selected(result.before);
                }
            }
            ReactionEffect::Rejected(target) if reaction == target => {
                frame.shake = running(age, SHAKE).map_or(0., |t| {
                    interpolate(t, &[(0., 0.), (0.18, -4.), (0.40, 4.), (0.68, -2.), (1., 0.)])
                });
            }
            ReactionEffect::CoinLimit if reaction == Reaction::Coin => {
                frame.shake = running(age, COIN_LIMIT_SHAKE).map_or(0., |t| {
                    interpolate(t, &[(0., 0.), (0.25, -3.), (0.5, 3.), (0.75, -1.5), (1., 0.)])
                });
            }
            _ => {}
        }
        frame
    }

    pub(super) fn transform(&self, reaction: Reaction, tense: f32) -> Transformation {
        let mut transform = Transformation::default();
        let mut y = 0.;
        if let Some(t) = self.pulse {
            if reaction == Reaction::Coin {
                transform = transform.with_scaling(size(1. - 0.88 * (PI * t).sin(), 1.));
                y = -4. * (PI * t).sin();
            } else {
                let scale = interpolate(t, &[(0., 1.), (0.29, 1.26), (0.58, 0.95), (1., 1.)]);
                transform = transform
                    .with_scaling(size(scale, scale))
                    .with_rotation(radians(-10_f32.to_radians() * (1. - t).powi(2)));
            }
        }
        transform.with_translation(point(px(tense), px(y)))
    }
}

pub(super) fn reaction_notice(message: String, opacity: f32, offset: Pixels) -> impl IntoElement {
    canvas(
        move |trigger, window, cx| {
            let hint = div()
                .bg(cx.theme().tokens.popover)
                .text_color(cx.theme().popover_foreground)
                .border_1()
                .border_color(cx.theme().border)
                .rounded(cx.theme().radius)
                .max_w(px(320.))
                .px_2()
                .py_0p5()
                .text_sm()
                .child(message)
                .opacity(opacity);
            let mut popup = Positioner::side(trigger)
                .placement(Placement::Top)
                .offset(offset)
                .child(hint)
                .into_any_element();
            popup.layout_as_root(AvailableSpace::min_size(), window, cx);
            window.defer_draw(popup, point(px(0.), px(0.)), POPUP_PRIORITY, None);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

fn interpolate(t: f32, stops: &[(f32, f32)]) -> f32 {
    for segment in stops.windows(2) {
        let [(start, from), (end, to)] = segment else {
            continue;
        };
        if t <= *end {
            let phase = (t - start) / (end - start);
            let eased = 1. - (1. - phase).powi(2);
            return from + (to - from) * eased;
        }
    }
    stops.last().map_or(0., |(_, value)| *value)
}

pub(super) fn fraction(elapsed: Duration, duration: Duration) -> f32 {
    (elapsed.as_secs_f32() / duration.as_secs_f32()).min(1.)
}

fn running(elapsed: Duration, duration: Duration) -> Option<f32> {
    (elapsed < duration).then(|| fraction(elapsed, duration))
}

pub(super) struct ReactionVisual {
    pub(super) reaction: Reaction,
    pub(super) selected: bool,
    pub(super) charging: Option<ChargeFrame>,
    pub(super) effect: EffectFrame,
}

impl ReactionVisual {
    pub(super) fn overlay(&self, accent: Hsla) -> Option<gpui_kit::Div> {
        let pulse = self.effect.pulse;
        let charge = self.charging;
        let amount = self.effect.coin_label;
        if pulse.is_none() && charge.is_none() && amount.is_none() {
            return None;
        }
        Some(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(ICON_SIZE + 2. * BUTTON_PAD))
                .h(px(BUTTON_HEIGHT))
                .when(pulse.is_some() || charge.is_some(), |layer| {
                    layer.child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                if let Some(frame) = charge {
                                    paint_arc(
                                        bounds,
                                        11.,
                                        frame.progress,
                                        accent.opacity(0.72 * frame.opacity),
                                        window,
                                    );
                                }
                                if let Some(t) = pulse {
                                    paint_arc(
                                        bounds,
                                        8. + 7. * t,
                                        1.,
                                        accent.opacity(0.55 * (1. - t)),
                                        window,
                                    );
                                }
                            },
                        )
                        .size_full(),
                    )
                })
                .children(amount.map(|(count, t)| {
                    div()
                        .absolute()
                        .bottom_full()
                        .mb(px(t * 10.))
                        .left_0()
                        .right_0()
                        .text_center()
                        .text_xs()
                        .font_features(ui::tabular_numbers())
                        .text_color(accent.opacity(0.72 * (1. - t)))
                        .child(format!("+{count}"))
                })),
        )
    }
}

pub(super) fn reaction_count(
    count: u64,
    frame: &EffectFrame,
    muted: Hsla,
    accent: Hsla,
) -> gpui_kit::Div {
    let current = ui::reaction_count(count);
    let transition = frame.count_roll.map(|(before, t)| (ui::reaction_count(before), t));
    let highlight = transition
        .as_ref()
        .filter(|(old, _)| old == &current)
        .map_or(0., |(_, t)| 1. - t);
    let count_slot = div()
        .font_features(ui::tabular_numbers())
        .text_color(muted.blend(accent.opacity(highlight)));
    if let Some((old, t)) = transition.filter(|(old, _)| old != &current) {
        let layer = |text| div().col_start(1).row_start(1).relative().child(text);
        count_slot
            .grid()
            .grid_cols_max_content(1)
            .grid_rows_max_content(1)
            .overflow_hidden()
            .child(layer(old).top(px(-4. * t)).opacity(1. - t))
            .child(layer(current).top(px(4. * (1. - t))).opacity(t))
    } else {
        count_slot.child(current)
    }
}

fn paint_arc(bounds: Bounds<Pixels>, radius: f32, progress: f32, color: Hsla, window: &mut Window) {
    if progress <= 0. || color.a <= 0. {
        return;
    }
    let center = bounds.center();
    let mut path = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: 1.,
        line_cap: LineCap::Round,
        ..StrokeOptions::default()
    }));
    let steps = (48. * progress).ceil() as usize;
    for step in 0..=steps {
        let theta = TAU * progress * step as f32 / steps as f32 - PI / 2.;
        let p = center + point(px(theta.cos() * radius), px(theta.sin() * radius));
        if step == 0 {
            path.move_to(p);
        } else {
            path.line_to(p);
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::video::{Relation, Vote};

    #[test]
    fn coin_limit_shake_moves_the_coin_button_for_200_ms() {
        let effect = ReactionEffect::CoinLimit;
        for (millis, offset) in [(0, 0.), (50, -3.), (100, 3.), (150, -1.5), (200, 0.)] {
            let age = Duration::from_millis(millis);
            assert_eq!(EffectFrame::sample(Reaction::Coin, effect, age).shake, offset);
            assert_eq!(EffectFrame::sample(Reaction::Like, effect, age).shake, 0.);
        }
        assert!(effect.is_running(Duration::from_millis(199)));
        assert!(!effect.is_running(Duration::from_millis(200)));
    }

    #[test]
    fn combo_only_animates_new_reactions_and_reports_actual_coin_delta() {
        let before = Relation { vote: Vote::Like, coins: 1, ..Relation::default() };
        let after = Relation { coins: 2, favorited: true, ..before };
        let feedback = TripleFeedback::new(before, after, false);
        let effect = ReactionEffect::Triple(feedback);
        assert!(EffectFrame::sample(Reaction::Like, effect, WAVE_STEP).pulse.is_none());
        assert_eq!(
            EffectFrame::sample(Reaction::Coin, effect, WAVE_STEP).coin_label,
            Some((1, 0.))
        );
        assert!(EffectFrame::sample(Reaction::Favorite, effect, WAVE_STEP).before_wave);
        assert!(
            EffectFrame::sample(Reaction::Favorite, effect, 2 * WAVE_STEP)
                .pulse
                .is_some()
        );
        assert_eq!(feedback.message(), "已补齐三连 · 已投 1 枚硬币、已收藏至默认夹");
    }

    #[test]
    fn unconfirmed_coin_count_never_claims_a_full_combo() {
        let before = Relation::default();
        let after = Relation { vote: Vote::Like, favorited: true, ..before };
        let feedback = TripleFeedback::new(before, after, true);
        assert_eq!(
            feedback.message(),
            "三连部分完成 · 已点赞、已投币，枚数待确认、已收藏至默认夹"
        );
        assert_eq!(feedback.coins_added(), 0);
    }
}
