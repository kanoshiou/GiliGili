use std::{collections::BTreeMap, ops::Range};

use app_core::comments::{Emote, EmoteSize};
use gpui_kit::{
    AnyElement, App, HighlightStyle, Pixels, Rems, SharedString, Window, assets::IconName,
    combine_highlights, div, prelude::*, rgb,
};

use ui_core::actions::OpenContentLink;
use ui_kit::ui::{
    self, INLINE_OBJECT, Palette,
    inline_text::{self, ImageSource, InlineImage, InlineText},
    rem,
};

use super::{
    SeekTimestamp,
    format::{InlineAction, InlineIcon, InlineSpan},
    render::highlights,
};

const PADDING: Rems = rem(1.);
const LINK_ICON_SIZE: Rems = rem(14.);

enum Fragment<'a> {
    Emote(&'a Emote),
    Link(InlineSpan<'a>),
}

struct Target {
    range: Range<usize>,
    action: InlineAction,
}

impl InlineAction {
    pub(super) fn activate(&self, seek: Option<&SeekTimestamp>, window: &mut Window, cx: &mut App) {
        match self {
            Self::Open(url) => window.dispatch_action(Box::new(OpenContentLink(url.clone())), cx),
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
        Self::with_spans(message, emotes, rem_size, Vec::new())
    }

    pub(super) fn with_spans(
        message: &str,
        emotes: &BTreeMap<String, Emote>,
        rem_size: Pixels,
        spans: Vec<InlineSpan<'_>>,
    ) -> Self {
        let mut matches: Vec<_> = emotes
            .values()
            .filter(|emote| !emote.token.is_empty())
            .flat_map(|emote| {
                message
                    .match_indices(&emote.token)
                    .map(move |(offset, token)| (offset..offset + token.len(), Fragment::Emote(emote)))
            })
            .chain(spans.into_iter().map(|span| (span.range.clone(), Fragment::Link(span))))
            .collect();
        matches.sort_unstable_by_key(|(range, _)| (range.start, std::cmp::Reverse(range.end)));
        let (mut text, mut images, mut targets) = (String::new(), Vec::new(), Vec::new());
        let padding = PADDING.to_pixels(rem_size);
        let mut consumed = 0;
        let mut has_large_emote = false;
        for (range, fragment) in matches {
            if range.start < consumed {
                continue;
            }
            text.push_str(&message[consumed..range.start]);
            consumed = range.end;
            let start = text.len();
            match fragment {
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
                            ImageSource::Url(emote.url.clone().into()),
                            size.to_pixels(rem_size),
                            padding,
                        )
                        .copy_as(emote.token.clone())
                        .tooltip(move |palette, _, cx| {
                            cx.new(|_| Preview { emote: emote.clone(), palette }).into()
                        }),
                    );
                    text.push(INLINE_OBJECT);
                }
                Fragment::Link(span) => {
                    if let Some(icon) = span.icon {
                        let source = match icon {
                            InlineIcon::Remote(url) => ImageSource::Url(url.to_owned().into()),
                            InlineIcon::Video => ImageSource::Icon(IconName::CirclePlay),
                            InlineIcon::Comment => ImageSource::Icon(IconName::MessageSquare),
                        };
                        images.push(InlineImage::new(
                            start,
                            source,
                            LINK_ICON_SIZE.to_pixels(rem_size),
                            padding,
                        ));
                        text.push(INLINE_OBJECT);
                    }
                    text.push_str(span.title.as_deref().unwrap_or(&message[range]));
                    targets.push(Target { range: start..text.len(), action: span.action });
                }
            }
        }
        text.push_str(&message[consumed..]);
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
        self.targets.iter().map(|target| {
            (
                self.text[target.range.clone()].trim_start_matches(INLINE_OBJECT),
                &target.action,
            )
        })
    }

    pub(super) fn line_height(&self) -> Pixels {
        if self.has_large_emote { rem(30.) } else { rem(22.) }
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
            .on_activate(ranges, move |index, window, cx| {
                actions[index].activate(seek.as_ref(), window, cx)
            })
            .build()
    }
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
                div()
                    .size(rem(72.))
                    .child(ui::fitted_image(&self.emote.url, gpui_kit::ObjectFit::Contain)),
            )
            .child(div().text_sm().child(self.emote.label.clone()))
    }
}
