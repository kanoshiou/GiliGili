use std::{collections::BTreeMap, ops::Range};

use app_core::{
    comments::{Emote, EmoteSize},
    links::SpaceLink,
};
use gpui_kit::{
    AnyElement, App, HighlightStyle, Pixels, Rems, SharedString, Window, assets::IconName,
    combine_highlights, div, prelude::*, rgb,
};

use ui_core::actions::{OpenContentLink, OpenSpace};
use ui_kit::ui::{
    self, INLINE_OBJECT, Palette,
    inline_text::{self, ImageSource, InlineImage, InlineText},
    rem,
};

use super::{
    SeekTimestamp,
    format::{emote_parts, Fragment, InlineAction, InlineIcon},
    render::highlights,
};

const PADDING: Rems = rem(1.);
const LINE_HEIGHT: Rems = rem(22.);
const LINK_ICON_SIZE: Rems = rem(14.);
const WEB_ICON_SIZE: Rems = rem(12.);
const SEARCH_ICON_SIZE: Rems = rem(10.);
const SEARCH_ICON_RISE: Rems = rem(4.);

struct Target {
    range: Range<usize>,
    action: InlineAction,
}

impl InlineAction {
    pub(super) fn activate(&self, seek: Option<&SeekTimestamp>, window: &mut Window, cx: &mut App) {
        match self {
            Self::Open(url) => window.dispatch_action(Box::new(OpenContentLink(url.clone())), cx),
            Self::Mention(uid) => window.dispatch_action(Box::new(OpenSpace(SpaceLink::home(*uid))), cx),
            Self::Seek(seconds) => {
                if let Some(seek) = seek {
                    seek(*seconds, window, cx);
                }
            }
        }
    }
}

pub struct Message {
    text: SharedString,
    images: Vec<InlineImage>,
    targets: Vec<Target>,
    has_large_emote: bool,
    rem_size: Pixels,
}

impl Message {
    pub fn new(message: &str, emotes: &BTreeMap<String, Emote>, rem_size: Pixels) -> Self {
        Self::from_fragments(emote_parts(message, emotes), rem_size)
    }

    pub(super) fn from_fragments(fragments: Vec<Fragment<'_>>, rem_size: Pixels) -> Self {
        let (mut text, mut images, mut targets) = (String::new(), Vec::new(), Vec::new());
        let padding = PADDING.to_pixels(rem_size);
        let mut has_large_emote = false;
        for fragment in fragments {
            let start = text.len();
            match fragment {
                Fragment::Text(value) => text.push_str(value),
                Fragment::Emote(emote) => {
                    let size = match emote.size {
                        EmoteSize::Small => rem(20.),
                        EmoteSize::Large => {
                            has_large_emote = true;
                            rem(28.)
                        }
                    };
                    let emote = emote.clone();
                    images.push(
                        InlineImage::new(
                            start,
                            ImageSource::Emote(ui::emote::inline_source(&emote.url)),
                            size.to_pixels(rem_size),
                            padding,
                        )
                        .copy_as(emote.token.clone())
                        .tooltip(move |palette, _, cx| emote_preview(&emote, palette, cx)),
                    );
                    text.push(INLINE_OBJECT);
                }
                Fragment::Link { label, icon, action } => {
                    text.push_str(&label);
                    if let Some(icon) = icon {
                        let leading = |source| (start, source, LINK_ICON_SIZE, rem(0.));
                        let (offset, source, size, rise) = match icon {
                            InlineIcon::Remote(url) => leading(ImageSource::Url(url.to_owned().into())),
                            InlineIcon::Video => leading(ImageSource::Icon(IconName::CirclePlay)),
                            InlineIcon::Comment => leading(ImageSource::Icon(IconName::MessageSquare)),
                            InlineIcon::Link => {
                                (start, ImageSource::Icon(IconName::Link2), WEB_ICON_SIZE, rem(0.))
                            }
                            InlineIcon::Search => (
                                text.len(),
                                ImageSource::Icon(IconName::Search),
                                SEARCH_ICON_SIZE,
                                SEARCH_ICON_RISE,
                            ),
                        };
                        images.push(
                            InlineImage::new(offset, source, size.to_pixels(rem_size), padding)
                                .raised(rise.to_pixels(rem_size)),
                        );
                        text.insert(offset, INLINE_OBJECT);
                    }
                    targets.push(Target { range: start..text.len(), action });
                }
            }
        }
        Self {
            text: text.into(),
            images,
            targets,
            has_large_emote,
            rem_size,
        }
    }

    pub(super) fn text(&self) -> &SharedString {
        &self.text
    }

    pub(super) fn actions(&self) -> impl Iterator<Item = (&str, &InlineAction)> {
        self.targets
            .iter()
            .map(|target| (self.text[target.range.clone()].trim_matches(INLINE_OBJECT), &target.action))
    }

    pub(super) fn line_height(&self) -> Pixels {
        if self.has_large_emote {
            rem(30.)
        } else {
            LINE_HEIGHT
        }
        .to_pixels(self.rem_size)
        .round()
    }

    pub(super) fn has_images(&self) -> bool {
        !self.images.is_empty()
    }

    pub(super) fn exceeds_lines(&self, width: Pixels, limit: usize, window: &Window) -> bool {
        inline_text::exceeds_lines(&self.text, self.rem_size, &self.images, width, limit, window)
    }

    pub fn into_text(self, tokens: Vec<String>, hints: bool, palette: Palette) -> AnyElement {
        self.into_interactive_text(tokens, hints, palette, None)
    }

    pub(super) fn into_interactive_text(
        self,
        tokens: Vec<String>,
        hints: bool,
        palette: Palette,
        seek: Option<SeekTimestamp>,
    ) -> AnyElement {
        let styles = highlights(&self.text, tokens, palette.accent);
        let accent = HighlightStyle {
            color: Some(rgb(palette.accent).into()),
            ..Default::default()
        };
        let styles =
            combine_highlights(styles, self.targets.iter().map(|target| (target.range.clone(), accent)))
                .collect();
        let (ranges, actions): (Vec<_>, Vec<_>) = self
            .targets
            .into_iter()
            .map(|target| (target.range, target.action))
            .unzip();
        InlineText::new("comment-message", self.text, palette)
            .highlights(styles)
            .images(self.images, hints)
            .link_previews(actions.iter().map(|action| match action {
                InlineAction::Open(url) => Some(url),
                _ => None,
            }))
            .on_activate(ranges, move |index, window, cx| {
                actions[index].activate(seek.as_ref(), window, cx)
            })
            .build()
    }
}

pub(super) fn emote_preview(emote: &Emote, palette: Palette, cx: &mut App) -> gpui_kit::AnyView {
    cx.new(|_| Preview { emote: emote.clone(), palette }).into()
}

struct Preview {
    emote: Emote,
    palette: Palette,
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(self.palette.border))
            .bg(rgb(self.palette.surface))
            .text_color(rgb(self.palette.ink))
            .shadow_md()
            .child(
                div().size(rem(72.)).child(ui::emote::inline_image(
                    "preview",
                    ui::emote::inline_source(&self.emote.url),
                )),
            )
            .child(div().text_sm().child(self.emote.label.clone()))
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use app_core::{
        comments::{CommentLink, CommentLinkKind},
        links::PageLink,
    };
    use gpui_kit::{Context, Modifiers, TestAppContext, TestDispatcher, component::Root, point, px};
    use url::Url;

    #[derive(Default)]
    struct TestComment {
        text: &'static str,
        reference: &'static str,
        width: Option<Pixels>,
        mentions: BTreeMap<String, std::num::NonZeroU64>,
        spaces: Vec<SpaceLink>,
        links: BTreeMap<String, CommentLink>,
        opened: Vec<Url>,
    }

    impl Render for TestComment {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let emotes = BTreeMap::new();
            let body =
                crate::format::comment_body(self.text, &emotes, &self.mentions, &self.links, false);
            let message = Message::from_fragments(body.fragments, window.rem_size());
            div()
                .flex()
                .flex_col()
                .items_start()
                .on_action(cx.listener(|view, event: &OpenContentLink, _, _| {
                    view.opened.push(event.0.clone());
                }))
                .on_action(cx.listener(|view, event: &OpenSpace, _, _| {
                    view.spaces.push(event.0);
                }))
                .child(div().debug_selector(|| "word".into()).child(self.reference))
                .child(
                    div()
                        .debug_selector(|| "message".into())
                        .when_some(self.width, |div, width| div.w(width))
                        .line_height(message.line_height())
                        .child(message.into_text(Vec::new(), false, Palette::LIGHT)),
                )
        }
    }

    #[test]
    fn external_link_icon_and_wrapped_url_open_the_full_address() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let text = "https://game.bilibili.com/bdon/xmascamp1209/?source=comment#details";
        let url = Url::parse(text).unwrap();
        let view = app
            .update(|cx| cx.new(|_| TestComment { text, width: Some(px(170.)), ..Default::default() }));
        let (_, cx) = app.add_window_view(|window, cx| Root::new(view.clone(), window, cx));
        cx.run_until_parked();
        let bounds = cx.debug_bounds("message").unwrap();
        let rem_size = cx.update(|window, _| window.rem_size());
        let icon = (WEB_ICON_SIZE + PADDING * 2.).to_pixels(rem_size);
        let line = LINE_HEIGHT.to_pixels(rem_size).round();
        assert!(bounds.size.height > line);
        for (x, y, count) in [
            (icon / 2., line / 2., 1),
            (icon + px(5.), line / 2., 2),
            (px(4.), line * 1.5, 3),
        ] {
            cx.simulate_click(bounds.origin + point(x, y), Modifiers::default());
            cx.run_until_parked();
            cx.update(|_, cx| assert_eq!(view.read(cx).opened, vec![url.clone(); count]));
        }
    }

    #[test]
    fn wrapped_web_link_shows_a_hoverable_preview_without_opening() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let executor = app.executor();
        let view = app.update(|cx| {
            cx.new(|_| TestComment {
                text: "https://example.org/music/score/abcdefghijklmnop",
                width: Some(px(170.)),
                ..Default::default()
            })
        });
        let (_, cx) = app.add_window_view(|window, cx| Root::new(view.clone(), window, cx));
        cx.run_until_parked();
        let bounds = cx.debug_bounds("message").unwrap();
        let line = LINE_HEIGHT.to_pixels(cx.update(|window, _| window.rem_size())).round();
        cx.simulate_mouse_move(bounds.origin + point(px(5.), line * 1.5), None, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("web-preview").is_none());
        executor.advance_clock(std::time::Duration::from_millis(550));
        cx.run_until_parked();
        let card = cx.debug_bounds("web-preview").unwrap();
        assert!(card.size.width < rem(300.).to_pixels(cx.update(|window, _| window.rem_size())));
        assert!(card.top() >= bounds.top() + line * 2.);
        cx.simulate_mouse_move(card.center(), None, Modifiers::default());
        cx.run_until_parked();
        executor.advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert!(cx.debug_bounds("web-preview").is_some());
        cx.simulate_click(point(card.right() - px(46.), card.center().y), Modifiers::default());
        cx.run_until_parked();
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some("https://example.org/music/score/abcdefghijklmnop"));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("web-preview").is_none());
        cx.update(|_, cx| assert!(view.read(cx).opened.is_empty()));
    }

    #[test]
    fn repeated_mentions_open_the_same_space_without_linking_extra_at_signs() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let uid = std::num::NonZeroU64::new(570041658).unwrap();
        let view = app.update(|cx| {
            cx.new(|_| TestComment {
                text: "@sl星宫六喰 @sl星宫六喰 @@@@@@@@sl星宫六喰",
                reference: "@sl星宫六喰",
                mentions: BTreeMap::from([("sl星宫六喰".into(), uid)]),
                ..Default::default()
            })
        });
        let (_, cx) = app.add_window_view(|window, cx| Root::new(view.clone(), window, cx));
        cx.run_until_parked();
        let word = cx.debug_bounds("word").unwrap();
        let bounds = cx.debug_bounds("message").unwrap();
        let width = word.size.width;
        let right = bounds.right();
        for (x, count) in [
            (word.center().x, 1),
            (bounds.left() + width * 1.5, 2),
            (right - width - px(6.), 2),
            (right - width / 2., 3),
        ] {
            cx.simulate_click(point(x, bounds.center().y), Modifiers::default());
            cx.run_until_parked();
            cx.update(|_, cx| assert_eq!(view.read(cx).spaces, vec![SpaceLink::home(uid); count]));
        }
    }

    #[test]
    fn word_and_trailing_icon_open_the_same_search_without_capturing_following_text() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let url = Url::parse("https://search.bilibili.com/all?keyword=Rust+GPUI").unwrap();
        assert_eq!(PageLink::from_url(&url), Some(PageLink::Search("Rust GPUI".into())));
        let link = CommentLink {
            url: url.clone(),
            title: None,
            icon: None,
            kind: CommentLinkKind::WordSearch { match_once: true },
        };
        let view = app.update(|cx| {
            cx.new(|_| TestComment {
                text: "徽剑案后文",
                reference: "徽剑案",
                links: BTreeMap::from([("徽剑案".into(), link)]),
                ..Default::default()
            })
        });
        let (_, cx) = app.add_window_view(|window, cx| Root::new(view.clone(), window, cx));
        cx.run_until_parked();
        let word = cx.debug_bounds("word").unwrap();
        let y = cx.debug_bounds("message").unwrap().center().y;
        let rem_size = cx.update(|window, _| window.rem_size());
        let icon = (SEARCH_ICON_SIZE + PADDING * 2.).to_pixels(rem_size);
        let icon_y = y - SEARCH_ICON_RISE.to_pixels(rem_size);
        for (position, count) in [
            (point(word.center().x, y), 1),
            (point(word.right() + icon / 2., icon_y), 2),
            (point(word.right() + icon + px(4.), y), 2),
        ] {
            cx.simulate_click(position, Modifiers::default());
            cx.run_until_parked();
            cx.update(|_, cx| assert_eq!(view.read(cx).opened, vec![url.clone(); count]));
        }
    }
}
