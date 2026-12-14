mod connections;
mod feed;
mod render;

use std::{collections::BTreeSet, num::NonZeroU64};

use gpui_kit::{
    AppContext, Context, Entity, EventEmitter, ScrollHandle, Subscription, Task, Window,
    base::input::{InputEvent, InputState},
    component::WindowExt,
};

use app_core::{
    RequestError,
    history::BlockedAuthor,
    space::{
        SpaceClient,
        relations::{
            FollowGroup, FollowOrder, GroupId, RelationEdit, RelationList, RelationPage, Relationship,
            RelationshipChange, ReportContent, ReportReason,
        },
    },
};

use ui_core::snapshot::Read;
use ui_core::services::LocalHistory;
use ui_kit::ui::Palette;

use connections::Connections;
use feed::{FeedLoad, RelationFeed};
use crate::user_card::{UserCardGrid, UserSelection};

pub enum RelationsEvent {
    OpenSpace(NonZeroU64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OwnRelationsTab {
    #[default]
    Following,
    Fans,
}

impl From<OwnRelationsTab> for Panel {
    fn from(tab: OwnRelationsTab) -> Self {
        match tab {
            OwnRelationsTab::Following => Self::Following,
            OwnRelationsTab::Fans => Self::Fans,
        }
    }
}

enum Presentation {
    Profile,
    Connections(ScrollHandle),
    Blacklist,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Following,
    Fans,
    Mutual,
    Blacklist,
    Hidden,
}

#[derive(Clone, PartialEq, Eq)]
enum Following {
    All,
    Group(GroupId),
    Quiet,
    Search(String),
}

struct Listing {
    page: NonZeroU64,
    data: Read<RelationPage>,
}

struct Status {
    relationship: Relationship,
    followed_by: Result<bool, RequestError>,
}

enum Editor {
    GroupName(Option<GroupId>),
    Assign {
        uid: NonZeroU64,
        name: String,
        choices: Read<BTreeSet<GroupId>>,
    },
    Report {
        content: BTreeSet<ReportContent>,
        reason: Option<ReportReason>,
    },
    Confirm {
        action: &'static str,
        subject: String,
        change: RelationEdit,
    },
    FollowTime,
}

pub struct RelationsView {
    uid: NonZeroU64,
    viewer: Option<NonZeroU64>,
    name: String,
    counts: (Option<u64>, Option<u64>),
    palette: Palette,
    panel: Option<Panel>,
    presentation: Presentation,
    following: Following,
    connections: Connections,
    order: FollowOrder,
    listing: Option<Listing>,
    feed: Option<RelationFeed>,
    user_grid: Option<UserCardGrid>,
    selection: UserSelection,
    status: Read<Status>,
    groups: Read<Vec<FollowGroup>>,
    hidden: Result<Vec<BlockedAuthor>, String>,
    managing_groups: bool,
    editor: Option<Editor>,
    notice: Option<String>,
    search_input: Entity<InputState>,
    name_input: Entity<InputState>,
    _input_events: [Subscription; 2],
    count_request: Option<Task<()>>,
    confirmation_request: Option<Task<()>>,
    editing: bool,
    batch_size: Option<usize>,
}

impl EventEmitter<RelationsEvent> for RelationsView {}

impl EventEmitter<OwnRelationsTab> for RelationsView {}

impl RelationsView {
    pub fn new(
        uid: NonZeroU64,
        viewer: Option<NonZeroU64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索我的关注"));
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("关注分组名称"));
        let search = cx.subscribe(&search_input, |view, _, event, cx| match event {
            InputEvent::PressEnter { .. } => view.search_following(cx),
            InputEvent::Change
                if matches!(view.presentation, Presentation::Connections(_))
                    && matches!(view.following, Following::Search(_))
                    && view.search_input.read(cx).value().is_empty() =>
            {
                view.search_following(cx);
            }
            _ => {}
        });
        let name = cx.subscribe_in(&name_input, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.save_group_name(window, cx);
            }
        });
        Self {
            uid,
            viewer,
            name: format!("UID {uid}"),
            counts: (None, None),
            palette: Palette::LIGHT,
            panel: None,
            presentation: Presentation::Profile,
            following: Following::All,
            connections: Connections::default(),
            order: FollowOrder::Recent,
            listing: None,
            feed: None,
            user_grid: None,
            selection: UserSelection::default(),
            status: Read::Idle,
            groups: Read::Idle,
            hidden: Self::read_hidden(cx),
            managing_groups: false,
            editor: None,
            notice: None,
            search_input,
            name_input,
            _input_events: [search, name],
            count_request: None,
            confirmation_request: None,
            editing: false,
            batch_size: None,
        }
    }

    pub fn for_blacklist(uid: NonZeroU64, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new(uid, Some(uid), window, cx);
        view.presentation = Presentation::Blacklist;
        view.panel = Some(Panel::Blacklist);
        view.load_page(NonZeroU64::MIN, cx);
        view
    }

    pub fn for_connections(
        uid: NonZeroU64,
        tab: OwnRelationsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new(uid, Some(uid), window, cx);
        view.presentation = Presentation::Connections(ScrollHandle::new());
        view.panel = Some(tab.into());
        view
    }

    pub fn own_tab(&self) -> Option<OwnRelationsTab> {
        match self.panel {
            Some(Panel::Following) => Some(OwnRelationsTab::Following),
            Some(Panel::Fans) => Some(OwnRelationsTab::Fans),
            _ => None,
        }
    }

    pub fn select_own_tab(&mut self, tab: OwnRelationsTab, cx: &mut Context<Self>) {
        let panel = tab.into();
        if self.panel != Some(panel) {
            self.set_panel(Some(panel), cx);
        }
    }

    pub fn set_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        if self.palette != palette {
            self.palette = palette;
            cx.notify();
        }
    }

    pub fn set_user_card_layout(
        &mut self,
        width: f32,
        palette: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.set_palette(palette, cx);
        let grid = UserCardGrid::new(width, window);
        if self.user_grid != Some(grid) {
            self.user_grid = Some(grid);
            cx.notify();
        }
    }

    pub fn set_counts(
        &mut self,
        following: Option<u64>,
        followers: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self.counts != (following, followers) {
            self.counts = (following, followers);
            cx.notify();
        }
    }

    pub fn set_name(&mut self, name: &str, cx: &mut Context<Self>) {
        if !name.trim().is_empty() && self.name != name {
            self.name = name.into();
            cx.notify();
        }
    }

    pub fn activate(&mut self, cx: &mut Context<Self>) {
        self.hidden = Self::read_hidden(cx);
        if !self.editing {
            if !matches!(self.status, Read::Loading { .. }) {
                self.load_status(cx);
            }
            if self.count_request.is_none()
                && (self.counts != (None, None)
                    || matches!(self.presentation, Presentation::Connections(_)))
            {
                self.load_counts(cx);
            }
            if !matches!(self.groups, Read::Loading { .. })
                && (self.panel == Some(Panel::Following)
                    || matches!(self.presentation, Presentation::Connections(_)))
                && self.is_own()
            {
                self.load_groups(cx);
            }
            let loading_feed = self
                .feed
                .as_ref()
                .is_some_and(|feed| matches!(feed.load, FeedLoad::Loading { .. }));
            if !loading_feed
                && self
                    .listing
                    .as_ref()
                    .is_none_or(|list| !matches!(list.data, Read::Loading { .. }))
            {
                self.load_page(self.current_page(), cx);
            }
        }
        cx.notify();
    }

    fn is_own(&self) -> bool {
        self.viewer == Some(self.uid)
    }

    fn read_hidden(cx: &Context<Self>) -> Result<Vec<BlockedAuthor>, String> {
        cx.global::<LocalHistory>()
            .store()
            .and_then(|store| store.blocked_authors().map_err(|error| error.to_string()))
    }

    fn has_hidden(&self, uid: NonZeroU64) -> bool {
        self.hidden
            .as_ref()
            .is_ok_and(|users| users.iter().any(|user| user.uid == uid))
    }

    fn set_hidden(
        &mut self,
        uid: NonZeroU64,
        name: &str,
        hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = cx.global::<LocalHistory>().store().and_then(|store| {
            let result = if hidden {
                store.block_author(uid, name)
            } else {
                store.unblock_author(uid)
            };
            result.map_err(|error| error.to_string())
        });
        self.notice = match result {
            Ok(()) => {
                self.hidden = Self::read_hidden(cx);
                if hidden {
                    window.push_notification(format!("已在本地屏蔽 {name}"), cx);
                }
                None
            }
            Err(error) => Some(error),
        };
        cx.notify();
    }

    fn select_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        if self.editing {
            return;
        }
        self.set_panel((self.panel != Some(panel)).then_some(panel), cx);
    }

    fn set_panel(&mut self, panel: Option<Panel>, cx: &mut Context<Self>) {
        self.reset_scroll();
        self.selection.clear();
        self.connections.clear_menu();
        self.notice = None;
        self.close_editor(cx);
        self.listing = None;
        self.feed = None;
        self.panel = panel;
        if let Some(panel) = panel {
            if panel == Panel::Following && self.is_own() && matches!(self.groups, Read::Idle) {
                self.load_groups(cx);
            }
            if panel == Panel::Hidden {
                self.hidden = Self::read_hidden(cx);
            }
            self.load_page(NonZeroU64::MIN, cx);
        }
        cx.notify();
    }

    fn load_status(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.viewer.filter(|owner| *owner != self.uid) else {
            return;
        };
        let target = self.uid;
        let task = self.request(
            cx,
            move |client| {
                Ok(Status {
                    relationship: client.relationship(owner, target)?,
                    followed_by: client.followed_by(owner, target),
                })
            },
            |view, result, cx| {
                view.status = result.into();
                cx.notify();
            },
        );
        self.status = Read::Loading { _task: task };
        cx.notify();
    }

    fn load_counts(&mut self, cx: &mut Context<Self>) {
        let uid = self.uid;
        self.count_request = Some(self.request(
            cx,
            move |client| client.relationship_counts(uid),
            |view, result, cx| {
                view.count_request = None;
                if let Ok((following, followers)) = result {
                    view.set_counts(Some(following), Some(followers), cx);
                }
            },
        ));
    }

    fn load_groups(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.viewer else { return };
        let task = self.request(
            cx,
            move |client| client.follow_groups(owner),
            |view, result, cx| {
                view.groups = result.into();
                cx.notify();
            },
        );
        self.groups = Read::Loading { _task: task };
        cx.notify();
    }

    fn current_page(&self) -> NonZeroU64 {
        self.listing.as_ref().map_or(NonZeroU64::MIN, |list| list.page)
    }

    fn reset_scroll(&self) {
        if let Presentation::Connections(scroll) = &self.presentation {
            scroll.set_offset(Default::default());
        }
    }

    fn relation_list(&self) -> Option<RelationList> {
        Some(match self.panel? {
            Panel::Following => match &self.following {
                Following::All => RelationList::Following { uid: self.uid, order: self.order },
                Following::Group(group) => {
                    RelationList::Group { owner: self.uid, group: *group, order: self.order }
                }
                Following::Quiet => RelationList::QuietFollowing(self.uid),
                Following::Search(name) => {
                    RelationList::SearchFollowing { owner: self.uid, name: name.clone() }
                }
            },
            Panel::Fans if self.connections.mutual_only => RelationList::MutualFans(self.uid),
            Panel::Fans => RelationList::Fans(self.uid),
            Panel::Mutual => RelationList::Mutual(self.uid),
            Panel::Blacklist => RelationList::Blacklist,
            Panel::Hidden => return None,
        })
    }

    fn load_page(&mut self, page: NonZeroU64, cx: &mut Context<Self>) {
        if !matches!(self.presentation, Presentation::Profile) {
            self.refresh_relation_feed(cx);
            return;
        }
        let Some(list) = self.relation_list() else {
            return;
        };
        let task = self.request(
            cx,
            move |client| client.relation_list(&list, page),
            |view, result, cx| {
                if let Some(list) = &mut view.listing {
                    list.data = result.into();
                }
                cx.notify();
            },
        );
        self.listing = Some(Listing { page, data: Read::Loading { _task: task } });
        cx.notify();
    }

    fn set_following(&mut self, filter: Following, cx: &mut Context<Self>) {
        if !self.editing {
            self.following = filter;
            self.managing_groups = false;
            self.go_to_page(NonZeroU64::MIN, cx);
        }
    }

    fn search_following(&mut self, cx: &mut Context<Self>) {
        if self.is_own() && self.panel == Some(Panel::Following) {
            let name = self.search_input.read(cx).value().trim().to_string();
            let filter = if name.is_empty() {
                Following::All
            } else {
                Following::Search(name)
            };
            self.set_following(filter, cx);
        }
    }

    fn change_order(&mut self, order: FollowOrder, cx: &mut Context<Self>) {
        if !self.editing && self.order != order {
            self.order = order;
            self.go_to_page(NonZeroU64::MIN, cx);
        }
    }

    fn go_to_page(&mut self, page: NonZeroU64, cx: &mut Context<Self>) {
        self.reset_scroll();
        self.selection.clear();
        self.connections.clear_menu();
        self.feed = None;
        self.notice = None;
        self.close_editor(cx);
        self.load_page(page, cx);
    }

    fn toggle_group_management(&mut self, cx: &mut Context<Self>) {
        self.close_editor(cx);
        self.managing_groups = !self.managing_groups;
        if self.managing_groups {
            self.reset_scroll();
        }
    }

    fn edit_name(
        &mut self,
        group: Option<GroupId>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_editor(Editor::GroupName(group), cx);
        self.name_input.update(cx, |input, cx| {
            input.set_value(name.to_string(), window, cx);
            input.focus(window, cx);
        });
    }

    fn save_group_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Editor::GroupName(group)) = &self.editor {
            let name = self.name_input.read(cx).value().to_string();
            let edit = match group {
                Some(id) => RelationEdit::RenameGroup(*id, name),
                None => RelationEdit::CreateGroup(name),
            };
            self.run_edit(edit, window, cx);
        }
    }

    fn open_assignment(&mut self, uid: NonZeroU64, name: String, cx: &mut Context<Self>) {
        let Some(owner) = self.viewer else { return };
        if matches!(self.groups, Read::Idle) {
            self.load_groups(cx);
        }
        let task = self.request(
            cx,
            move |client| {
                let relation = client.relationship(owner, uid)?;
                if !relation.follows() {
                    return Err(RequestError::Unavailable("请先关注此用户。".into()));
                }
                Ok(relation.groups().iter().copied().filter(|id| id.is_custom()).collect())
            },
            |view, result, cx| {
                if let Some(Editor::Assign { choices, .. }) = &mut view.editor {
                    *choices = result.into();
                }
                cx.notify();
            },
        );
        self.open_editor(Editor::Assign { uid, name, choices: Read::Loading { _task: task } }, cx);
    }

    fn open_editor(&mut self, editor: Editor, cx: &mut Context<Self>) {
        self.editor = Some(editor);
        self.notice = None;
        cx.notify();
    }

    fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        cx.notify();
    }

    fn change_relationship(
        &mut self,
        action: &'static str,
        change: RelationshipChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let edit = RelationEdit::Relationship(self.uid, change);
        match change {
            RelationshipChange::Block | RelationshipChange::RemoveFan => self
                .open_editor(Editor::Confirm { action, subject: self.name.clone(), change: edit }, cx),
            _ => self.run_edit(edit, window, cx),
        }
    }

    fn run_edit(&mut self, edit: RelationEdit, window: &mut Window, cx: &mut Context<Self>) {
        let Some(owner) = self.viewer else { return };
        if self.editing {
            return;
        }
        let deleted_current_group = matches!(
            (&edit, &self.following),
            (RelationEdit::DeleteGroup(deleted), Following::Group(current)) if deleted == current
        );
        let report = matches!(edit, RelationEdit::Report { .. });
        let creating_connection_group = matches!(edit, RelationEdit::CreateGroup(_))
            && matches!(self.presentation, Presentation::Connections(_));
        let refresh_counts = matches!(edit, RelationEdit::Relationship(..));
        let changes_blocks = matches!(
            edit,
            RelationEdit::Relationship(_, RelationshipChange::Block | RelationshipChange::Unblock)
        );
        let blocked = matches!(edit, RelationEdit::Relationship(_, RelationshipChange::Block)).then(
            || match &self.editor {
                Some(Editor::Confirm { subject, .. }) => subject.clone(),
                _ => self.name.clone(),
            },
        );
        let window = window.window_handle();
        self.notice = None;
        self.editing = true;
        self.request(
            cx,
            move |client| client.edit_relations(owner, edit),
            move |view, result, cx| {
                view.editing = false;
                match result {
                    Ok(()) => {
                        view.close_editor(cx);
                        if changes_blocks {
                            cx.set_global(ui_core::feed::PlatformBlocksChanged);
                        }
                        if creating_connection_group {
                            view.load_groups(cx);
                            view.submit_due_unfollows(cx);
                            return;
                        }
                        let receipt = if report {
                            Some("已提交举报".into())
                        } else {
                            blocked.map(|name| format!("已在哔哩哔哩拉黑 {name}"))
                        };
                        if let Some(receipt) = receipt {
                            let _ = window.update(cx, |_, window, cx| {
                                window.push_notification(receipt, cx);
                            });
                        }
                        if !report {
                            if matches!(view.presentation, Presentation::Profile) {
                                view.load_status(cx);
                                if refresh_counts {
                                    view.load_counts(cx);
                                }
                            }
                            if !matches!(view.groups, Read::Idle) {
                                view.load_groups(cx);
                            }
                            let page = if deleted_current_group {
                                view.following = Following::All;
                                NonZeroU64::MIN
                            } else {
                                view.current_page()
                            };
                            view.load_page(page, cx);
                        }
                    }
                    Err(error) => view.notice = Some(error.to_string()),
                }
                view.submit_due_unfollows(cx);
                cx.notify();
            },
        )
        .detach();
        cx.notify();
    }

    fn request<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        run: impl FnOnce(SpaceClient) -> Result<T, RequestError> + Send + 'static,
        finish: impl FnOnce(&mut Self, Result<T, RequestError>, &mut Context<Self>) + 'static,
    ) -> Task<()> {
        let api = ui_core::services::application(cx);
        let viewer = self.viewer;
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let client = api.space_client()?;
                    if client.uid() != viewer {
                        return Err(RequestError::Unavailable(
                            "主账号已切换，请重新打开用户主页。".into(),
                        ));
                    }
                    run(client)
                })
                .await;
            let _ = view.update(cx, |view, cx| finish(view, result, cx));
        })
    }
}
