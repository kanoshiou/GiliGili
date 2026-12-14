use std::{ops::Range, sync::LazyLock};

use app_core::{links::LinkTarget, messages::MessageTarget};
use gpui_kit::{Context, Div, HighlightStyle, Pixels, div, prelude::*, rgb};
use ui_core::content_links;
use ui_kit::ui::{
    self, INLINE_OBJECT,
    inline_text::{ImageSource, InlineImage, InlineText},
};

use super::{Chat, Load, MessagesView};

impl Chat {
    fn emote_url(&self, token: &str) -> Option<&str> {
        self.history_emotes.get(token).map(String::as_str).or_else(|| {
            let Some(Load::Ready(emotes)) = &self.emotes else {
                return None;
            };
            emotes
                .iter()
                .find(|emote| emote.token == token)
                .map(|emote| emote.url.as_str())
        })
    }
}

fn inline_emotes<'a>(
    source: &str,
    rem_size: Pixels,
    lookup: impl Fn(&str) -> Option<&'a str>,
) -> (String, Vec<InlineImage>) {
    #[expect(
        clippy::expect_used,
        reason = "the emote pattern is a fixed regular expression"
    )]
    static TOKENS: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\[[^\[\]\r\n]+\]").expect("emote token"));
    let mut text = String::with_capacity(source.len());
    let mut images = Vec::new();
    let mut end = 0;
    for token in TOKENS.find_iter(source) {
        let Some(url) = lookup(token.as_str()) else {
            continue;
        };
        text.push_str(&source[end..token.start()]);
        images.push(
            InlineImage::new(
                text.len(),
                ImageSource::Emote(ui::emote::inline_source(url)),
                ui::rem(20.).to_pixels(rem_size),
                ui::rem(1.).to_pixels(rem_size),
            )
            .copy_as(token.as_str().to_owned()),
        );
        text.push(INLINE_OBJECT);
        end = token.end();
    }
    text.push_str(&source[end..]);
    (text, images)
}

fn links(text: &str) -> Vec<(Range<usize>, MessageTarget)> {
    let mut links: Vec<_> = content_links::in_prose_with_video_ids(text)
        .filter_map(|(range, url)| Some((range, MessageTarget::parse(url.as_str())?)))
        .collect();
    if links.is_empty() {
        let value = text.trim();
        if !value.contains(char::is_whitespace)
            && let Some(target) = MessageTarget::parse(value)
                .or_else(|| LinkTarget::parse(value).map(MessageTarget::Content))
        {
            let start = text.len() - text.trim_start().len();
            links.push((start..start + value.len(), target));
        }
    }
    links
}

impl MessagesView {
    pub(super) fn message_text(&self, chat: Option<&Chat>, source: &str, cx: &Context<Self>) -> Div {
        let rem_size = ui::BASE_REM_SIZE * self.layout.scale;
        let (text, images) = inline_emotes(source, rem_size, |token| chat?.emote_url(token));
        let targets = links(&text);
        div()
            .min_w_0()
            .text_sm()
            .line_height(ui::rem(22.))
            .child(self.linked_text("chat-text", text, images, targets, cx))
    }

    pub(crate) fn linked_text(
        &self,
        id: &'static str,
        text: String,
        images: Vec<InlineImage>,
        links: Vec<(Range<usize>, MessageTarget)>,
        cx: &Context<Self>,
    ) -> gpui_kit::AnyElement {
        let (ranges, targets): (Vec<_>, Vec<_>) = links.into_iter().unzip();
        let accent = HighlightStyle {
            color: Some(rgb(self.palette.accent).into()),
            ..Default::default()
        };
        let highlights = ranges.iter().cloned().map(|range| (range, accent)).collect();
        let view = cx.weak_entity();
        InlineText::new(id, text.into(), self.palette)
            .images(images, false)
            .highlights(highlights)
            .link_previews(targets.iter().map(|target| match target {
                MessageTarget::Web(url) => Some(url),
                _ => None,
            }))
            .on_activate(ranges, move |index, window, cx| {
                let _ = view.update(cx, |view, cx| view.open_target(&targets[index], window, cx));
            })
            .build()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_emotes_keep_paragraphs_and_link_offsets_in_reading_order() {
        let source = "欢迎[给心]，谢谢关注。\n\n订阅：https://example.org/rss.xml\n视频：https://www.bilibili.com/video/BV1gciBYWE8H[给心]。\n[未知]";
        let (text, images) = inline_emotes(source, ui::BASE_REM_SIZE, |token| {
            (token == "[给心]").then_some("https://i0.hdslb.com/emote.png")
        });
        assert_eq!(images.len(), 2);
        assert_eq!(text, source.replace("[给心]", &INLINE_OBJECT.to_string()));
        let links = links(&text);
        assert_eq!(links.len(), 2);
        assert_eq!(&text[links[0].0.clone()], "https://example.org/rss.xml");
        assert!(matches!(&links[0].1, MessageTarget::Web(url) if url.path() == "/rss.xml"));
        assert_eq!(&text[links[1].0.clone()], "https://www.bilibili.com/video/BV1gciBYWE8H");
        assert!(matches!(links[1].1, MessageTarget::Content(LinkTarget::Video(_))));
    }

    #[test]
    fn standalone_message_links_keep_their_destinations() {
        let text = "  bilibili://im/group/assistant\n";
        let links_found = links(text);
        assert!(
            matches!(&links_found[..], [(range, MessageTarget::FanGroupAssistant)] if &text[range.clone()] == text.trim())
        );
        assert!(matches!(
            &links("cv123")[..],
            [(_, MessageTarget::Content(LinkTarget::Page(_)))]
        ));
        assert!(links("javascript:invalid https://user@example.org/").is_empty());
    }
}
