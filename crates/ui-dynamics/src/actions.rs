use std::{borrow::Cow, collections::BTreeSet, num::NonZeroU64, time::Duration};

use app_core::{
    Application, RequestError,
    comments::Content,
    dynamics::{
        Access, DetailTarget, DynamicAction, DynamicId, OTHER_REPORT_REASON, Person, Post, Reservation,
        Segment, Topic, TopicAction, Vote,
    },
    messages::{ShareCard, ShareSource},
};
use gpui_kit::{
    AppContext, Context, Entity, SharedString, Window, base::input::InputState, component::WindowExt,
};

use ui_core::snapshot::Load;
use ui_comments::{CommentCountChanged, CommentsView};
use ui_core::services::LocalHistory;
use ui_kit::ui::{
    ConfirmAction, confirm,
    export::{ExportRow, save_png},
};

use super::{Body, DiscussionTab, DynamicsEvent, DynamicsView, InlineComments, PostSnapshot, Writer};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReactionKind {
    Likes,
    Reposts,
}

impl ReactionKind {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Likes => "点赞",
            Self::Reposts => "转发",
        }
    }
}

pub(super) enum Panel {
    Folded(Load<Vec<PostSnapshot>>),
    Report {
        id: DynamicId,
        author: Person,
        reason: Option<u32>,
        details: Entity<InputState>,
    },
    Vote {
        post: DynamicId,
        vote: NonZeroU64,
        details: Load<Vote>,
        selected: BTreeSet<NonZeroU64>,
    },
}

impl Panel {
    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::Folded(_) => "折叠的动态",
            Self::Report { .. } => "举报动态",
            Self::Vote { .. } => "动态投票",
        }
    }
}

impl DynamicsView {
    pub(super) fn click_reservation(
        &mut self,
        post: DynamicId,
        reservation: Reservation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = reservation.id;
        self.write(
            move |api, writer| {
                api.dynamic_attachments().click_dynamic_reservation(
                    &writer.session,
                    &writer.cookie,
                    post,
                    &reservation,
                )
            },
            move |view, update, _, cx| {
                view.body.for_each_post(|post| post.update_reservation(id, &update));
                view.mark_changed(cx);
            },
            window,
            cx,
        );
    }

    pub(super) fn show_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.close_panel();
        self.panel = Some(panel);
        self.menu = None;
        self.panel_scroll.set_offset(Default::default());
        cx.notify();
    }

    pub(super) fn toggle_comments(&mut self, post: &Post, window: &mut Window, cx: &mut Context<Self>) {
        let id = post.id;
        if self.comments.as_ref().is_some_and(|comments| comments.post == id) {
            self.comments = None;
            cx.notify();
            return;
        }
        if let Some(comments) = self.build_comments(post, window, cx) {
            self.comments = Some(comments);
            cx.notify();
        }
    }

    pub(super) fn ensure_detail_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Post(_, Load::Ready(post), _) = &self.body else {
            return;
        };
        if post.comments_closed || post.comment_subject.is_none() {
            self.comments = None;
        } else if self.comments.as_ref().is_none_or(|comments| {
            comments.post != post.id || comments.view.read(cx).subject() != post.comment_subject
        }) {
            self.comments = self.build_comments(post, window, cx);
        }
    }

    fn build_comments(
        &self,
        post: &Post,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<InlineComments> {
        let id = post.id;
        let subject = post.comment_subject?;
        let content = Content {
            subject,
            title: if post.title.is_empty() {
                "动态".into()
            } else {
                post.title.clone()
            },
            owner: post.author.as_ref().map(|author| author.id),
            description: plain_text(post),
            episodes: Vec::new(),
            emotes: Default::default(),
        };
        let detail_owner = matches!(self.body, Body::Post(..)).then(|| cx.entity().downgrade());
        let view = cx.new(|cx| {
            let mut comments = if let Some(listing) = self.body.listing() {
                CommentsView::inline_in_list(
                    content,
                    id.url(),
                    listing.viewport.state.clone(),
                    window,
                    cx,
                )
            } else {
                CommentsView::inline(content, id.url(), None, self.scroll_handle().clone(), window, cx)
            };
            comments.set_layout(
                self.comments_width(),
                self.palette,
                &self.comment_prefs,
                self.interactions,
                cx,
            );
            if let Some(owner) = detail_owner {
                comments.set_section_heading(move |_, _, cx| {
                    let owner = owner.upgrade()?;
                    owner.read(cx).discussion_tabs(&owner)
                });
            }
            comments
        });
        let count = cx.subscribe(&view, move |owner, _, event: &CommentCountChanged, cx| {
            if event.subject == subject {
                owner.body.update_post(id, |post| {
                    let stats = post.stats_mut();
                    stats.comments = event.change.apply(stats.comments);
                });
                owner.mark_changed(cx);
                cx.notify();
            }
        });
        Some(InlineComments { post: id, view, _count: count })
    }

    pub(super) fn select_discussion(&mut self, tab: DiscussionTab, cx: &mut Context<Self>) {
        let Body::Post(_, Load::Ready(_), discussion) = &mut self.body else {
            return;
        };
        if discussion.active != tab {
            discussion.reaction_list.take();
            discussion.active = tab;
        }
        if let DiscussionTab::Reactions(kind) = tab {
            let people = discussion.reactions(kind);
            if !people.loaded && people.request.is_none() && people.error.is_none() {
                self.load_reactions(kind, false, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn show_discussion_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_discussion(DiscussionTab::Comments, cx);
        self.discussion_anchor.scroll_to(window, cx);
        window.on_next_frame(|window, _| window.refresh());
    }

    pub(super) fn load_reactions(&mut self, kind: ReactionKind, append: bool, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let cookie = self.cookie();
        let access_key = self
            .signed_in()
            .and_then(|writer| writer.session.access_key())
            .map(str::to_owned);
        let Body::Post(_, Load::Ready(post), discussion) = &mut self.body else {
            return;
        };
        let id = post.id;
        let people = discussion.reactions_mut(kind);
        let Some(offset) = people.offset(append) else {
            return;
        };
        let cursor = offset.clone();
        people.request = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let offset = cursor.as_deref();
                    if let Some(key) = access_key.as_deref() {
                        return match kind {
                            ReactionKind::Likes => {
                                api.dynamic_reactions().dynamic_likes(id, offset, Some(key))
                            }
                            ReactionKind::Reposts => {
                                api.dynamic_reactions().dynamic_reposts(id, offset, Some(key))
                            }
                        };
                    }
                    api.dynamic_feed()
                        .dynamic_reactions(id, offset, cookie.as_ref())
                        .map(|mut page| {
                            page.items.retain(|row| match kind {
                                ReactionKind::Likes => row.action.contains('赞'),
                                ReactionKind::Reposts => {
                                    row.post.is_some() || row.action.contains("转发")
                                }
                            });
                            page
                        })
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                if let Body::Post(_, _, discussion) = &mut view.body
                    && discussion.post == Some(id)
                {
                    discussion.reactions_mut(kind).receive(result, offset.as_deref());
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn open_folded(&mut self, ids: Vec<DynamicId>, cx: &mut Context<Self>) {
        self.show_panel(Panel::Folded(Load::Loading), cx);
        let api = self.api.clone();
        let cookie = self.cookie();
        self.panel_request = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    ids.into_iter()
                        .map(|id| {
                            api.dynamic_feed()
                                .dynamic_detail(DetailTarget::Dynamic(id), cookie.as_ref())
                        })
                        .collect::<Result<Vec<_>, _>>()
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.panel_request.take();
                view.panel = Some(Panel::Folded(
                    result
                        .map(|posts| posts.into_iter().map(PostSnapshot::from).collect())
                        .into(),
                ));
                cx.notify();
            });
        }));
    }

    pub(super) fn share_post(&mut self, post: &Post, cx: &mut Context<Self>) {
        if self.writer(cx).is_none() {
            return;
        }
        let card = ShareCard {
            title: if post.title.is_empty() {
                post.author
                    .as_ref()
                    .map_or_else(|| "动态".into(), |author| format!("{} 的动态", author.name))
            } else {
                post.title.clone()
            },
            description: plain_text(post).chars().take(160).collect(),
            cover: post
                .pictures
                .first()
                .map(|picture| picture.url.clone())
                .or_else(|| post.media.as_ref().and_then(|media| media.cover.clone())),
            url: post.id.url().to_string(),
            source: ShareSource::Dynamic,
        };
        self.menu = None;
        cx.notify();
        cx.emit(DynamicsEvent::Share(card));
    }

    pub(super) fn open_report(
        &mut self,
        id: DynamicId,
        author: Person,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.writer(cx).is_none() {
            return;
        }
        let details = cx.new(|cx| InputState::new(window, cx).placeholder("补充说明"));
        self.show_panel(Panel::Report { id, author, reason: None, details }, cx);
    }

    pub(super) fn submit_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Panel::Report { id, author, reason: Some(reason), details }) = &self.panel else {
            return;
        };
        let (id, author, reason) = (*id, author.id, *reason);
        let detail = details.read(cx).value().trim().to_owned();
        if reason == OTHER_REPORT_REASON && detail.is_empty() {
            return self.status("请填写举报说明。", cx);
        }
        self.post_action(id, DynamicAction::Report { author, reason, detail }, window, cx);
    }

    pub(super) fn block_report_author(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Panel::Report { author, .. }) = &self.panel else {
            return;
        };
        let result = cx.global::<LocalHistory>().store().and_then(|store| {
            store
                .block_author(author.id, &author.name)
                .map_err(|error| error.to_string())
        });
        match result {
            Ok(()) => {
                let name = author.name.clone();
                self.close_panel();
                self.notice = None;
                self.refresh_local_blocks(cx);
                window.push_notification(format!("已在本地屏蔽 {name}"), cx);
                cx.notify();
            }
            Err(error) => self.status(format!("无法保存本地黑名单。{error}"), cx),
        }
    }

    pub(super) fn post_action(
        &mut self,
        id: DynamicId,
        action: DynamicAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let update = match action {
            DynamicAction::Like(liked) => PostUpdate::Like(liked),
            DynamicAction::Delete => PostUpdate::Delete,
            DynamicAction::Pin(pinned) => PostUpdate::Pin(pinned),
            DynamicAction::Access(access) => PostUpdate::Access(access),
            DynamicAction::Report { .. } => PostUpdate::Report,
        };
        self.write(
            move |api, writer| {
                api.dynamic_write()
                    .dynamic_action(&writer.session, &writer.cookie, id, action)
            },
            move |view, (), window, cx| view.apply_post_update(id, update, window, cx),
            window,
            cx,
        );
    }

    fn apply_post_update(
        &mut self,
        id: DynamicId,
        update: PostUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        if let PostUpdate::Report = update {
            self.close_panel();
            window.push_notification("已提交举报", cx);
            return;
        }
        self.mark_changed(cx);
        if let PostUpdate::Delete = update {
            self.body.retain_posts(|post| post.id != id);
            if let Body::Post(target, post, discussion) = &mut self.body
                && (*target == DetailTarget::Dynamic(id)
                    || matches!(post, Load::Ready(post) if post.id == id))
            {
                self.request.take();
                *discussion = Default::default();
                *post = Load::Failed(RequestError::Unavailable("动态已删除。".into()));
            }
            return;
        }
        self.body.update_post(id, |post| match update {
            PostUpdate::Like(liked) if post.stats.liked != liked => {
                let stats = post.stats_mut();
                stats.liked = liked;
                stats.likes = if liked {
                    stats.likes.saturating_add(1)
                } else {
                    stats.likes.saturating_sub(1)
                };
            }
            PostUpdate::Pin(pinned) => post.set_pinned(pinned),
            PostUpdate::Access(access) => post.set_private(access == Access::Private),
            _ => {}
        });
        if matches!(update, PostUpdate::Like(_))
            && let Body::Post(_, Load::Ready(post), discussion) = &mut self.body
            && post.id == id
        {
            *discussion.reactions_mut(ReactionKind::Likes) = Default::default();
            let active = discussion.active;
            self.select_discussion(active, cx);
        }
        if matches!(update, PostUpdate::Pin(_)) && matches!(self.body, Body::User(..)) {
            self.load_feed(false, cx);
        }
    }

    pub(super) fn confirm_delete(&mut self, id: DynamicId, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm(
            "删除这条动态？",
            None,
            ConfirmAction::Danger("删除"),
            window,
            cx,
            move |view, window, cx| {
                view.post_action(id, DynamicAction::Delete, window, cx);
            },
        );
    }

    pub(super) fn confirm_block(
        &mut self,
        author: NonZeroU64,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let blocked_name = name.to_owned();
        self.confirm(
            format!("在哔哩哔哩拉黑 {name}？"),
            Some("此操作会更新当前账号在哔哩哔哩的黑名单。".into()),
            ConfirmAction::Primary("拉黑"),
            window,
            cx,
            move |view, window, cx| {
                view.write(
                    move |api, writer| {
                        api.feed_actions().block_creator(&writer.cookie, writer.csrf()?, author)
                    },
                    move |view, (), window, cx| {
                        view.menu = None;
                        view.body.retain_posts(|post| {
                            post.author.as_ref().is_none_or(|person| person.id != author)
                        });
                        view.mark_changed(cx);
                        window.push_notification(format!("已在哔哩哔哩拉黑 {blocked_name}"), cx);
                    },
                    window,
                    cx,
                );
            },
        );
    }

    pub(super) fn topic_action(
        &mut self,
        topic: Topic,
        action: TopicAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (liked, favorite) = match action {
            TopicAction::Like(liked) => (Some(liked), None),
            TopicAction::Favorite(favorite) => (None, Some(favorite)),
        };
        self.write(
            move |api, writer| {
                api.dynamic_write().dynamic_topic_action(
                    &writer.session,
                    &writer.cookie,
                    topic.id,
                    action,
                )
            },
            move |view, (), _, cx| {
                if let Body::Topic { details: Load::Ready(details), .. } = &mut view.body {
                    if let Some(liked) = liked
                        && details.liked != liked
                    {
                        details.liked = liked;
                        details.likes = if liked {
                            details.likes.saturating_add(1)
                        } else {
                            details.likes.saturating_sub(1)
                        };
                    }
                    if let Some(favorite) = favorite {
                        details.favorite = favorite;
                    }
                }
                view.mark_changed(cx);
            },
            window,
            cx,
        );
    }

    pub(super) fn open_vote(&mut self, post: DynamicId, vote: NonZeroU64, cx: &mut Context<Self>) {
        self.show_panel(
            Panel::Vote {
                post,
                vote,
                details: Load::Loading,
                selected: BTreeSet::new(),
            },
            cx,
        );
        self.load_vote(cx);
    }

    pub(super) fn load_vote(&mut self, cx: &mut Context<Self>) {
        let Some(Panel::Vote { vote, details, .. }) = &mut self.panel else {
            return;
        };
        let vote = *vote;
        *details = Load::Loading;
        let api = self.api.clone();
        let cookie = self.cookie();
        self.panel_request = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { api.dynamic_feed().dynamic_vote(vote, cookie.as_ref()) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.panel_request.take();
                if let Some(Panel::Vote { details, selected, .. }) = &mut view.panel {
                    selected.clear();
                    *details = result.into();
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn toggle_choice(&mut self, id: NonZeroU64, cx: &mut Context<Self>) {
        if let Some(Panel::Vote { details: Load::Ready(vote), selected, .. }) = &mut self.panel {
            if selected.remove(&id) {
                cx.notify();
                return;
            }
            if vote.max_choices == 1 {
                selected.clear();
            }
            if selected.len() < vote.max_choices {
                selected.insert(id);
            }
            cx.notify();
        }
    }

    pub(super) fn submit_vote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Panel::Vote {
            post,
            vote,
            selected,
            details: Load::Ready(details),
        }) = &self.panel
        else {
            return;
        };
        if selected.is_empty() || !details.selected.is_empty() || vote_ended(details) {
            return;
        }
        let (post, vote) = (*post, *vote);
        let choices = selected.iter().copied().collect();
        self.write(
            move |api, writer| {
                api.dynamic_attachments().cast_dynamic_vote(
                    &writer.session,
                    &writer.cookie,
                    post,
                    vote,
                    choices,
                )
            },
            |view, (), window, cx| {
                window.push_notification("投票已提交", cx);
                view.load_vote(cx);
            },
            window,
            cx,
        );
    }

    pub(super) fn export_post(&mut self, post: Post, window: &Window, cx: &mut Context<Self>) {
        if self.work.is_some() {
            return;
        }
        self.menu = None;
        let directory = dirs::picture_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir);
        let name = format!("动态-{}.png", post.id.0);
        let prompt = cx.prompt_for_new_path(&directory, Some(&name));
        let api = self.api.clone();
        let cookie = self.cookie();
        let footer = self.interactions.image_source.then(|| post.id.url().to_string());
        self.notice = None;
        self.work = Some(cx.spawn_in(window, async move |view, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move {
                            if !path
                                .extension()
                                .and_then(|ext| ext.to_str())
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                            {
                                return Err("文件名需以 .png 结尾。".into());
                            }
                            let mut post = post;
                            let mut rows = Vec::new();
                            let mut item = Some(&mut post);
                            while let Some(row) = item {
                                if row.full_text_in_opus {
                                    let detail = api
                                        .dynamic_feed()
                                        .dynamic_detail(DetailTarget::Dynamic(row.id), cookie.as_ref())
                                        .map_err(|error| error.to_string())?;
                                    if detail.full_text_in_opus {
                                        return Err("暂时无法读取完整正文。".into());
                                    }
                                    *row = Post { original: row.original.take(), ..detail };
                                }
                                rows.push(export_row(row, rows.len(), &api)?);
                                item = row.original.as_deref_mut();
                            }
                            save_png(&path, &post.title, &rows, footer.as_deref())?;
                            Ok(Some(path))
                        })
                        .await
                }
                Ok(Err(error)) => Err(error.to_string()),
                _ => Ok(None),
            };
            let _ = view.update_in(cx, |view, window, cx| {
                view.work.take();
                match result {
                    Ok(Some(path)) => {
                        window.push_notification(format!("动态已保存到 {}", path.display()), cx);
                        cx.notify();
                    }
                    Err(error) => view.status(format!("无法保存 PNG。{error}"), cx),
                    Ok(None) => cx.notify(),
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn manual_check(&mut self, post: DynamicId, cx: &mut Context<Self>) {
        self.menu = None;
        self.check_visibility(post, Duration::ZERO, cx);
    }

    fn status(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.notice = Some(message.into());
        cx.notify();
    }

    fn write<T: Send + 'static>(
        &mut self,
        send: impl FnOnce(&Application, &Writer) -> Result<T, RequestError> + Send + 'static,
        apply: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.work.is_some() {
            return;
        }
        let Some(writer) = self.writer(cx) else {
            return;
        };
        let api = self.api.clone();
        let account = self.account_revision;
        self.notice = None;
        self.work = Some(cx.spawn_in(window, async move |view, cx| {
            let result = cx.background_executor().spawn(async move { send(&api, &writer) }).await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.work.take();
                if account
                    == ui_core::accounts::AccountChanges::revision(cx, app_core::accounts::Purpose::Main)
                {
                    match result {
                        Ok(receipt) => apply(view, receipt, window, cx),
                        Err(error) => view.status(error.to_string(), cx),
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn confirm(
        &mut self,
        title: impl Into<SharedString>,
        detail: Option<SharedString>,
        action: ConfirmAction,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.work.is_some() || self.writer(cx).is_none() {
            return;
        }
        let response = confirm(window, cx, title, detail, action);
        self.work = Some(cx.spawn_in(window, async move |view, cx| {
            let confirmed = response.recv().await == Ok(true);
            let _ = view.update_in(cx, |view, window, cx| {
                view.work.take();
                if confirmed {
                    apply(view, window, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

enum PostUpdate {
    Like(bool),
    Delete,
    Pin(bool),
    Access(Access),
    Report,
}

pub(super) fn plain_text(post: &Post) -> String {
    post.body.iter().map(segment_text).collect()
}

pub(super) fn segment_text(segment: &Segment) -> Cow<'_, str> {
    match segment {
        Segment::Mention(person) => Cow::Owned(format!("@{}", person.name)),
        Segment::Topic(topic) => Cow::Owned(format!("#{}#", topic.name)),
        other => Cow::Borrowed(other.text()),
    }
}

pub(super) fn vote_ended(vote: &Vote) -> bool {
    vote.ends_at.is_some_and(|end| end <= chrono::Utc::now().timestamp())
}

fn export_row(post: &Post, depth: usize, api: &Application) -> Result<ExportRow, String> {
    let images = post
        .pictures
        .iter()
        .map(|picture| {
            let bytes = api
                .catalog()
                .original_cover(&picture.url)
                .map_err(|error| error.to_string())?;
            let picture = image::load_from_memory(&bytes).map_err(|error| error.to_string())?;
            Ok(picture.thumbnail(800, 500).into_rgba8())
        })
        .collect::<Result<_, String>>()?;
    let mut message = plain_text(post);
    if let Some(topic) = &post.topic
        && !message.contains(&format!("#{}#", topic.name))
    {
        message = format!("#{}#\n{message}", topic.name);
    }
    if let Some(media) = &post.media {
        if !message.is_empty() {
            message.push('\n');
        }
        message.push_str(&media.label);
    }
    if depth > 0 && !post.title.is_empty() {
        message = format!("{}\n{message}", post.title);
    }
    Ok(ExportRow {
        author: post
            .author
            .as_ref()
            .map(|author| author.name.clone())
            .unwrap_or_default(),
        message,
        timestamp: post.published.clone(),
        depth,
        images,
    })
}
