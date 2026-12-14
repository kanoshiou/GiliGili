use super::*;
use crate::ui::sprite_preview::SpritePreview;

#[derive(Default)]
pub(super) enum Scrub {
    #[default]
    Idle,
    Loading {
        _task: Task<()>,
    },
    Ready(SpritePreview),
    Unavailable,
}

impl Scrub {
    pub(super) fn fraction(
        bounds: gpui_kit::Bounds<Pixels>,
        event: &gpui_kit::MouseMoveEvent,
    ) -> Option<f32> {
        if bounds.size.width <= gpui_kit::px(0.)
            || !matches!(event.pressed_button, None | Some(MouseButton::Left))
        {
            return None;
        }
        Some(((event.position.x - bounds.left()) / bounds.size.width).clamp(0., 1.))
    }

    fn preview(&mut self) -> Option<&mut SpritePreview> {
        match self {
            Self::Ready(preview) => Some(preview),
            _ => None,
        }
    }

    pub(super) fn release(self, cx: &mut App) {
        if let Self::Ready(preview) = self {
            preview.release(cx);
        }
    }
}

pub(super) struct ScrubFrame {
    pub(super) picture: Option<gpui_kit::Div>,
    pub(super) position: Duration,
    pub(super) fraction: f32,
}

impl Panel {
    pub(super) fn seek(&mut self, cx: &mut Context<Gallery>) {
        let Some(fraction) = self.fraction else { return };
        let Some(duration) = self.duration().filter(|duration| !duration.is_zero()) else {
            return;
        };
        match &mut self.scrub {
            Scrub::Idle => {
                let Some(detail) = self.detail() else { return };
                let Some(link) = self.cover.video() else { return };
                let Ok(part) = detail.part(link.part) else {
                    return;
                };
                let (bvid, cid) = (detail.bvid.clone(), part.cid);
                let api = ui_core::services::application(cx);
                let identity = ui_core::feed::BrowseIdentity::playback(cx);
                self.scrub = Scrub::Loading {
                    _task: cx.spawn(async move |view, cx| {
                        let board = cx
                            .background_executor()
                            .spawn(async move {
                                api.timeline().video_storyboard(
                                    &bvid,
                                    cid,
                                    identity.cookie(&api).ok()?.as_ref(),
                                )
                            })
                            .await;
                        let _ = view.update(cx, |view, cx| {
                            view.panel.scrub = board.map_or(Scrub::Unavailable, |board| {
                                Scrub::Ready(SpritePreview::new(board))
                            });
                            view.panel.seek(cx);
                            cx.notify();
                        });
                    }),
                };
            }
            Scrub::Ready(preview) => {
                preview.seek(duration.as_secs_f64() * f64::from(fraction), cx, |gallery| {
                    gallery.panel.scrub.preview()
                })
            }
            Scrub::Loading { .. } | Scrub::Unavailable => {}
        }
    }

    pub(super) fn frame(&self, height: Pixels) -> Option<ScrubFrame> {
        let fraction = self.fraction?;
        let position = self.duration()?.mul_f64(f64::from(fraction));
        let picture = match &self.scrub {
            Scrub::Ready(preview) => preview.picture(position.as_secs_f64(), Some(height)),
            Scrub::Loading { .. } => None,
            Scrub::Idle | Scrub::Unavailable => return None,
        };
        Some(ScrubFrame { picture, position, fraction })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Bounds, MouseMoveEvent, point, px, size};

    #[test]
    fn sweep_maps_the_full_cover_width_at_any_height() {
        let bounds = Bounds::new(point(px(30.), px(60.)), size(px(640.), px(360.)));
        for y in [61., 240., 419.] {
            for pressed_button in [None, Some(MouseButton::Left)] {
                for (x, fraction) in [(30., 0.), (190., 0.25), (350., 0.5), (670., 1.)] {
                    let event = MouseMoveEvent {
                        position: point(px(x), px(y)),
                        pressed_button,
                        ..Default::default()
                    };
                    assert_eq!(Scrub::fraction(bounds, &event), Some(fraction));
                }
            }
        }
    }
}
