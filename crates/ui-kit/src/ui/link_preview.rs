use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

use app_core::links::{LinkTarget, PreviewBlock};
use gpui_kit::{
    Anchor, App, Bounds, Pixels, FontWeight, ClipboardItem, Context, Div, Entity, Global, ObjectFit,
    RenderImage, Subscription, Task, Window,
    assets::IconName,
    component::{ActiveTheme, ThemeStyled, hover_card::HoverCard},
    div, img, linear_gradient, linear_color_stop,
    prelude::*,
    px,
};
use ui_core::{browser, incognito::Incognito, services};
use url::Url;

use super::{Palette, raster, cover_size, feedback::Feedback, toolbar, rem};

pub fn external(url: &Url) -> bool {
    browser::can_open(url) && LinkTarget::from_web(url.as_str()).is_none()
}

struct Preview {
    blocks: Vec<PreviewBlock>,
    destination: Url,
    title: Option<String>,
    description: Option<String>,
    detail: Option<String>,
    image: Option<Arc<RenderImage>>,
}

enum State {
    Idle,
    Loading { _task: Task<()> },
    Finished(Instant, Option<Preview>),
}

#[derive(Default)]
struct Cache(VecDeque<(Url, Entity<State>)>);

impl Global for Cache {}

pub(super) fn clear(cx: &mut App) {
    if cx.has_global::<Cache>() {
        cx.global_mut::<Cache>().0.clear();
    }
}

fn cacheable(cx: &App) -> bool {
    !super::ImageCache::pressured(cx)
        && !cx.try_global::<Incognito>().is_some_and(|mode| mode.is_enabled())
}

fn entry(url: &Url, cx: &mut App) -> Entity<State> {
    if cacheable(cx)
        && let Some(cache) = cx.try_global::<Cache>()
        && let Some((_, state)) = cache.0.iter().find(|(key, _)| key == url)
    {
        match state.read(cx) {
            State::Loading { .. } => return state.clone(),
            State::Finished(until, _) if *until > Instant::now() => return state.clone(),
            _ => {}
        }
    }
    cx.new(|cx| {
        cx.on_release(|state, cx| {
            if let State::Finished(_, Some(preview)) = state
                && let Some(image) = preview.image.take()
            {
                cx.defer(move |cx| cx.drop_image(image, None));
            }
        })
        .detach();
        State::Idle
    })
}

struct Card {
    expanded: bool,
    below: bool,
    available: Pixels,
    state: Entity<State>,
    _watch: Subscription,
    url: Url,
    palette: Palette,
    escape: Option<Subscription>,
}

pub fn card(
    id: u64,
    url: Url,
    palette: Palette,
    bounds: Bounds<Pixels>,
    trigger: impl IntoElement + 'static,
    window: &Window,
) -> HoverCard {
    let bottom = window.viewport_size().height - bounds.bottom();
    let below = bounds.top() < rem(390.).to_pixels(window.rem_size()) && bottom > bounds.top();
    let available = if below { bottom } else { bounds.top() };
    let anchor = if below {
        Anchor::TopCenter
    } else {
        Anchor::BottomCenter
    };
    HoverCard::new(("web-link", id))
        .anchor(anchor)
        .appearance(false)
        .open_delay(Duration::from_millis(500))
        .close_delay(Duration::from_millis(200))
        .trigger(trigger)
        .content(move |_, window, cx| {
            window.use_keyed_state(("web-preview", id), cx, |window, cx: &mut Context<Card>| {
                let url = url.clone();
                let handle = window.window_handle();
                let weak = cx.weak_entity();
                let escape = cx.intercept_keystrokes(move |event, window, cx| {
                    if window.window_handle() == handle && event.keystroke.key == "escape" {
                        let _ = weak.update(cx, |card, cx| {
                            card.escape = None;
                            cx.notify();
                            cx.stop_propagation();
                        });
                    }
                });
                let state = entry(&url, cx);
                Card {
                    expanded: false,
                    below,
                    available,
                    url,
                    palette,
                    _watch: cx.observe(&state, |_, _, cx| cx.notify()),
                    state,
                    escape: Some(escape),
                }
            })
        })
}

fn actions(url: &Url, window: &mut Window, cx: &mut App) -> Div {
    let feedback = Feedback::for_control("copy-address", window, cx);
    let copied = feedback.read(cx).active();
    let icon = if copied { IconName::Check } else { IconName::Copy };
    let size = f32::from(rem(26.).to_pixels(window.rem_size()));
    let address = url.to_string();
    let url = url.clone();
    div()
        .flex()
        .items_center()
        .flex_none()
        .child(
            toolbar::icon_button("copy-link", icon, "复制链接", size).on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
                feedback.update(cx, |feedback, cx| feedback.show(cx));
            }),
        )
        .child(
            toolbar::icon_button("open-address", IconName::ExternalLink, "在浏览器打开", size)
                .on_click(move |_, _, cx| browser::open(url.as_str(), cx)),
        )
}

impl Card {
    fn load(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state.read(cx), State::Loading { .. }) {
            return;
        }
        let api = services::application(cx);
        let url = self.url.clone();
        if cacheable(cx) {
            let cache = &mut cx.default_global::<Cache>().0;
            cache.retain(|(key, _)| *key != url);
            cache.push_front((url.clone(), self.state.clone()));
            cache.truncate(24);
        }
        let request = cx.background_spawn(async move {
            let page = api.links().web_preview(&url)?;
            let image = page.cover.and_then(|bytes| {
                raster::decode(&bytes, |_| (cover_size(px(640.), px(360.), 1.), raster::Fit::Inside))
                    .map(|decoded| decoded.image)
            });
            if image.is_none()
                && page.title.is_none()
                && page.description.is_none()
                && page.blocks.is_empty()
            {
                return None;
            }
            Some(Preview {
                blocks: page.blocks,
                title: page.title,
                description: page.description,
                detail: page.detail,
                destination: page.destination,
                image,
            })
        });
        self.state.update(cx, |state, cx| {
            *state = State::Loading {
                _task: cx.spawn(async move |state, cx| {
                    let preview = request.await;
                    let _ = state.update(cx, |state, cx| {
                        let ttl = if preview.is_some() { 1800 } else { 60 };
                        *state = State::Finished(Instant::now() + Duration::from_secs(ttl), preview);
                        cx.notify();
                    });
                }),
            };
            cx.notify();
        });
    }
}

impl Preview {
    fn article(&self, height: Pixels, window: &Window, cx: &App) -> Div {
        let ink = cx.theme().popover_foreground;
        let muted = ink.opacity(0.68);
        let mut body = div().flex().flex_col().gap_2().px_3().py_3().flex_none();
        if let Some(title) = &self.title {
            body = body.child(
                div()
                    .text_size(rem(16.))
                    .line_height(rem(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_clamp(2)
                    .flex_none()
                    .child(title.clone()),
            );
        }
        if let Some(detail) = &self.detail {
            body = body.child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .flex_none()
                    .child(detail.clone()),
            );
        }
        let picture = || {
            self.image.clone().map(|image| {
                let extent = image.size(0);
                let ratio = extent.height.0 as f32 / extent.width.0.max(1) as f32;
                img(image)
                    .w_full()
                    .h(rem((310. * ratio).clamp(72., 148.))
                        .to_pixels(window.rem_size())
                        .min(height * 0.56))
                    .object_fit(ObjectFit::Contain)
                    .rounded_md()
                    .flex_none()
            })
        };
        if !self.blocks.iter().any(|block| matches!(block, PreviewBlock::Image)) {
            body = body.children(picture());
        }
        for block in &self.blocks {
            let line = div()
                .text_size(rem(13.))
                .line_height(rem(19.))
                .text_color(ink.opacity(0.9))
                .flex_none();
            body = match block {
                PreviewBlock::Heading(text) => body.child(
                    line.font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink)
                        .line_clamp(2)
                        .child(text.clone()),
                ),
                PreviewBlock::Paragraph(text) => body.child(line.child(text.clone())),
                PreviewBlock::Quote(text) => body.child(
                    line.border_l_2()
                        .border_color(cx.theme().border)
                        .pl_2()
                        .text_color(muted)
                        .child(text.clone()),
                ),
                PreviewBlock::Image => body.children(picture()),
            };
        }
        let fill = cx.theme().popover;
        let fade = px(28.).min(height * 0.25);
        div().relative().max_h(height).overflow_hidden().child(body).child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(height - fade)
                .h(fade)
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(fill.opacity(0.), 0.),
                    linear_color_stop(fill, 1.),
                )),
        )
    }

    fn compact(&self, width: Pixels, window: &Window, cx: &App) -> Div {
        let muted = cx.theme().popover_foreground.opacity(0.68);
        let card = div().flex().flex_col().py_1();
        let mut summary = div().flex().flex_col().gap_1().min_w_0();
        if let Some(title) = &self.title {
            summary = summary.child(
                div()
                    .text_sm()
                    .line_height(rem(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_clamp(2)
                    .child(title.clone()),
            );
        }
        if let Some(description) = &self.description {
            summary = summary.child(
                div()
                    .text_xs()
                    .line_height(rem(17.))
                    .text_color(muted)
                    .line_clamp(3)
                    .child(description.clone()),
            );
        }
        let narrow = width < rem(300.).to_pixels(window.rem_size());
        let mut detail = self.detail.as_ref().map(|text| {
            div()
                .text_xs()
                .line_height(rem(17.))
                .text_color(muted)
                .line_clamp(2)
                .child(text.clone())
        });
        if !narrow {
            summary = summary.children(detail.take());
        }
        let mut content = div().flex().items_center().gap_3().px_3().py_2();
        if let Some(image) = &self.image {
            let extent = image.size(0);
            let wide = extent.width.0 as f32 > extent.height.0 as f32 * 1.3;
            let picture = img(image.clone()).rounded_md().flex_none();
            if wide || (self.title.is_none() && self.description.is_none()) {
                content = content
                    .flex_col()
                    .items_start()
                    .child(picture.w_full().h(rem(140.)).object_fit(ObjectFit::Contain));
            } else {
                content = content.child(picture.size(rem(68.)).object_fit(ObjectFit::Cover));
            }
        }
        if self.title.is_some() || self.description.is_some() {
            content = content.child(summary);
        }
        card.w(width)
            .child(content)
            .when_some(detail, |card, detail| card.child(detail.px_3().pb_2()))
    }
}

impl Render for Card {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.escape.is_none() {
            return div();
        }
        let actions = actions(&self.url, window, cx);
        let size = f32::from(rem(26.).to_pixels(window.rem_size()));
        let state = self.state.read(cx);
        let page = match state {
            State::Finished(_, page) if self.expanded => page.as_ref(),
            _ => None,
        };
        let host = self.url.host_str().unwrap_or_default();
        let origin = match page.and_then(|page| page.destination.host_str()) {
            Some(name) if name != host => format!("{host} → {name}"),
            _ => host.to_owned(),
        };
        let (icon, label) = match state {
            State::Loading { .. } => (IconName::Eye, "正在加载预览"),
            State::Finished(_, None) => (IconName::RefreshCw, "暂无预览，点击重试"),
            _ if page.is_some() => (IconName::EyeOff, "收起预览"),
            _ => (IconName::Eye, "展开预览"),
        };
        let controls = div()
            .flex()
            .items_center()
            .flex_none()
            .child(
                toolbar::icon_button("load-preview", icon, label, size)
                    .loading(matches!(state, State::Loading { .. }))
                    .on_click(cx.listener(|card, _, _, cx| {
                        if matches!(card.state.read(cx), State::Finished(_, Some(_))) {
                            card.expanded = !card.expanded;
                        } else {
                            card.expanded = true;
                            card.load(cx);
                        }
                        cx.notify();
                    })),
            )
            .child(actions);
        let width = rem(if page.is_some_and(|page| !page.blocks.is_empty()) {
            344.
        } else {
            320.
        })
        .to_pixels(window.rem_size())
        .min(window.viewport_size().width - px(16.));
        let bar = div()
            .flex()
            .items_center()
            .gap_2()
            .pl_3()
            .pr_2()
            .flex_none()
            .when_else(page.is_some(), |bar| bar.py_1(), |bar| bar.py_2())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when_else(
                        page.is_some(),
                        |label| {
                            label
                                .flex_1()
                                .text_xs()
                                .text_color(cx.theme().popover_foreground.opacity(0.68))
                        },
                        |label| label.text_sm().font_weight(self.palette.title_weight()),
                    )
                    .child(origin),
            )
            .child(controls);
        let mut card = div()
            .id("web-preview")
            .debug_selector(|| "web-preview".into())
            .popover_style(cx)
            .overflow_hidden()
            .flex()
            .flex_col()
            .max_w(width);
        if let Some(page) = page {
            let height = (self.available.min(window.viewport_size().height)
                - rem(56.).to_pixels(window.rem_size()))
            .clamp(px(72.), rem(320.).to_pixels(window.rem_size()));
            let body = if page.blocks.is_empty() {
                page.compact(width, window, cx).max_h(height).overflow_hidden()
            } else {
                page.article(height, window, cx)
            };
            let divider = div().w_full().h(px(1.)).bg(cx.theme().border).flex_none();
            card = card.w(width);
            card = if self.below {
                card.child(bar).child(divider).child(body)
            } else {
                card.child(body).child(divider).child(bar)
            };
        } else {
            card = card.child(bar);
        }
        div().child(card)
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use gpui_kit::{Modifiers, TestAppContext, TestDispatcher, component::Root, point};

    struct Link(Url);

    impl Render for Link {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let trigger = div().debug_selector(|| "link".into()).w(px(150.)).h(px(24.));
            card(1, self.0.clone(), Palette::LIGHT, Bounds::default(), trigger, window)
        }
    }

    #[test]
    fn reclaiming_previews_keeps_the_open_card_alive_but_forgets_the_cached_page() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let url = Url::parse("https://example.org/article").unwrap();
        let (_, cx) = app.add_window_view(|window, cx| {
            crate::ui::begin_image_cache_frame(window, 1, crate::ui::ImageClaimScope::Visit, cx);
            Link(url.clone())
        });
        let open = cx.update(|_, cx| {
            let state = entry(&url, cx);
            state.update(cx, |state, _| {
                *state = State::Finished(Instant::now() + Duration::from_secs(60), None)
            });
            cx.default_global::<Cache>().0.push_back((url.clone(), state.clone()));
            assert_eq!(entry(&url, cx), state);
            cx.set_global(services::ReclaimCaches);
            state
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(matches!(open.read(cx), State::Finished(..)));
            assert!(matches!(entry(&url, cx).read(cx), State::Idle));
        });
    }

    #[test]
    fn cached_thumbnail_only_expands_on_click_and_can_collapse() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let executor = app.executor();
        let link = app.update(|cx| {
            let url = Url::parse("https://example.org/article").unwrap();
            let preview = Preview {
                destination: url.clone(),
                title: Some("标题".into()),
                description: None,
                detail: None,
                image: None,
                blocks: vec![PreviewBlock::Paragraph("正文示例".repeat(80))],
            };
            let state =
                cx.new(|_| State::Finished(Instant::now() + Duration::from_secs(60), Some(preview)));
            cx.default_global::<Cache>().0.push_back((url.clone(), state));
            cx.new(|_| Link(url))
        });
        let (_, cx) = app.add_window_view(|window, cx| Root::new(link, window, cx));
        cx.run_until_parked();
        let trigger = cx.debug_bounds("link").unwrap();
        cx.simulate_mouse_move(trigger.center(), None, Modifiers::default());
        cx.run_until_parked();
        executor.advance_clock(Duration::from_millis(550));
        cx.run_until_parked();
        let small = cx.debug_bounds("web-preview").unwrap();
        let scale = cx.update(|window, _| window.rem_size());
        assert!(small.size.height < rem(50.).to_pixels(scale));
        for expanded in [true, false] {
            let bounds = cx.debug_bounds("web-preview").unwrap();
            let eye = point(
                bounds.right() - rem(72.).to_pixels(scale),
                bounds.top() + rem(17.).to_pixels(scale),
            );
            cx.simulate_mouse_move(eye, None, Modifiers::default());
            cx.simulate_click(eye, Modifiers::default());
            cx.run_until_parked();
            let current = cx.debug_bounds("web-preview").unwrap();
            assert_eq!(current.size.height > small.size.height, expanded);
            assert!(current.size.height <= rem(360.).to_pixels(scale));
        }
    }
}
