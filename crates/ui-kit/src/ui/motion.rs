use std::{rc::Rc, time::Duration};

use gpui_kit::{
    Animation,
    base::{Easing, ScrollbarEntrance, ScrollbarMotion, Spring},
    component::theme::MotionTokens,
};

pub use gpui_kit::base::animation::ease_out_cubic as ease;

pub const PRESS: Duration = Duration::from_millis(56);
pub const HOVER: Duration = Duration::from_millis(80);
pub const MENU: Duration = Duration::from_millis(120);
pub const PAGE: Duration = Duration::from_millis(140);
pub const DIALOG: Duration = Duration::from_millis(160);
pub const SIDEBAR: Duration = Duration::from_millis(180);

pub fn animation(duration: Duration) -> Animation {
    Animation::new(duration).with_easing(ease)
}

pub(super) fn configure(tokens: &mut MotionTokens) {
    tokens.duration_press = PRESS;
    tokens.duration_hover = HOVER;
    tokens.duration_fast = MENU;
    tokens.duration_normal = DIALOG;
    tokens.duration_slow = SIDEBAR;
    tokens.easing_enter = Easing::Custom(Rc::new(ease));
    tokens.easing_exit = tokens.easing_enter.clone();
    tokens.easing_move = tokens.easing_enter.clone();
    tokens.spring_control = Spring::new(HOVER);
    tokens.spring_move = Spring::new(PAGE).with_epsilon(0.1);
}

pub(super) fn scrollbar(motion: ScrollbarMotion) -> ScrollbarMotion {
    motion
        .with_enter(HOVER)
        .with_expand(HOVER)
        .with_exit(MENU)
        .with_entrance(ScrollbarEntrance::Fade)
        .with_thumb_hover_entrance(ScrollbarEntrance::Fade)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{
        Context, Modifiers, MouseButton, TestAppContext, TestDispatcher, Window,
        component::{
            Theme,
            button::{Button, ButtonCustomVariant, ButtonVariants},
        },
        div, point,
        prelude::*,
        px, white,
    };

    #[test]
    fn button_feedback_reverses_in_place_and_finishes_when_motion_is_reduced() {
        struct Control(gpui_kit::FocusHandle);

        impl Render for Control {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().p(px(20.)).child(
                    Button::new("control")
                        .custom(ButtonCustomVariant::new(cx).hover(white().opacity(0.5)).active(white()))
                        .track_focus(&self.0)
                        .tooltip("操作")
                        .size(px(40.)),
                )
            }
        }

        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(|cx| {
            gpui_kit::init(cx);
            Theme::update(cx, |theme| configure(&mut theme.motion));
        });
        let executor = app.executor();
        let (control, cx) = app.add_window_view(|_, cx| Control(cx.focus_handle()));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let draw = |cx: &mut gpui_kit::VisualTestContext, elapsed| {
            executor.advance_clock(elapsed);
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let bounds =
                    gpui_kit::Bounds::new(point(px(20.), px(20.)), gpui_kit::size(px(40.), px(40.)));
                window
                    .painted_quads()
                    .into_iter()
                    .find(|quad| quad.bounds == bounds.scale(window.scale_factor()))
                    .and_then(|quad| quad.background.as_solid())
                    .map_or(0., |color| color.a)
            })
        };
        let inside = point(px(35.), px(35.));
        let outside = point(px(90.), px(90.));
        let modifiers = Modifiers::default();
        assert_eq!(draw(cx, Duration::ZERO), 0.);
        cx.simulate_mouse_move(inside, None, modifiers);
        draw(cx, Duration::ZERO);
        let hover = draw(cx, HOVER / 2);
        assert!(hover > 0. && hover < 0.5);
        cx.simulate_mouse_move(outside, None, modifiers);
        assert_eq!(draw(cx, Duration::ZERO), hover);
        assert!(draw(cx, HOVER / 4) < hover);
        cx.simulate_mouse_move(inside, None, modifiers);
        draw(cx, Duration::ZERO);
        assert_eq!(draw(cx, HOVER), 0.5);
        cx.simulate_mouse_down(inside, MouseButton::Left, modifiers);
        draw(cx, Duration::ZERO);
        let press = draw(cx, PRESS / 2);
        assert!(press > 0.5 && press < 1.);
        cx.simulate_mouse_up(inside, MouseButton::Left, modifiers);
        assert_eq!(draw(cx, Duration::ZERO), press);
        assert_eq!(draw(cx, PRESS), 0.5);
        cx.simulate_mouse_down(inside, MouseButton::Left, modifiers);
        draw(cx, Duration::ZERO);
        cx.update(|_, cx| cx.set_reduce_motion(true));
        assert_eq!(draw(cx, Duration::ZERO), 1.);
        cx.simulate_mouse_up(outside, MouseButton::Left, modifiers);
        assert_eq!(draw(cx, Duration::ZERO), 0.);
        cx.update(|window, cx| {
            cx.set_reduce_motion(false);
            window.focus(&control.read(cx).0.clone(), cx);
        });
        draw(cx, Duration::ZERO);
        let keystroke = gpui_kit::Keystroke::parse("space").unwrap();
        cx.simulate_event(gpui_kit::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        draw(cx, Duration::ZERO);
        assert_eq!(draw(cx, PRESS), 1.);
        cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
        draw(cx, Duration::ZERO);
        assert_eq!(draw(cx, PRESS), 0.);
    }
}
