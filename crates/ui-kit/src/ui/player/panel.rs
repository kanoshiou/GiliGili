use gpui_kit::{Context, Div, Entity, StyleRefinement, Subscription, WeakEntity, Window, div, prelude::*};

pub struct CachedPanel<V: 'static>(Entity<Panel<V>>);

struct Panel<V: 'static> {
    owner: WeakEntity<V>,
    render: fn(&mut V, &mut Window, &mut Context<V>) -> Div,
    _changes: Subscription,
}

impl<V: 'static> CachedPanel<V> {
    pub fn new(cx: &mut Context<V>, render: fn(&mut V, &mut Window, &mut Context<V>) -> Div) -> Self {
        let owner = cx.entity();
        Self(cx.new(|cx| Panel {
            owner: owner.downgrade(),
            render,
            _changes: cx.observe(&owner, |_, _, cx| cx.notify()),
        }))
    }

    pub fn element(&self) -> impl IntoElement + use<V> {
        self.0
            .clone()
            .cached(StyleRefinement::default().size_full().min_h_0().min_w_0())
    }
}

impl<V: 'static> Render for Panel<V> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.owner
            .update(cx, |owner, cx| (self.render)(owner, window, cx))
            .unwrap_or_else(|_| div())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, TestDispatcher};

    struct Layer(usize);

    impl Render for Layer {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0 += 1;
            div()
        }
    }

    struct Player {
        layer: Entity<Layer>,
        panel: CachedPanel<Self>,
        draws: usize,
    }

    impl Render for Player {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.layer.clone()).child(self.panel.element())
        }
    }

    #[test]
    fn sibling_frames_reuse_the_panel_until_its_owner_changes() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        let (player, cx) = app.add_window_view(|_, cx| Player {
            layer: cx.new(|_| Layer(0)),
            panel: CachedPanel::new(cx, |view, _, _| {
                view.draws += 1;
                div().size_full()
            }),
            draws: 0,
        });
        cx.run_until_parked();
        let (layer, first, draws) = cx.update(|_, cx| {
            let player = player.read(cx);
            (player.layer.clone(), player.layer.read(cx).0, player.draws)
        });
        assert!(draws > 0);
        cx.update(|_, cx| layer.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(layer.read(cx).0 > first);
            assert_eq!(player.read(cx).draws, draws);
            player.update(cx, |_, cx| cx.notify());
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert!(player.read(cx).draws > draws));
    }
}
