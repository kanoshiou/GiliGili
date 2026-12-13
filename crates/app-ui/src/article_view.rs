use std::sync::Arc;

use app_core::{
    Application, RequestError,
    accounts::Purpose,
    article::{Article, ArticleBlock, ArticleImage, ArticleSource, ArticleSpan, TextKind},
    comments::{Content, Picture},
    dynamics::{DynamicAction, DynamicId},
    links::{CommentAnchor, SpaceLink},
    video::VideoAccount,
};
use gpui_kit::{
    AnyElement, AppContext, Context, Div, Entity, EventEmitter, FontWeight, ObjectFit, ListState,
    ListAlignment, Subscription, Task, Window,
    base::text::TextView,
    component::{
        Disableable, Selectable, WindowExt,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
    px, rgb,
};
use url::Url;

use ui_core::snapshot::Read;
use ui_core::accounts::AccountChanges;
use crate::{
    OpenContentLink, OpenSpace, ShareMessage,
    comments::{CommentCountChanged, CommentsView},
    dynamics_view::{
        DynamicsView, Reader, Writer,
        compose::{ComposeMode, ComposerEvent, ComposerView, RepostTarget},
    },
    gallery::{OpenLightbox, PicturePresentation},
    ui::{self, Palette},
};

pub(crate) enum ArticleEvent {
    Comments(app_core::comments::Source, Content, Url),
    Dynamic(DynamicId),
    SignIn,
}

#[derive(Clone, Copy)]
enum Update {
    Like(bool, DynamicId),
    Favorite(bool, ArticleSource),
}

struct Reading {
    article: Article,
    photos: Arc<[Picture]>,
    image_blocks: Vec<usize>,
    rows: ListState,
}

pub(crate) struct ArticleView {
    api: Application,
    source: ArticleSource,
    opening: Option<CommentAnchor>,
    active: bool,
    account_revision: u64,
    reader: Result<Reader, RequestError>,
    page: Read<Reading>,
    _comment_events: Option<Subscription>,
    work: Option<Task<()>>,
    editor: Option<(Entity<ComposerView>, Subscription)>,
    notice: Option<String>,
    palette: Palette,
    width: f32,
}

impl EventEmitter<ArticleEvent> for ArticleView {}

impl ArticleView {
    pub(crate) fn new(
        source: ArticleSource,
        opening: Option<CommentAnchor>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            api: crate::application(cx),
            source,
            opening,
            active: false,
            account_revision: AccountChanges::revision(cx, Purpose::Main),
            reader: Reader::selected(&crate::application(cx)),
            page: Read::Idle,
            _comment_events: None,
            work: None,
            editor: None,
            notice: None,
            palette: Palette::LIGHT,
            width: 680.,
        };
        view.load(cx);
        view
    }

    pub(crate) fn location(&self) -> (ArticleSource, Option<CommentAnchor>) {
        (self.source, self.opening)
    }

    pub(crate) fn activate(&mut self, cx: &mut Context<Self>) {
        self.active = true;
        self.account_changed(cx);
        self.open_anchor(cx);
    }

    pub(crate) fn deactivate(&mut self) {
        self.active = false;
    }

    pub(crate) fn track_comments(&mut self, comments: &Entity<CommentsView>, cx: &mut Context<Self>) {
        self._comment_events =
            Some(cx.subscribe(comments, |view, _, event: &CommentCountChanged, cx| {
                if let Read::Ready(reading) = &mut view.page
                    && reading.article.subject == Some(event.subject)
                    && let Some(count) = &mut reading.article.comments
                {
                    *count = event.change.apply(*count);
                    cx.notify();
                }
            }));
    }

    pub(crate) fn account_changed(&mut self, cx: &mut Context<Self>) {
        let revision = AccountChanges::revision(cx, Purpose::Main);
        if self.account_revision != revision {
            self.account_revision = revision;
            self.reader = Reader::selected(&crate::application(cx));
            self.work.take();
            self.notice = None;
            let current = self
                .reader
                .as_ref()
                .ok()
                .and_then(|reader| reader.writer.as_ref())
                .map(|writer| writer.session.account().mid);
            if self.editor.as_ref().is_some_and(|(editor, _)| {
                let editor = editor.read(cx);
                Some(editor.owner()) != current && !editor.is_submitting()
            }) {
                self.editor.take();
            }
            self.load(cx);
        }
    }

    pub(crate) fn set_layout(&mut self, width: f32, palette: Palette, cx: &mut Context<Self>) {
        if self.width != width || self.palette != palette {
            self.width = width;
            self.palette = palette;
            if let Some((editor, _)) = &self.editor {
                editor.update(cx, |editor, cx| editor.set_palette(palette, cx));
            }
            cx.notify();
        }
    }

    pub(crate) fn is_editing(&self) -> bool {
        self.editor.is_some()
    }

    pub(crate) fn dismiss_editor(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((editor, _)) = &self.editor else {
            return false;
        };
        if !editor.read(cx).is_submitting() {
            self.editor.take();
            cx.notify();
        }
        true
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let source = self.source;
        let cookie = self.reader.as_ref().ok().and_then(Reader::cookie).cloned();
        let task = cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { api.articles().article(source, cookie.as_ref()) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.page = result
                    .map(|article| {
                        let (image_blocks, photos): (Vec<_>, Vec<_>) = article
                            .blocks
                            .iter()
                            .enumerate()
                            .filter_map(|(index, block)| match block {
                                ArticleBlock::Image(image) => Some((
                                    index,
                                    Picture {
                                        url: image.still.clone(),
                                        width: image.size.map_or(0, |size| size.0),
                                        height: image.size.map_or(0, |size| size.1),
                                        motion: image.motion.clone(),
                                    },
                                )),
                                _ => None,
                            })
                            .unzip();
                        let rows =
                            ListState::new(article.blocks.len() + 1, ListAlignment::Top, px(480.));
                        Reading { article, photos: photos.into(), image_blocks, rows }
                    })
                    .into();
                view.open_anchor(cx);
                cx.notify();
            });
        });
        self.page = Read::Loading { _task: task };
        cx.notify();
    }

    fn article(&self) -> Option<&Article> {
        match &self.page {
            Read::Ready(reading) => Some(&reading.article),
            _ => None,
        }
    }

    pub(crate) fn comment_content(&self) -> Option<Content> {
        self.article()?.comment_content()
    }

    fn open_anchor(&mut self, cx: &mut Context<Self>) {
        if self.active
            && self.article().is_some()
            && let Some(anchor) = self.opening.take()
        {
            self.open_comments(Some(anchor), cx);
        }
    }

    fn open_comments(&self, anchor: Option<CommentAnchor>, cx: &mut Context<Self>) {
        if let Some(article) = self.article()
            && let Some(content) = article.comment_content()
        {
            let url = article.source.url();
            let url = anchor.map_or_else(|| url.clone(), |anchor| anchor.url(&url));
            let source = match article.source {
                ArticleSource::Read(id) => app_core::comments::Source::Article(id),
                ArticleSource::Opus(id) => app_core::comments::Source::Dynamic(id),
            };
            cx.emit(ArticleEvent::Comments(source, content, url));
        }
    }

    fn writer(&mut self, cx: &mut Context<Self>) -> Option<Writer> {
        match self.reader.as_ref() {
            Ok(reader) if let Some(writer) = &reader.writer => Some(writer.clone()),
            Ok(_) => {
                cx.emit(ArticleEvent::SignIn);
                None
            }
            Err(error) => {
                self.notice = Some(error.to_string());
                cx.notify();
                None
            }
        }
    }

    fn update_article(&mut self, update: Update, cx: &mut Context<Self>) {
        if self.work.is_some() {
            return;
        }
        let Some(writer) = self.writer(cx) else {
            return;
        };
        self.notice = None;
        let api = self.api.clone();
        self.work = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match update {
                        Update::Like(active, id) => api.dynamic_write().dynamic_action(
                            &writer.session,
                            &writer.cookie,
                            id,
                            DynamicAction::Like(active),
                        ),
                        Update::Favorite(active, source) => {
                            let account = VideoAccount {
                                cookie: &writer.cookie,
                                mid: writer.session.account().mid,
                                csrf: writer.session.csrf(),
                                access_key: None,
                            };
                            api.articles().set_article_favorite(source, active, &account)
                        }
                    }
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.work.take();
                match result {
                    Ok(()) => {
                        if let Read::Ready(reading) = &mut view.page {
                            let stat = match update {
                                Update::Like(..) => &mut reading.article.likes,
                                Update::Favorite(..) => &mut reading.article.favorites,
                            };
                            if let Some(stat) = stat {
                                stat.toggle();
                            }
                        }
                        if matches!(update, Update::Like(..)) {
                            DynamicsView::note_change(cx);
                        }
                    }
                    Err(error) => view.notice = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn repost(&mut self, id: DynamicId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(article) = self.article() else {
            return;
        };
        let target = RepostTarget {
            id,
            author: article.author.clone(),
            title: if article.title == "图文" {
                article.summary.clone()
            } else {
                article.title.clone()
            },
            cover: article.cover.clone(),
            comment_subject: article.subject.filter(|_| !article.comments_closed),
        };
        let Some(writer) = self.writer(cx) else {
            return;
        };
        let editor = cx.new(|cx| {
            ComposerView::new(
                ComposeMode::Repost(target),
                self.api.clone(),
                writer.session,
                writer.cookie,
                None,
                crate::composer_chrome,
                window,
                cx,
            )
        });
        editor.update(cx, |editor, cx| editor.set_palette(self.palette, cx));
        let events = cx.subscribe_in(&editor, window, |view, _, event: &ComposerEvent, window, cx| {
            view.editor.take();
            if let ComposerEvent::Published { warning, .. } = event {
                view.notice = warning.clone();
                if warning.is_none() {
                    window.push_notification("已转发到动态", cx);
                }
                if let Read::Ready(reading) = &mut view.page {
                    reading.article.forwards =
                        reading.article.forwards.map(|count| count.saturating_add(1));
                }
                DynamicsView::note_change(cx);
            }
            cx.notify();
        });
        self.editor = Some((editor, events));
        cx.notify();
    }

    fn toolbar(&self) -> Div {
        let source = self.article().map_or(self.source, |article| article.source);
        let url = source.url();
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(ui::feedback::copy_button(
                "article-copy-link",
                "复制链接",
                url.to_string(),
                |button| button.secondary(),
            ))
            .child(
                Button::new("article-browser")
                    .secondary()
                    .label("网页打开")
                    .on_click(move |_, _, cx| crate::browser::open(source.url().as_str(), cx)),
            )
            .when_some(self.article().and_then(Article::share_card), |bar, share| {
                bar.child(Button::new("article-share").secondary().label("分享至私信").on_click(
                    move |_, window, cx| {
                        window.dispatch_action(Box::new(ShareMessage(share.clone())), cx)
                    },
                ))
            })
    }

    fn interactions(&self, article: &Article, cx: &Context<Self>) -> impl IntoElement {
        let busy = self.work.is_some();
        div()
            .id("article-interactions")
            .flex()
            .flex_wrap()
            .gap_2()
            .when(article.subject.is_some(), |bar| {
                bar.child(
                    Button::new("article-comments")
                        .secondary()
                        .label(count_label("评论", article.comments))
                        .on_click(cx.listener(|view, _, _, cx| view.open_comments(None, cx))),
                )
            })
            .when_some(article.dynamic.zip(article.likes), |bar, (id, likes)| {
                let label = if likes.active { "取消点赞" } else { "点赞" };
                bar.child(
                    Button::new("article-like")
                        .secondary()
                        .selected(likes.active)
                        .label(count_label(label, likes.count))
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.update_article(Update::Like(!likes.active, id), cx);
                        })),
                )
            })
            .when_some(article.dynamic.zip(article.forwards), |bar, (id, forwards)| {
                bar.child(
                    Button::new("article-repost")
                        .secondary()
                        .label(count_label("转发", Some(forwards)))
                        .on_click(cx.listener(move |view, _, window, cx| view.repost(id, window, cx))),
                )
            })
            .when_some(article.favorites, |bar, favorite| {
                let source = article.source;
                let label = if favorite.active { "取消收藏" } else { "收藏" };
                bar.child(
                    Button::new("article-favorite")
                        .secondary()
                        .selected(favorite.active)
                        .label(count_label(label, favorite.count))
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.update_article(Update::Favorite(!favorite.active, source), cx);
                        })),
                )
            })
    }

    fn document(&self, reading: &Reading, cx: &Context<Self>) -> Div {
        let article = &reading.article;

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::BOLD)
                    .child(article.title.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .when_some(article.author.as_ref(), |row, author| {
                        let author_link = SpaceLink::home(author.id);
                        row.child(
                            Button::new("article-author")
                                .ghost()
                                .label(author.name.clone())
                                .on_click(move |_, window, cx| {
                                    window.dispatch_action(Box::new(OpenSpace(author_link)), cx)
                                }),
                        )
                    })
                    .when_some(article.published.as_ref(), |row, published| {
                        row.child(
                            div()
                                .text_sm()
                                .text_color(rgb(self.palette.muted))
                                .child(published.clone()),
                        )
                    }),
            )
            .child(self.interactions(article, cx))
            .child(div().w_full().h(px(1.)).bg(rgb(self.palette.border)))
    }

    fn document_row(&self, row: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let Read::Ready(reading) = &self.page else {
            return None;
        };
        let content = if let Some(index) = row.checked_sub(1) {
            match reading.article.blocks.get(index)? {
                ArticleBlock::Text { kind, spans } => text_block(index, *kind, spans, self.palette),
                ArticleBlock::Image(image) => {
                    self.image(reading.image_blocks.binary_search(&index).ok()?, image, cx)
                }
                ArticleBlock::Rule => div()
                    .my_2()
                    .w_full()
                    .h(px(1.))
                    .bg(rgb(self.palette.border))
                    .into_any_element(),
            }
        } else {
            self.document(reading, cx).into_any_element()
        };
        Some(
            div()
                .w_full()
                .max_w(px(808.))
                .mx_auto()
                .px_6()
                .when(row == 0, |row| row.pt_6())
                .when(row == reading.article.blocks.len(), |row| row.pb_6())
                .when(row != reading.article.blocks.len(), |row| row.pb_4())
                .child(content)
                .into_any_element(),
        )
    }

    fn image(&self, index: usize, image: &ArticleImage, cx: &Context<Self>) -> AnyElement {
        let available = (self.width - 56.).clamp(100., 760.);
        let (width, height) = match image.size {
            Some((width, height)) => {
                let ratio = height as f32 / width as f32;
                let width = (width as f32).min(available).min(560. / ratio);
                (width, (width * ratio).max(1.))
            }
            None => (available.min(520.), 340.),
        };
        div()
            .id(("article-image", index))
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .w(px(width))
            .h(px(height))
            .max_w_full()
            .rounded_lg()
            .overflow_hidden()
            .child(ui::fitted_image(&image.still, ObjectFit::Contain))
            .on_click(cx.listener(move |view, _, window, cx| {
                if let Read::Ready(reading) = &view.page {
                    OpenLightbox {
                        pictures: reading.photos.clone(),
                        index,
                        presentation: PicturePresentation::Overlay,
                    }
                    .open(window, cx);
                }
            }))
            .into_any_element()
    }
}

impl Render for ArticleView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((editor, _)) = &self.editor {
            return editor.clone().into_any_element();
        }
        let palette = self.palette;
        let body = match &self.page {
            Read::Idle | Read::Loading { .. } => {
                div().text_color(rgb(palette.muted)).child("正在加载正文…")
            }
            Read::Ready(reading) => {
                ui::virtual_list("article-scroll", &reading.rows, cx, Self::document_row)
            }
            Read::Failed(error) => div()
                .flex()
                .flex_col()
                .items_start()
                .gap_3()
                .child(div().text_color(rgb(palette.muted)).child(error.to_string()))
                .child(
                    Button::new("article-retry")
                        .secondary()
                        .label("重新加载")
                        .on_click(cx.listener(|view, _, _, cx| view.load(cx))),
                ),
        };
        let dynamic = match (&self.page, self.source) {
            (Read::Failed(_), ArticleSource::Opus(id)) => Some(DynamicId(id)),
            (Read::Ready(reading), ArticleSource::Opus(id)) if reading.article.column_id().is_none() => {
                Some(DynamicId(id))
            }
            _ => None,
        };
        div()
            .id("article-reader")
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(palette.surface))
            .child(
                div()
                    .px_4()
                    .py_2()
                    .flex_none()
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .child(self.toolbar().when_some(dynamic, |bar, id| {
                        bar.child(Button::new("article-dynamic").secondary().label("查看动态").on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(ArticleEvent::Dynamic(id))),
                        ))
                    }))
                    .when_some(self.notice.as_ref(), |bar, notice| {
                        bar.child(
                            div()
                                .mt_2()
                                .text_sm()
                                .text_color(rgb(palette.accent))
                                .child(notice.clone()),
                        )
                    }),
            )
            .child(if matches!(self.page, Read::Ready(_)) {
                body
            } else {
                body.max_w(px(808.)).mx_auto().px_6().py_6()
            })
            .into_any_element()
    }
}

fn count_label(label: &str, count: Option<u64>) -> String {
    count.map_or_else(|| label.into(), |count| format!("{label} {count}"))
}

fn text_block(index: usize, kind: TextKind, spans: &[ArticleSpan], palette: Palette) -> AnyElement {
    let mut html = String::new();
    let (open, close) = match kind {
        TextKind::Paragraph => ("<p>", "</p>"),
        TextKind::Heading => ("<h2>", "</h2>"),
        TextKind::Quote => ("<blockquote><p>", "</p></blockquote>"),
        TextKind::Code => ("<pre><code>", "</code></pre>"),
    };
    html.push_str(open);
    for span in spans {
        let text = escape(&span.text);
        if matches!(kind, TextKind::Code) {
            html.push_str(&text);
            continue;
        }
        if let Some(url) = &span.link {
            html.push_str(&format!("<a href=\"{}\">", escape(url.as_str())));
        }
        for (enabled, tag) in [(span.bold, "<strong>"), (span.italic, "<em>"), (span.strike, "<del>")] {
            if enabled {
                html.push_str(tag);
            }
        }
        html.push_str(&text.replace('\n', "<br>"));
        for (enabled, tag) in [
            (span.strike, "</del>"),
            (span.italic, "</em>"),
            (span.bold, "</strong>"),
        ] {
            if enabled {
                html.push_str(tag);
            }
        }
        if span.link.is_some() {
            html.push_str("</a>");
        }
    }
    html.push_str(close);
    div()
        .text_color(rgb(palette.ink))
        .child(
            TextView::html(("article-text", index), html).on_link_click(|link, _, window, cx| {
                if let Ok(url) = Url::parse(link) {
                    window.dispatch_action(Box::new(OpenContentLink(url)), cx);
                }
            }),
        )
        .into_any_element()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
