use ui_core::network::{Priority, ReadExecutor};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    num::NonZeroU64,
    rc::Rc,
};

use app_core::{
    RequestError,
    accounts::Purpose,
    pgc::Rating,
    pgc_reviews::{
        OwnShortReview, Review, ReviewCursor, ReviewId, ReviewKind, ReviewPage, ReviewScore, ReviewSort,
        SHORT_REVIEW_LIMIT, ShortReviewAction,
    },
};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Div, Entity, FontWeight, ListAlignment, ListState, StyledText,
    Subscription, Task, Transformation, Window,
    accesskit::Role,
    assets::IconName,
    base::{
        Button as RowButton, ElementExt, SelectableText,
        input::{InputEvent, TextareaState},
    },
    component::{
        Disableable, Icon, Selectable, WindowExt,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::Textarea,
        tab::Tab,
    },
    div,
    prelude::*,
    px, radians, rgb, svg,
};

use ui_core::accounts::VideoIdentity;
use ui_core::{
    actions::{OpenContentLink, OpenSettings},
    navigation::SettingsSection as Section,
};

use ui_core::snapshot::Load;
use ui_core::accounts::AccountChanges;
use ui_kit::ui::{self, Palette};

#[derive(Clone)]
struct Draft {
    owner: NonZeroU64,
    action: ShortReviewAction,
    score: Option<ReviewScore>,
}

#[derive(Clone)]
pub struct ReviewsVisit {
    media_id: NonZeroU64,
    title: String,
    rating: Option<Rating>,
    kind: ReviewKind,
    sort: ReviewSort,
    totals: HashMap<ReviewKind, u64>,
    draft: Option<(Draft, String)>,
    snapshot: Option<ReviewSnapshot>,
}

impl Draft {
    fn is_edit(&self) -> bool {
        matches!(self.action, ShortReviewAction::Edit(_))
    }
}

#[derive(Clone)]
struct ReviewSnapshot {
    account_revision: u64,
    feed: Rc<ReviewFeed>,
    scroll: ListState,
}

#[derive(Clone, Default)]
enum Pagination {
    #[default]
    Automatic,
    Manual,
    Failed(RequestError),
}

#[derive(Clone, Default)]
struct ReviewFeed {
    items: Vec<Review>,
    ids: HashSet<ReviewId>,
    next: Option<ReviewCursor>,
    pagination: Pagination,
}

impl ReviewFeed {
    fn append(&mut self, page: ReviewPage) {
        let before = self.items.len();
        self.items.extend(
            page.items
                .into_iter()
                .filter(|row| row.id.is_none_or(|id| self.ids.insert(id))),
        );
        self.next = page.next;
        self.pagination = if self.items.len() == before {
            Pagination::Manual
        } else {
            Pagination::Automatic
        };
    }
}

pub struct PgcReviews {
    media_id: NonZeroU64,
    title: String,
    rating: Option<Rating>,
    kind: ReviewKind,
    sort: ReviewSort,
    totals: HashMap<ReviewKind, u64>,
    list: Load<Rc<ReviewFeed>>,
    list_request: Option<Task<()>>,
    viewer: Result<Option<VideoIdentity>, RequestError>,
    account_revision: u64,
    own: Load<Option<OwnShortReview>>,
    own_request: Option<Task<()>>,
    draft: Option<Draft>,
    input: Entity<TextareaState>,
    write: Option<Task<()>>,
    notice: Option<String>,
    scroll: ListState,
    palette: Palette,
    _input_events: Subscription,
}

impl PgcReviews {
    pub fn new(
        media_id: NonZeroU64,
        title: String,
        rating: Option<Rating>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::restore(
            ReviewsVisit {
                media_id,
                title,
                rating,
                kind: ReviewKind::default(),
                sort: ReviewSort::default(),
                totals: HashMap::new(),
                draft: None,
                snapshot: None,
            },
            window,
            cx,
        )
    }

    pub fn visit(&self, cx: &App) -> ReviewsVisit {
        ReviewsVisit {
            media_id: self.media_id,
            title: self.title.clone(),
            rating: self.rating,
            kind: self.kind,
            sort: self.sort,
            totals: self.totals.clone(),
            snapshot: match &self.list {
                Load::Ready(feed) if self.kind == ReviewKind::Long => Some(ReviewSnapshot {
                    account_revision: self.account_revision,
                    feed: feed.clone(),
                    scroll: self.scroll.clone(),
                }),
                _ => None,
            },
            draft: self
                .draft
                .clone()
                .filter(|_| self.write.is_none())
                .map(|draft| (draft, self.input.read(cx).value().to_string())),
        }
    }

    pub fn restore(visit: ReviewsVisit, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let viewer = VideoIdentity::selected(&ui_core::services::application(cx));
        let draft = visit.draft.filter(|(draft, _)| {
            viewer
                .as_ref()
                .ok()
                .and_then(Option::as_ref)
                .is_some_and(|viewer| draft.owner == viewer.mid())
        });
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 6)
                .placeholder("写下你的观感")
        });
        if let Some((_, text)) = &draft {
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        let input_events = cx.subscribe(&input, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut view = Self {
            media_id: visit.media_id,
            title: visit.title,
            rating: visit.rating,
            kind: visit.kind,
            sort: visit.sort,
            totals: visit.totals,
            list: Load::Loading,
            list_request: None,
            viewer,
            account_revision: AccountChanges::revision(cx, Purpose::Main),
            own: Load::Loading,
            own_request: None,
            draft: draft.map(|(draft, _)| draft),
            input,
            write: None,
            notice: None,
            scroll: ListState::new(2, ListAlignment::Top, window.viewport_size().height),
            palette: Palette::LIGHT,
            _input_events: input_events,
        };
        if let Some(snapshot) = visit.snapshot.filter(|s| s.account_revision == view.account_revision) {
            view.list = Load::Ready(snapshot.feed);
            view.scroll = snapshot.scroll;
        } else {
            view.load_list(false, cx);
        }
        view.load_own(cx);
        view
    }

    pub fn set_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        if self.palette != palette {
            self.palette = palette;
            cx.notify();
        }
    }

    pub fn activate(&mut self, cx: &mut Context<Self>) {
        if AccountChanges::revision(cx, Purpose::Main) != self.account_revision {
            self.reload_account(cx);
        }
    }

    fn reload_account(&mut self, cx: &mut Context<Self>) {
        self.account_revision = AccountChanges::revision(cx, Purpose::Main);
        self.viewer = VideoIdentity::selected(&ui_core::services::application(cx));
        self.notice = None;
        self.totals.clear();
        if self
            .draft
            .as_ref()
            .is_some_and(|draft| Some(draft.owner) != self.viewer_id())
        {
            self.draft = None;
        }
        self.load_list(false, cx);
        self.load_own(cx);
    }

    fn viewer_id(&self) -> Option<NonZeroU64> {
        self.viewer.as_ref().ok()?.as_ref().map(VideoIdentity::mid)
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.list_request.is_none() && self.write.is_none() {
            self.load_list(false, cx);
            self.load_own(cx);
        }
    }

    fn prefetch_cursor(&self) -> Option<&ReviewCursor> {
        let Load::Ready(feed) = &self.list else {
            return None;
        };
        if self.list_request.is_some()
            || self.write.is_some()
            || !matches!(feed.pagination, Pagination::Automatic)
        {
            return None;
        }
        feed.next.as_ref()
    }

    fn load_list(&mut self, more: bool, cx: &mut Context<Self>) {
        let cursor = if more {
            let Load::Ready(feed) = &mut self.list else { return };
            if self.list_request.is_some() || feed.next.is_none() {
                return;
            }
            Rc::make_mut(feed).pagination = Pagination::Automatic;
            feed.next.clone()
        } else {
            self.list = Load::Loading;
            self.scroll.reset(2);
            None
        };
        let api = ui_core::services::application(cx);
        let (media_id, kind, sort) = (self.media_id, self.kind, self.sort);
        let cookie = self
            .viewer
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map(|viewer| viewer.account().cookie.clone());
        self.list_request = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn_read(Priority::Interactive, async move {
                    api.reviews()
                        .pgc_reviews(media_id, kind, sort, cursor.as_ref(), cookie.as_ref())
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.list_request.take();
                if let Ok(page) = &result {
                    if let Some(total) = page.total {
                        view.totals.insert(kind, total);
                    } else if !page.items.is_empty() && view.totals.get(&kind) == Some(&0) {
                        view.totals.remove(&kind);
                    }
                }
                match result {
                    Ok(page) => {
                        if !more {
                            view.list = Load::Ready(Rc::default());
                        }
                        if let Load::Ready(feed) = &mut view.list {
                            let start = feed.items.len();
                            Rc::make_mut(feed).append(page);
                            view.scroll.splice(start + 1..start + 2, feed.items.len() - start + 1);
                        }
                    }
                    Err(error) => match &mut view.list {
                        Load::Ready(feed) => Rc::make_mut(feed).pagination = Pagination::Failed(error),
                        _ => view.list = Load::Failed(error),
                    },
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn load_own(&mut self, cx: &mut Context<Self>) {
        self.own_request.take();
        self.own = Load::Loading;
        let Ok(Some(viewer)) = &self.viewer else {
            return;
        };
        let cookie = viewer.account().cookie.clone();
        let api = ui_core::services::application(cx);
        let media_id = self.media_id;
        self.own_request = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn_read(Priority::Interactive, async move {
                    api.reviews().own_pgc_short_review(media_id, &cookie)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.own_request.take();
                view.own = result.into();
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn own_review(&self) -> Option<OwnShortReview> {
        let owner = self.viewer_id()?;
        if let Load::Ready(Some(review)) = &self.own {
            return Some(review.clone());
        }
        if self.kind == ReviewKind::Short
            && let Load::Ready(page) = &self.list
        {
            return page.items.iter().find_map(|row| {
                if row.author_id != Some(owner) {
                    return None;
                }
                Some(OwnShortReview {
                    id: row.id?,
                    score: row.score,
                    content: row.content.clone(),
                })
            });
        }
        None
    }

    fn select_kind(&mut self, kind: ReviewKind, cx: &mut Context<Self>) {
        if self.kind != kind {
            self.kind = kind;
            self.load_list(false, cx);
        }
    }

    fn start_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.activate(cx);
        if self.write.is_some() {
            return;
        }
        self.notice = None;
        let own = self.own_review();
        self.select_kind(ReviewKind::Short, cx);
        self.scroll.scroll_to(Default::default());
        match &self.viewer {
            Err(_) => self.reload_account(cx),
            Ok(None) => window.dispatch_action(Box::new(OpenSettings::Section(Section::Accounts)), cx),
            Ok(Some(viewer)) => {
                if self.draft.is_none() {
                    self.draft = match own {
                        Some(review) => {
                            self.input
                                .update(cx, |input, cx| input.set_value(&review.content, window, cx));
                            Some(Draft {
                                owner: viewer.mid(),
                                action: ShortReviewAction::Edit(review.id),
                                score: review.score,
                            })
                        }
                        None if matches!(self.own, Load::Ready(None)) => {
                            self.input.update(cx, |input, cx| input.set_value("", window, cx));
                            Some(Draft {
                                owner: viewer.mid(),
                                action: ShortReviewAction::Publish { share_to_dynamics: false },
                                score: None,
                            })
                        }
                        None => {
                            if self.own_request.is_none() {
                                self.load_own(cx);
                            }
                            None
                        }
                    };
                }
                if self.draft.is_some() {
                    self.input.update(cx, |input, cx| input.focus(window, cx));
                }
            }
        }
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.activate(cx);
        if self.write.is_some() {
            return;
        }
        let Some(Draft { owner, action, score: Some(score) }) = self.draft else {
            return;
        };
        let content = self.input.read(cx).value().to_string();
        if content.chars().count() > SHORT_REVIEW_LIMIT {
            return;
        }
        let viewer = match VideoIdentity::required(&ui_core::services::application(cx)) {
            Ok(viewer) if viewer.mid() == owner => viewer,
            Ok(_) => {
                self.reload_account(cx);
                self.notice = Some("主账号已切换，请重新打开短评。".into());
                cx.notify();
                return;
            }
            Err(error) => {
                self.notice = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        let api = ui_core::services::application(cx);
        let media_id = self.media_id;
        let edited = matches!(action, ShortReviewAction::Edit(_));
        self.notice = None;
        self.write = Some(cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let account = viewer.account();
                    api.reviews().submit_pgc_short_review(
                        media_id,
                        action,
                        score,
                        content,
                        account.cookie,
                        account.csrf.unwrap_or_default(),
                    )
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.write.take();
                view.activate(cx);
                if view.viewer_id() == Some(owner) {
                    match result {
                        Ok(review) => {
                            view.draft = None;
                            if let Some(review) = review {
                                view.own_request.take();
                                view.own = Load::Ready(Some(review));
                            } else {
                                view.load_own(cx);
                            }
                            window.push_notification(
                                if edited {
                                    "短评已更新"
                                } else {
                                    "短评已发布"
                                },
                                cx,
                            );
                            view.load_list(false, cx);
                        }
                        Err(error) => view.notice = Some(error.to_string()),
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn own_label(&self, own: Option<&OwnShortReview>) -> &'static str {
        if let Some(draft) = &self.draft {
            return if draft.is_edit() {
                "继续编辑短评"
            } else {
                "继续写短评"
            };
        }
        match (&self.viewer, &self.own, own) {
            (Ok(Some(_)), _, Some(_)) => "编辑我的短评",
            (Ok(None), _, _) => "登录后写短评",
            (Err(_), _, _) | (_, Load::Failed(_), _) => "重新读取我的短评",
            (_, Load::Loading, _) => "正在读取我的短评…",
            (_, Load::Ready(_), _) => "写短评",
        }
    }
}

impl Render for PgcReviews {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = ui::virtual_list_with_window("pgc-reviews", &self.scroll, cx, Self::row)
            .when(!self.palette.has_wallpaper(), |rows| rows.bg(rgb(self.palette.background)))
            .text_color(rgb(self.palette.ink));
        let Some(cursor) = self.prefetch_cursor().cloned() else {
            return rows;
        };
        let owner = cx.weak_entity();
        let (kind, sort) = (self.kind, self.sort);
        ui::page::on_virtual_list_near_bottom(
            rows,
            &self.scroll,
            ui::page::PaginationTrigger::HalfViewportBeforeBottom,
            move |cx| {
                let _ = owner.update(cx, |view, cx| {
                    if view.kind == kind && view.sort == sort && view.prefetch_cursor() == Some(&cursor)
                    {
                        view.load_list(true, cx);
                    }
                });
            },
        )
    }
}

impl PgcReviews {
    fn row(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let row = div().w_full().max_w(px(1060.)).mx_auto().px_5();
        let Some(index) = index.checked_sub(1) else {
            return Some(row.pt_5().pb_4().child(self.header(cx)).into_any_element());
        };
        if let Load::Ready(feed) = &self.list
            && let Some(review) = feed.items.get(index)
        {
            if self.kind == ReviewKind::Short
                && self.viewer_id().is_some_and(|owner| {
                    (review.author_id == Some(owner) && review.id.is_some())
                        || matches!(&self.own, Load::Ready(Some(own)) if review.id == Some(own.id))
                })
            {
                return None;
            }
            return Some(
                row.pb_3()
                    .child(self.review(index, review, window, cx))
                    .into_any_element(),
            );
        }
        Some(row.pb_5().child(self.status(cx)).into_any_element())
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let own = self.own_review();
        let write_disabled = self.write.is_some()
            || (self.own_request.is_some() && own.is_none() && self.draft.is_none());
        let review_tabs = [(ReviewKind::Long, "长评"), (ReviewKind::Short, "短评")];
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                flow()
                    .justify_between()
                    .child(
                        flow()
                            .min_w_0()
                            .gap_3()
                            .child(
                                div()
                                    .min_w_0()
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.title.clone()),
                            )
                            .children(self.rating.map(|rating| overall_rating(palette, rating))),
                    )
                    .child(
                        Button::new("pgc-short-editor-open")
                            .primary()
                            .label(self.own_label(own.as_ref()))
                            .disabled(write_disabled)
                            .on_click(cx.listener(|view, _, window, cx| view.start_editor(window, cx))),
                    ),
            )
            .child(
                flow()
                    .justify_between()
                    .border_b_1()
                    .border_color(palette.panel_border())
                    .child(ui::page::underline_tabs("pgc-review-tabs").children(
                        review_tabs.into_iter().enumerate().map(|(i, (kind, label))| {
                            let selected = self.kind == kind;
                            let label = match self.totals.get(&kind).filter(|_| selected) {
                                Some(count) => format!("{label} {count}"),
                                None => label.to_owned(),
                            };
                            ui::page::underline_tab(("pgc-review-kind", i), label, selected, palette)
                                .on_click(cx.listener(move |view, _, _, cx| view.select_kind(kind, cx)))
                        }),
                    ))
                    .child(
                        flow()
                            .child(
                                ui::page::segmented_filter("pgc-review-sort")
                                    .last_empty_space(div())
                                    .child(Tab::from("默认"))
                                    .child(Tab::from("最新"))
                                    .selected_index(usize::from(self.sort == ReviewSort::Newest))
                                    .on_click(cx.listener(|view, &index: &usize, _, cx| {
                                        let sort = [ReviewSort::Default, ReviewSort::Newest][index];
                                        if view.sort != sort {
                                            view.sort = sort;

                                            view.load_list(false, cx);
                                        }
                                    })),
                            )
                            .child(div().w(px(1.)).h(px(14.)).bg(palette.panel_border()))
                            .child(
                                ui::page::icon_button("pgc-review-refresh", IconName::RefreshCw, "刷新")
                                    .disabled(self.list_request.is_some() || self.write.is_some())
                                    .on_click(cx.listener(|view, _, _, cx| view.refresh(cx))),
                            ),
                    ),
            )
            .children(
                self.notice
                    .as_ref()
                    .map(|notice| div().text_sm().text_color(rgb(palette.muted)).child(notice.clone())),
            )
            .when(self.kind == ReviewKind::Short, |page| {
                page.children(self.draft.as_ref().map(|draft| self.editor(draft, cx)))
                    .children(own.as_ref().map(|review| {
                        card(palette)
                            .child(
                                flow()
                                    .justify_between()
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child("我的短评"))
                                    .children(review.score.map(|score| stars(palette, score))),
                            )
                            .when(!review.content.is_empty(), |card| {
                                card.child(body(palette).child(SelectableText::new(
                                    "pgc-own-short-review",
                                    review.content.trim().to_owned(),
                                )))
                            })
                    }))
                    .when(own.is_none(), |page| {
                        let error = match (&self.viewer, &self.own) {
                            (Err(error), _) | (_, Load::Failed(error)) => Some(error),
                            _ => None,
                        };
                        page.children(error.map(|error| {
                            ui::notice(palette, "无法读取我的短评", Some(&error.to_string()))
                        }))
                    })
            })
    }

    fn editor(&self, draft: &Draft, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let busy = self.write.is_some();
        let count = self.input.read(cx).value().chars().count();
        let title = if draft.is_edit() {
            "编辑短评"
        } else {
            "写短评"
        };
        card(palette)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(flow().children(ReviewScore::ALL.into_iter().map(|score| {
                Button::new(("pgc-short-score", usize::from(score.stars())))
                    .secondary()
                    .label(format!("{} 星", score.stars()))
                    .selected(draft.score == Some(score))
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(draft) = &mut view.draft {
                            draft.score = Some(score);
                            cx.notify();
                        }
                    }))
            })))
            .child(
                Textarea::new(&self.input)
                    .disabled(busy)
                    .accessibility_id("pgc-short-content"),
            )
            .child(
                flow()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(if count > SHORT_REVIEW_LIMIT {
                                palette.accent
                            } else {
                                palette.muted
                            }))
                            .child(format!("{count} / {SHORT_REVIEW_LIMIT}")),
                    )
                    .when_some(
                        match draft.action {
                            ShortReviewAction::Publish { share_to_dynamics } => Some(share_to_dynamics),
                            ShortReviewAction::Edit(_) => None,
                        },
                        |row, checked| {
                            row.child(
                                Checkbox::new("pgc-short-share")
                                    .label("分享到动态")
                                    .checked(checked)
                                    .disabled(busy)
                                    .on_click(cx.listener(|view, checked: &bool, _, cx| {
                                        if let Some(Draft {
                                            action: ShortReviewAction::Publish { share_to_dynamics },
                                            ..
                                        }) = &mut view.draft
                                        {
                                            *share_to_dynamics = *checked;
                                            cx.notify();
                                        }
                                    })),
                            )
                        },
                    ),
            )
            .child(
                flow()
                    .justify_end()
                    .child(
                        Button::new("pgc-short-cancel")
                            .secondary()
                            .label("取消")
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.draft = None;
                                view.notice = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("pgc-short-submit")
                            .primary()
                            .label(if busy {
                                "正在提交…"
                            } else if draft.is_edit() {
                                "保存修改"
                            } else {
                                "发布短评"
                            })
                            .disabled(busy || count > SHORT_REVIEW_LIMIT || draft.score.is_none())
                            .on_click(cx.listener(|view, _, window, cx| view.save(window, cx))),
                    ),
            )
    }

    fn status(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let feed = match &self.list {
            Load::Loading => return ui::notice(palette, "正在加载评价…", None),
            Load::Failed(error) => {
                return ui::request_notice(
                    palette,
                    "评价加载失败",
                    error,
                    Button::new("pgc-review-retry")
                        .secondary()
                        .label("重试")
                        .on_click(cx.listener(|view, _, _, cx| view.load_list(false, cx))),
                );
            }
            Load::Ready(feed) => feed,
        };
        if feed.next.is_none() {
            return if feed.items.is_empty() {
                ui::notice(palette, "暂无评价", None)
            } else {
                div()
            };
        }
        let retry = |label| {
            Button::new("pgc-review-more")
                .secondary()
                .label(label)
                .on_click(cx.listener(|view, _, _, cx| view.load_list(true, cx)))
        };
        match &feed.pagination {
            Pagination::Failed(error) => {
                ui::request_notice(palette, "未能加载更多评价", error, retry("重试"))
            }
            Pagination::Manual => flow().justify_center().child(retry("加载更多")),
            Pagination::Automatic if self.list_request.is_some() => div()
                .text_center()
                .text_sm()
                .text_color(rgb(palette.muted))
                .child("正在加载更多评价…"),
            Pagination::Automatic => div(),
        }
    }

    fn review(
        &self,
        index: usize,
        review: &Review,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = self.palette;
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .child(ui_account::avatar(review.avatar.as_ref(), px(24.), palette))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(review.author.clone()),
            )
            .children(review.date.as_ref().map(|date| {
                div()
                    .flex_none()
                    .text_color(rgb(palette.muted))
                    .child(format!("·  {date}"))
            }))
            .children(review.score.map(|score| stars(palette, score).ml_auto()));
        let title = review.title.as_ref().map(|title| {
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.clone())
        });
        let Some(article) = review.article.filter(|_| self.kind == ReviewKind::Long) else {
            return card(palette)
                .child(header)
                .children(title)
                .when(!review.content.trim().is_empty(), |card| {
                    card.child(body(palette).child(SelectableText::new(
                        ("pgc-review-content", index),
                        review.content.trim().to_owned(),
                    )))
                })
                .into_any_element();
        };
        let (content, images) = preview(&review.content);
        let clipped = window.use_keyed_state(("pgc-review-clipped", index), cx, |_, _| Cell::new(false));
        let more = images || (!content.is_empty() && clipped.read(cx).get());
        let view = cx.entity_id();
        card_style(RowButton::new(("pgc-review-article", index)), palette)
            .items_stretch()
            .line_height(gpui_kit::relative(1.4))
            .cursor_pointer()
            .hover(move |card| card.bg(palette.hover_fill()))
            .focus_visible(move |card| card.border_color(rgb(palette.accent)))
            .on_click(move |_, window, cx| {
                window.dispatch_action(Box::new(OpenContentLink(article.url())), cx)
            })
            .child(header)
            .children(title)
            .when(!content.is_empty(), |card| {
                let text = StyledText::new(content.clone());
                let layout = text.layout().clone();
                card.child(
                    body(palette)
                        .line_clamp(3)
                        .text_ellipsis()
                        .overflow_hidden()
                        .child(text)
                        .on_prepaint(move |_, window, cx| {
                            if !images {
                                let truncated = layout.text() != content;
                                if clipped.read(cx).replace(truncated) != truncated {
                                    window.on_next_frame(move |_, cx| cx.notify(view));
                                }
                            }
                        }),
                )
            })
            .when(more, |card| {
                card.child(
                    flow()
                        .text_sm()
                        .text_color(rgb(palette.muted))
                        .when_some(review.likes, |row, likes| {
                            row.child(Icon::new(IconName::ThumbsUp).size_3())
                                .child(likes.to_string())
                        })
                        .when(images, |row| {
                            row.child(if review.likes.is_some() {
                                "· 含配图"
                            } else {
                                "含配图"
                            })
                        })
                        .child(
                            div()
                                .ml_auto()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_color(rgb(palette.accent))
                                .child("阅读全文")
                                .child(Icon::new(IconName::ChevronRight).size_3()),
                        ),
                )
            })
            .into_any_element()
    }
}

fn preview(content: &str) -> (String, bool) {
    let images = content.contains("[图片]");
    let text = content
        .replace("[图片]", "")
        .trim()
        .lines()
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join("\n");
    (text, images)
}

fn body(palette: Palette) -> Div {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::NORMAL)
        .line_height(gpui_kit::relative(1.7))
        .text_color(rgb(palette.ink).opacity(0.82))
}

fn flow() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn card(palette: Palette) -> Div {
    card_style(div(), palette)
}

fn card_style<E: Styled>(element: E, palette: Palette) -> E {
    element
        .flex()
        .flex_col()
        .min_w_0()
        .gap_2()
        .rounded_lg()
        .p_4()
        .bg(palette.surface_fill())
        .border_1()
        .border_color(palette.panel_border())
}

fn star_color(palette: Palette) -> gpui_kit::Rgba {
    rgb(if palette.is_dark() { 0xffce65 } else { 0xd8890b })
}

fn overall_rating(palette: Palette, rating: Rating) -> Div {
    let gold = star_color(palette);
    div()
        .flex()
        .items_center()
        .gap(px(7.))
        .text_color(rgb(palette.muted))
        .text_size(px(13.))
        .child(
            div()
                .relative()
                .flex_none()
                .w(px(24.))
                .h(px(20.))
                .child(
                    svg()
                        .path(ui::icons::RATING_STAR)
                        .size(px(20.))
                        .text_color(gold)
                        .with_transformation(Transformation::rotate(radians(-9_f32.to_radians()))),
                )
                .child(
                    svg()
                        .path(ui::icons::RATING_SPARKLE)
                        .absolute()
                        .right_0()
                        .top(-px(1.))
                        .size(px(8.))
                        .text_color(rgb(if palette.is_dark() { 0xfff1bb } else { 0xf5ab27 })),
                ),
        )
        .child(
            div()
                .font_family(if cfg!(target_os = "macos") {
                    ".AppleSystemUIFontRounded"
                } else {
                    ".SystemUIFont"
                })
                .text_size(px(17.))
                .text_color(if palette.is_dark() {
                    gold
                } else {
                    rgb(palette.warning.ink)
                })
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("{:.1}", rating.score)),
        )
        .children(rating.count.map(|count| format!("· {count} 人评价")))
}

fn stars(palette: Palette, score: ReviewScore) -> gpui_kit::Stateful<Div> {
    let gold = star_color(palette);
    div()
        .flex_none()
        .flex()
        .gap(px(2.))
        .id("review-stars")
        .role(Role::Image)
        .aria_label(format!("{} 星", score.stars()))
        .children(ReviewScore::ALL.into_iter().map(|star| {
            svg()
                .path(ui::icons::RATING_STAR)
                .size(px(16.))
                .text_color(if star <= score { gold } else { gold.opacity(0.22) })
        }))
}

#[cfg(test)]
mod tests {
    use super::{Pagination, Review, ReviewCursor, ReviewFeed, ReviewId, ReviewPage, preview};

    #[test]
    fn empty_or_duplicate_pages_pause_until_a_manual_append_adds_rows() {
        let mut feed = ReviewFeed::default();
        let page = |ids: &[u64], next: &str| ReviewPage {
            items: ids
                .iter()
                .map(|&id| Review {
                    id: ReviewId::new(id),
                    author_id: None,
                    author: String::new(),
                    avatar: None,
                    likes: None,
                    title: None,
                    content: String::new(),
                    date: None,
                    score: None,
                    article: None,
                })
                .collect(),
            next: Some(ReviewCursor(next.into())),
            total: None,
        };
        feed.append(page(&[1, 2], "a"));
        assert!(matches!(feed.pagination, Pagination::Automatic));
        for rows in [&[1, 2][..], &[]] {
            feed.append(page(rows, "b"));
            assert!(matches!(feed.pagination, Pagination::Manual));
            assert_eq!(feed.items.len(), 2);
            assert_eq!(feed.next, Some(ReviewCursor("b".into())));
        }
        feed.append(page(&[2, 3], "c"));
        assert_eq!(feed.items.len(), 3);
        assert!(matches!(feed.pagination, Pagination::Automatic));
    }

    #[test]
    fn preview_trims_paragraph_indents_and_separates_image_markers() {
        assert_eq!(preview("　 好看 "), ("好看".into(), false));
        assert_eq!(preview("　第一段\n\n  第二段 [图片]"), ("第一段\n\n第二段".into(), true));
        assert_eq!(preview("[图片]"), (String::new(), true));
    }
}
