mod actions;
mod finished;
mod panels;

use std::{
    cell::{Cell, OnceCell},
    collections::BTreeMap,
    num::{NonZeroU32, NonZeroU64},
    rc::Rc,
    time::Duration,
};

use app_core::{
    Application, RequestError, VideoCard, VideoDetail,
    links::{Bvid, SpaceLink, VideoId, VideoLink},
    video::{Tag, VideoTarget},
};
use chrono::{DateTime, Local};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, AvailableSpace, ClipboardItem, Context, Div, FocusHandle,
    FontWeight, Task, Window,
    component::{
        ActiveTheme, Disableable, Icon, WindowExt,
        button::{Button, ButtonVariants},
    },
    canvas, div, size,
    prelude::*,
    px, rgb,
};

use ui_core::{
    accounts::VideoIdentity,
    actions::OpenSpace,
    feed::platform_blocks,
    preferences::feed::{Filters, Scope},
    snapshot::Load,
    shortcuts::Shortcut,
};
use ui_kit::ui::{
    self,
    player::shell::{details_chevron, details_drawer, footer_action_row},
};

use super::{DetailView, OpenRelated, Playback, SearchText, join_metadata};
use actions::{ActionState, Change};
pub(super) use panels::PanelOrigin;
use panels::{Panel, PanelLayout};

pub(super) fn related_videos(
    api: &Application,
    bvid: &Bvid,
    identity: ui_core::feed::BrowseIdentity,
    filters: &Filters,
    local: &BTreeMap<NonZeroU64, String>,
) -> Result<Vec<VideoCard>, RequestError> {
    let blocked = platform_blocks(api)?;
    Ok(api
        .feeds()
        .related_cards(bvid, identity.cookie(api)?.as_ref())?
        .into_iter()
        .filter_map(|card| {
            let blocked = card
                .owner_id
                .is_some_and(|uid| blocked.contains(&uid) || local.contains_key(&uid));
            (!blocked && filters.allows(&card, Scope::Related))
                .then(|| card.preview())
                .flatten()
        })
        .collect())
}

const ONLINE_VIEWERS_REFRESH: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq, Eq)]
struct VideoActionLayout {
    inline: bool,
    compact: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActionLeading {
    Owner,
    Season,
    Instructor,
}

impl VideoActionLayout {
    const OWNER_INLINE_WIDTH: f32 = 680.;
    const SEASON_INLINE_WIDTH: f32 = 520.;
    const INSTRUCTOR_INLINE_WIDTH: f32 = 340.;
    const INLINE_EXPANDED_WIDTH: f32 = 820.;
    const STACKED_EXPANDED_WIDTH: f32 = 600.;

    fn new(logical_width: f32, leading: Option<ActionLeading>) -> Self {
        let inline = leading.is_some_and(|leading| {
            logical_width
                >= match leading {
                    ActionLeading::Owner => Self::OWNER_INLINE_WIDTH,
                    ActionLeading::Season => Self::SEASON_INLINE_WIDTH,
                    ActionLeading::Instructor => Self::INSTRUCTOR_INLINE_WIDTH,
                }
        });
        let expanded_width = if inline {
            Self::INLINE_EXPANDED_WIDTH
        } else {
            Self::STACKED_EXPANDED_WIDTH
        };
        Self {
            inline,
            compact: leading == Some(ActionLeading::Season) || logical_width < expanded_width,
        }
    }
}

fn video_metadata_text(
    published: Option<String>,
    views: Option<u64>,
    danmaku: Option<u64>,
    part: Option<String>,
) -> Option<String> {
    join_metadata([
        published,
        views.map(|count| format!("{} 播放", ui::abbreviated_count(count))),
        danmaku.map(|count| format!("{} 弹幕", ui::grouped_count(count))),
        part,
    ])
}

struct OnlineViewers {
    cid: NonZeroU64,
    total: Option<String>,
    _refresh: Task<()>,
}

#[derive(Default)]
pub(super) struct VideoTools {
    pub(super) load_secondary_content: bool,
    online_viewers: Option<OnlineViewers>,
    tags: Option<Load<Vec<Tag>>>,
    tags_expanded: bool,
    tags_request: Option<Task<()>>,
    panel: Option<Panel>,
    panel_origin: Option<PanelOrigin>,
    panel_focus: OnceCell<FocusHandle>,
    panel_close: OnceCell<FocusHandle>,
    action_buttons: OnceCell<ActionButtons>,
    fullscreen_buttons: OnceCell<ActionButtons>,
    action_layout: Rc<Cell<Option<PanelLayout>>>,
    panel_request: Option<Task<()>>,
    folder_create_request: Option<Task<()>>,
    panel_revision: usize,
    cover_request: Option<Task<()>>,
    copied_id: Option<&'static str>,
    copy_feedback: Option<Task<()>>,
    error: Option<String>,
    related: Option<Load<Vec<VideoCard>>>,
    related_request: Option<Task<()>>,
    finished_recommendations_warmed: bool,
    actions: ActionState,
}

impl VideoTools {
    pub(super) fn history_related(&self) -> Option<Vec<VideoCard>> {
        match &self.related {
            Some(Load::Ready(cards)) => Some(cards.clone()),
            _ => None,
        }
    }

    pub(super) fn set_history_related(&mut self, cards: Vec<VideoCard>) {
        self.related = Some(Load::Ready(cards));
    }

    pub(super) fn panel_open(&self) -> bool {
        self.panel.is_some()
    }

    pub(super) fn close_panel(&mut self) {
        self.panel_revision = self.panel_revision.wrapping_add(1);
        self.panel_request = None;
        self.tags_expanded = false;
        self.panel = None;
        self.panel_origin = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ActionSite {
    Video,
    Fullscreen,
}

struct ActionButtons {
    more: FocusHandle,
    details: FocusHandle,
    share: FocusHandle,
    like: FocusHandle,
    coin: FocusHandle,
    favorite: FocusHandle,
    folders: FocusHandle,
}

impl DetailView {
    fn action_buttons(&self, site: ActionSite, cx: &App) -> &ActionButtons {
        let buttons = match site {
            ActionSite::Video => &self.tools.action_buttons,
            ActionSite::Fullscreen => &self.tools.fullscreen_buttons,
        };
        buttons.get_or_init(|| ActionButtons {
            more: cx.focus_handle(),
            details: cx.focus_handle(),
            share: cx.focus_handle(),
            like: cx.focus_handle(),
            coin: cx.focus_handle(),
            favorite: cx.focus_handle(),
            folders: cx.focus_handle(),
        })
    }

    pub(super) fn shortcut_panel_origin(&self, window: &Window) -> PanelOrigin {
        let site = if self.is_player_fullscreen(window) {
            ActionSite::Fullscreen
        } else {
            ActionSite::Video
        };
        PanelOrigin::new(site)
    }

    fn video(&self) -> Option<&VideoDetail> {
        match &self.detail {
            Load::Ready(video) if self.playback_kind().is_online() => Some(&video.detail),
            _ => None,
        }
    }

    pub(super) fn owner_profile_available(&self) -> bool {
        self.video().and_then(|video| video.owner_id).is_some()
    }

    pub(super) fn open_owner_profile(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(mid) = self.video().and_then(|video| video.owner_id) else {
            return false;
        };
        window.dispatch_action(Box::new(OpenSpace(SpaceLink::home(mid))), cx);
        true
    }

    pub(super) fn owner_follow_shortcut_available(&self) -> bool {
        self.video()
            .and_then(|video| video.owner_id)
            .is_some_and(|owner| self.can_follow_owner(owner))
            && !self.owner_follow_pending()
    }

    pub(super) fn video_details_available(&self) -> bool {
        self.video().is_some()
    }

    pub(super) fn toggle_video_details(
        &mut self,
        origin: PanelOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(self.video_panel_at(ActionSite::Video), Some(Panel::Details)) {
            self.dismiss_video_panel(window, cx);
            false
        } else {
            self.show_video_panel(Panel::Details, Some(origin), window, cx);
            true
        }
    }

    fn video_target(&self) -> Option<VideoTarget> {
        if !self.playback_kind().supports_video_actions() {
            return None;
        }
        self.video()?.target()
    }

    pub(super) fn video_preview_byline(&self, logical_width: f32, cx: &Context<Self>) -> Option<Div> {
        if self.playback_kind() != super::PlaybackKind::Vod || !matches!(self.detail, Load::Loading) {
            return None;
        }
        let fill = cx.theme().skeleton;
        let layout = VideoActionLayout::new(logical_width, Some(ActionLeading::Owner));
        let owner = self.card.as_ref().filter(|card| !card.owner.is_empty()).map_or_else(
            || div().w_24().h_3().rounded_sm().bg(fill),
            |card| {
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(card.owner.clone())
            },
        );
        let byline = div()
            .h(px(32.))
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .child(div().size(px(28.)).flex_none().rounded_full().bg(fill))
            .child(owner);
        let actions = div()
            .flex()
            .h(px(32.))
            .items_center()
            .ml_auto()
            .gap_3()
            .children((0..3).map(|_| div().w_12().h_3().rounded_sm().bg(fill)));
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(footer_action_row(layout.inline).child(byline).child(actions))
                .child(
                    div()
                        .flex()
                        .h_5()
                        .items_center()
                        .child(div().w_40().h_2().rounded_sm().bg(fill)),
                ),
        )
    }

    pub(super) fn video_actions(
        &self,
        logical_width: f32,
        cx: &Context<Self>,
    ) -> Option<gpui_kit::Stateful<Div>> {
        let video = self.video()?;
        let site = ActionSite::Video;
        let action_buttons = self.action_buttons(site, cx);
        let details_open = matches!(self.video_panel_at(site), Some(Panel::Details));
        let (leading, kind) = match self.mode.season() {
            Some(season) => (
                self.season_byline(cx),
                if season.is_course() {
                    ActionLeading::Instructor
                } else {
                    ActionLeading::Season
                },
            ),
            None => (self.video_byline(video, cx), ActionLeading::Owner),
        };
        let layout = VideoActionLayout::new(logical_width, leading.as_ref().map(|_| kind));
        let details = Button::new("video-info")
            .ghost()
            .h(px(32.))
            .rounded(px(16.))
            .px_2()
            .text_sm()
            .label("详情")
            .accessibility_label(if details_open { "收起详情" } else { "详情" })
            .aria_expanded(details_open)
            .child(self.shortcut_hints.icon(
                Shortcut::VideoDetails,
                details_chevron(details_open),
                14.,
                cx,
            ))
            .track_focus(&action_buttons.details)
            .on_click(cx.listener(move |view, _, window, cx| {
                view.toggle_video_details(PanelOrigin::new(site), window, cx);
            }));
        let tools = button_row()
            .relative()
            .when(layout.inline, |row| row.flex_none().flex_nowrap())
            .children(
                self.reaction_buttons(site, layout.compact, cx)
                    .map(|reactions| reactions.when(layout.inline, |row| row.flex_none().flex_nowrap())),
            )
            .child(
                button_row()
                    .ml_auto()
                    .gap_1()
                    .when(layout.inline, |row| row.flex_none().flex_nowrap())
                    .children(self.dislike_button(cx))
                    .children(self.download_button(cx))
                    .child(self.video_share_button(video, cx))
                    .child(self.video_more_button(cx))
                    .child(details),
            );
        let buttons = footer_action_row(layout.inline)
            .children(leading.map(|lead| lead.when(layout.inline, |lead| lead.flex_1())))
            .child(tools);
        Some(self.video_panel_region(buttons, self.video_metadata(video), cx))
    }

    pub(super) fn video_feedback(&self) -> Option<Div> {
        let notices = [self.season_feedback(), self.tools.error.as_deref()];
        notices.iter().any(Option::is_some).then(|| {
            div().flex().flex_col().gap_1().children(
                notices
                    .into_iter()
                    .flatten()
                    .map(|notice| self.video_caption(notice).text_color(rgb(self.palette.danger.ink))),
            )
        })
    }

    fn video_metadata(&self, video: &VideoDetail) -> Option<Div> {
        let text = match self.mode.season() {
            Some(_) => self.season_caption(),
            None => {
                let published = video
                    .published_at
                    .and_then(|unix| i64::try_from(unix).ok())
                    .and_then(|unix| DateTime::from_timestamp(unix, 0))
                    .map(|date| date.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string());
                let part = self.interaction.active_title().map(str::to_owned).or_else(|| {
                    self.selected_part()
                        .filter(|_| video.parts().len() > 1)
                        .map(|part| format!("第 {part} P"))
                });
                let stats = video.stats.as_ref();
                video_metadata_text(
                    published,
                    stats.and_then(|stats| stats.views),
                    stats.and_then(|stats| stats.danmaku),
                    part,
                )
            }
        };
        let warning = video.warning.as_ref().map(|message| {
            let warning = self.palette.warning;
            div()
                .min_w_0()
                .max_w_full()
                .rounded_full()
                .px_2()
                .py_0p5()
                .text_xs()
                .line_height(gpui_kit::relative(1.4))
                .text_color(rgb(warning.ink))
                .bg(rgb(warning.tint).opacity(self.palette.interface_alpha()))
                .flex()
                .items_center()
                .gap_1()
                .child(video_icon("info-circle", 12.).flex_none())
                .child(div().min_w_0().child(message.clone()))
        });
        (text.is_some() || warning.is_some()).then(|| {
            button_row()
                .gap_y_1()
                .children(text.map(|text| self.video_caption(&text).min_w_0().max_w_full()))
                .children(warning)
        })
    }

    pub(super) fn video_owner_button(&self, role: &'static str, cx: &Context<Self>) -> Option<Button> {
        let video = self.video()?;
        (!video.owner.trim().is_empty()).then(|| {
            let mut author = Button::new("up-owner")
                .ghost()
                .min_w_0()
                .flex_shrink(1.)
                .overflow_hidden()
                .px_0()
                .h(px(32.))
                .rounded(px(16.))
                .accessibility_label(video.owner.clone())
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            self.shortcut_hints.icon(
                                Shortcut::OwnerProfile,
                                div()
                                    .size(px(28.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .overflow_hidden()
                                    .bg(self.palette.subtle_fill())
                                    .child(if let Some(url) = &video.owner_avatar {
                                        ui::avatar(self.tools.load_secondary_content.then_some(url))
                                            .into_any_element()
                                    } else {
                                        video_icon("user", 18.).into_any_element()
                                    }),
                                28.,
                                cx,
                            ),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(video.owner.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .whitespace_nowrap()
                                .rounded_full()
                                .bg(self.palette.subtle_fill())
                                .px_1p5()
                                .text_xs()
                                .text_color(rgb(self.palette.muted))
                                .child(role),
                        ),
                );
            if video.owner_id.is_some() {
                author = author.on_click(cx.listener(|view, _, window, cx| {
                    view.open_owner_profile(window, cx);
                }));
            }
            author
        })
    }

    fn video_byline(&self, video: &VideoDetail, cx: &Context<Self>) -> Option<Div> {
        let owner = self.video_owner_button("UP 主", cx);
        let follow = video.owner_id.filter(|&owner| self.can_follow_owner(owner)).map(|_| {
            let following = self.owner_following();
            let busy = self.owner_follow_pending();
            ui::chip(
                "follow-owner",
                if following { "已关注" } else { "关注" },
                following,
                self.palette,
            )
            .flex_none()
            .when(!following, |button| button.primary())
            .disabled(busy)
            .rounded(px(12.))
            .toggled(following)
            .on_click(cx.listener(|view, event, window, cx| {
                ui_kit::ui::player::input::focus_after_pointer(event, &view.focus, window, cx);
                view.toggle_owner_follow(window, cx);
            }))
        });
        (owner.is_some() || follow.is_some()).then(|| {
            div().flex().min_w_0().items_center().gap_1().children(owner).children(
                follow.map(|button| self.shortcut_hints.beside(Shortcut::ToggleOwnerFollow, button, cx)),
            )
        })
    }

    fn video_details(&self, video: &VideoDetail, cx: &Context<Self>) -> Div {
        let mut ids = div()
            .flex()
            .items_center()
            .gap_1()
            .ml_auto()
            .child(self.copy_video_button("copy-bv", video.bvid.as_str(), video.bvid.as_str(), cx));
        if let Some(aid) = video.aid() {
            ids = ids.child(self.copy_video_button("copy-av", "av", &format!("av{aid}"), cx));
        }
        let viewers = self
            .tools
            .online_viewers
            .as_ref()
            .and_then(|viewers| viewers.total.as_ref());
        let shares = video.stats.as_ref().and_then(|stats| stats.shares);
        let meta = viewers
            .map(|total| format!("{total} 人在看"))
            .into_iter()
            .chain(shares.map(|count| format!("分享 {}", ui::grouped_count(count))))
            .collect::<Vec<_>>()
            .join(" · ");
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .min_w_0()
                    .text_base()
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.playback_title()),
            )
            .children(self.season_metadata(cx))
            .child(self.description(video.description.trim(), cx))
            .when(!video.staff.is_empty(), |panel| {
                panel
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("联合投稿与制作人员"))
                    .child(button_row().children(video.staff.iter().enumerate().map(
                        |(index, staff)| {
                            let label = if staff.role.is_empty() {
                                staff.name.clone()
                            } else {
                                format!("{} · {}", staff.role, staff.name)
                            };
                            self.person(("staff", index), &label, staff.mid)
                        },
                    )))
            })
            .children(self.tools.tags.as_ref().map(|tags| {
                match tags {
                    Load::Loading => self.video_caption("正在读取标签…"),
                    Load::Failed(error) => {
                        button_row().child(self.video_caption(&error.to_string())).child(
                            self.video_button("retry-tags", "重试标签", false)
                                .on_click(cx.listener(|view, _, _, cx| view.load_video_tags(cx))),
                        )
                    }
                    Load::Ready(tags) => self.video_tags(tags, cx),
                }
            }))
            .child(
                button_row()
                    .border_t_1()
                    .border_color(self.palette.panel_border())
                    .when(self.is_anime(), |row| {
                        row.border_color(self.palette.panel_border().opacity(0.6))
                    })
                    .pt_2()
                    .children((!meta.is_empty()).then(|| self.video_caption(&meta)))
                    .child(ids),
            )
    }

    fn video_tags(&self, tags: &[Tag], cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let pills = tags.iter().map(|tag| {
            let name = tag.name.clone();
            ui::soft_pill(("video-tag", tag.id.get() as usize), format!("# {name}"), palette)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(SearchText(name.clone()))))
        });
        if !self.is_anime() || tags.is_empty() {
            return button_row().children(pills);
        }

        let view = cx.weak_entity();
        let toggle = move |hidden: usize| {
            let expanded = hidden == 0;
            let label = if expanded {
                "收起".into()
            } else {
                format!("+{hidden}")
            };
            let view = view.clone();
            ui::chip("anime-tags-toggle", label, true, palette)
                .rounded_full()
                .h(px(26.))
                .aria_expanded(expanded)
                .accessibility_label(if expanded {
                    "收起标签".into()
                } else {
                    format!("展开其余 {hidden} 个标签")
                })
                .child(details_chevron(expanded))
                .on_click(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| {
                        view.tools.tags_expanded = !expanded;
                        cx.notify();
                    });
                })
        };
        if self.tools.tags_expanded {
            return button_row().children(pills).child(toggle(0));
        }

        let total = tags.len();
        let pills = pills.take(10).map(IntoElement::into_any_element).collect::<Vec<_>>();
        div().w_full().overflow_hidden().child(
            canvas(
                move |bounds, window, cx| {
                    let available = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
                    let gap = window.rem_size() * 0.5;
                    let mut row = Vec::new();
                    let mut origin = bounds.origin;
                    for mut pill in pills {
                        let width = pill.layout_as_root(available, window, cx).width;
                        if origin.x + width > bounds.right() {
                            break;
                        }
                        row.push((origin, pill));
                        origin.x += width + gap;
                    }
                    while row.len() < total {
                        let mut more = toggle(total - row.len()).into_any_element();
                        let width = more.layout_as_root(available, window, cx).width;
                        if origin.x + width > bounds.right()
                            && let Some((previous_origin, _)) = row.pop()
                        {
                            origin = previous_origin;
                            continue;
                        }
                        row.push((origin, more));
                        break;
                    }
                    for (origin, element) in &mut row {
                        element.prepaint_at(*origin, window, cx);
                    }
                    row
                },
                |_, row, window, cx| {
                    for (_, mut element) in row {
                        element.paint(window, cx);
                    }
                },
            )
            .w_full()
            .h(px(26.)),
        )
    }

    pub(super) fn browse_context_changed(&mut self, cx: &mut Context<Self>) {
        self.watched_context_changed(cx);
        self.next_episode = None;
        let recommendations = ui_core::feed::BrowseIdentity::recommendations(cx);
        let playback = ui_core::feed::BrowseIdentity::playback(cx);
        if self.recommendations != recommendations {
            self.recommendations = recommendations;
            self.episode_queue.cancel_related();
            self.reset_related_videos();
        }
        if self.metadata_identity != playback {
            self.metadata_identity = playback;
            self.tools.online_viewers = None;
            self.tools.tags = None;
            self.tools.tags_request = None;
            if matches!(self.tools.panel, Some(Panel::Details)) {
                self.load_video_tags(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn sync_online_viewers(&mut self, visible: bool, cx: &mut Context<Self>) {
        let selection = match &self.detail {
            Load::Ready(video)
                if visible
                    && matches!(self.tools.panel, Some(Panel::Details))
                    && self.playback_kind().is_online() =>
            {
                self.interaction
                    .active_cid()
                    .or_else(|| video.start.as_ref().ok().map(|start| start.cid))
                    .map(|cid| (&video.detail.bvid, cid))
            }
            _ => None,
        };
        let Some((bvid, cid)) = selection else {
            self.tools.online_viewers = None;
            return;
        };
        let identity = ui_core::feed::BrowseIdentity::playback(cx);
        if self
            .tools
            .online_viewers
            .as_ref()
            .is_some_and(|viewers| viewers.cid == cid)
        {
            return;
        }

        let bvid = bvid.clone();
        let api = self.api.clone();
        self.tools.online_viewers = Some(OnlineViewers {
            cid,
            total: None,
            _refresh: cx.spawn(async move |view, cx| {
                let executor = cx.background_executor().clone();
                loop {
                    let request_bvid = bvid.clone();
                    let api = api.clone();
                    let result = executor
                        .spawn(async move {
                            api.video_actions().video_online_total(
                                &request_bvid,
                                cid,
                                identity.cookie(&api)?.as_ref(),
                            )
                        })
                        .await;
                    match result {
                        Ok(total) => {
                            if view
                                .update(cx, |view, cx| {
                                    if let Some(viewers) = &mut view.tools.online_viewers
                                        && viewers.total.as_ref() != Some(&total)
                                    {
                                        viewers.total = Some(total);
                                        cx.notify();
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(error) => {
                            let reason = match error {
                                RequestError::Retryable(_) => "请求失败",
                                RequestError::InvalidResponse(_) => "响应格式有误",
                                RequestError::Unavailable(_) | RequestError::PlaybackRestricted(_) => {
                                    "服务不可用"
                                }
                                RequestError::SignIn(_) => "需要登录",
                            };
                            eprintln!("读取 {bvid}（CID {cid}）的在看人数失败。{reason}。");
                        }
                    }
                    executor.timer(ONLINE_VIEWERS_REFRESH).await;
                }
            }),
        });
    }

    fn load_video_tags(&mut self, cx: &mut Context<Self>) {
        let Some(bvid) = self.video().map(|video| video.bvid.clone()) else {
            return;
        };
        self.tools.tags_expanded = false;
        self.tools.tags = Some(Load::Loading);
        let api = self.api.clone();
        let identity = ui_core::feed::BrowseIdentity::playback(cx);
        self.tools.tags_request = Some(cx.spawn(async move |view, cx| {
            let tags =
                cx.background_executor()
                    .spawn(async move {
                        api.video_actions().video_tags(&bvid, identity.cookie(&api)?.as_ref())
                    })
                    .await;
            let _ = view.update(cx, |view, cx| {
                view.tools.tags = Some(tags.into());
                view.tools.tags_request = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn person(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        label: &str,
        mid: Option<NonZeroU64>,
    ) -> Button {
        let person = self.video_button(id, label, false);
        match mid {
            Some(mid) => person.on_click(move |_, window, cx| {
                window.dispatch_action(Box::new(OpenSpace(SpaceLink::home(mid))), cx);
            }),
            None => person.tab_stop(false).cursor_default(),
        }
    }

    fn copy_video_button(
        &self,
        id: &'static str,
        label: &str,
        value: &str,
        cx: &Context<Self>,
    ) -> Button {
        let copied = self.tools.copied_id == Some(id);
        let value = value.to_owned();
        Button::new(id)
            .ghost()
            .h(px(26.))
            .px_1p5()
            .text_xs()
            .font_family(cx.theme().mono_font_family.clone())
            .text_color(rgb(if copied {
                self.palette.accent
            } else {
                self.palette.meta
            }))
            .tooltip(format!("复制 {value}"))
            .accessibility_label(format!("复制 {value}"))
            .child(if copied {
                ui_kit::ui::feedback::COPIED_LABEL.to_owned()
            } else {
                label.to_owned()
            })
            .when(!copied, |button| button.child(video_icon("copy", 13.)))
            .on_click(cx.listener(move |view, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                view.tools.copied_id = Some(id);
                view.tools.copy_feedback = Some(cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(Duration::from_millis(950)).await;
                    let _ = view.update(cx, |view, cx| {
                        view.tools.copied_id = None;
                        view.tools.copy_feedback = None;
                        cx.notify();
                    });
                }));
                cx.notify();
            }))
    }

    pub(super) fn copy_video_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.player_hint(ui_kit::ui::feedback::COPIED_LABEL, window, cx);
    }

    fn save_video_cover(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.tools.cover_request.is_some() {
            return;
        }
        let Some(video) = self.video() else { return };
        let Some(cover) = video.cover.clone() else {
            return;
        };
        let name = format!("{}-封面.png", video.bvid);
        let directory = dirs::picture_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir);
        let prompt = cx.prompt_for_new_path(&directory, Some(&name));
        let api = self.api.clone();
        self.tools.error = None;
        self.tools.cover_request = Some(cx.spawn_in(window, async move |view, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(path))) => Some(
                    cx.background_executor()
                        .spawn(async move {
                            if !path
                                .extension()
                                .and_then(|value| value.to_str())
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                            {
                                return Err("文件名需以 .png 结尾。".into());
                            }
                            let bytes = api
                                .catalog()
                                .original_cover(&cover)
                                .map_err(|error| error.to_string())?;
                            let image =
                                image::load_from_memory(&bytes).map_err(|error| error.to_string())?;
                            let directory = path.parent().ok_or("找不到保存目录。")?;
                            let mut file = tempfile::NamedTempFile::new_in(directory)
                                .map_err(|error| error.to_string())?;
                            image
                                .write_to(file.as_file_mut(), image::ImageFormat::Png)
                                .map_err(|error| error.to_string())?;
                            file.persist(&path).map_err(|error| error.to_string())?;
                            Ok::<_, String>(format!("封面已保存到 {}", path.display()))
                        })
                        .await,
                ),
                Ok(Ok(None)) => None,
                _ => Some(Err("无法打开保存封面对话框。".into())),
            };
            let _ = view.update_in(cx, |view, window, cx| {
                view.tools.cover_request = None;
                match result {
                    Some(Ok(message)) => window.push_notification(message, cx),
                    Some(Err(error)) => view.tools.error = Some(format!("保存封面失败。{error}")),
                    None => {}
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn share_link(
        &self,
        part: Option<NonZeroU32>,
        start: Option<Duration>,
    ) -> Option<VideoLink> {
        Some(VideoLink {
            id: VideoId::Bv(self.video()?.bvid.clone()),
            part,
            start,
        })
    }

    pub(super) fn time_link(&self) -> Option<VideoLink> {
        self.share_position()
            .and_then(|position| self.share_link(self.selected_part(), Some(position)))
    }

    pub(super) fn copy_time_link(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(link) = self.time_link() else {
            return false;
        };
        self.copy_video_text(link.to_url().to_string(), window, cx);
        true
    }

    pub(super) fn share_position(&self) -> Option<Duration> {
        match &self.playback {
            Playback::Active { status, .. } if !self.video()?.interactive => status.confirmed_position,
            _ => None,
        }
    }

    fn video_button(&self, id: impl Into<gpui_kit::ElementId>, label: &str, selected: bool) -> Button {
        ui::button(id, label, selected)
    }

    pub(super) fn tool_button(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        icon: &'static str,
        label: &str,
        selected: bool,
    ) -> Button {
        Button::new(id)
            .ghost()
            .rounded(px(16.))
            .h(px(32.))
            .flex_none()
            .icon(video_icon(icon, 18.))
            .tooltip(label.to_owned())
            .accessibility_label(label.to_owned())
            .when(selected, |button| {
                button
                    .bg(self.palette.selection_fill())
                    .text_color(rgb(self.palette.selection_ink()))
            })
    }

    fn video_caption(&self, text: &str) -> Div {
        ui::caption(self.palette)
            .text_sm()
            .font_features(ui::tabular_numbers())
            .text_color(rgb(self.palette.meta))
            .child(text.to_owned())
    }

    fn panel_box(&self) -> Div {
        details_drawer(self.palette).gap_3().rounded_lg()
    }
}

fn fade_in<E: IntoElement + Styled + 'static>(
    element: E,
    id: (&'static str, usize),
    duration: Duration,
) -> AnyElement {
    if duration.is_zero() {
        return element.into_any_element();
    }
    element
        .with_animation(
            id,
            Animation::new(duration).with_easing(gpui_kit::base::animation::ease_out_cubic),
            |element, opacity| element.opacity(opacity),
        )
        .into_any_element()
}

fn button_row() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn video_icon(name: &str, size: f32) -> Icon {
    Icon::empty().path(format!("iconoir/{name}.svg")).size(px(size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_actions_share_the_byline_only_at_inline_width() {
        for (width, byline, inline, compact) in [
            (599.5, true, false, true),
            (600., true, false, false),
            (679.9, true, false, false),
            (680., true, true, true),
            (819.9, true, true, true),
            (820., true, true, false),
            (680., false, false, false),
        ] {
            assert_eq!(
                VideoActionLayout::new(width, byline.then_some(ActionLeading::Owner)),
                VideoActionLayout { inline, compact }
            );
        }
    }

    #[test]
    fn season_actions_fit_inline_earlier_without_expanding_reactions() {
        let season = Some(ActionLeading::Season);
        assert!(!VideoActionLayout::new(519., season).inline);
        assert!(VideoActionLayout::new(520., season).inline);
        assert!(VideoActionLayout::new(900., season).compact);
        let instructor = Some(ActionLeading::Instructor);
        assert!(!VideoActionLayout::new(339., instructor).inline);
        assert!(VideoActionLayout::new(340., instructor).inline);
    }

    #[test]
    fn video_metadata_groups_numbers_and_joins_only_present_fields() {
        assert_eq!(
            video_metadata_text(
                Some("2026-12-09 12:41".into()),
                Some(583_000),
                Some(1259),
                Some("第 2 P".into())
            )
            .as_deref(),
            Some("2026-12-09 12:41 · 58.3万 播放 · 1,259 弹幕 · 第 2 P"),
        );
        assert_eq!(
            video_metadata_text(None, None, Some(0), Some("分支 B".into())).as_deref(),
            Some("0 弹幕 · 分支 B")
        );
        assert_eq!(video_metadata_text(None, None, None, Some("  ".into())), None);
    }
}
