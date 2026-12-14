use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU64,
    time::{Duration, Instant},
};

use app_core::space::relations::{ConnectionEdit, FollowState, GroupId, RelationUser, RelationshipChange};
use gpui_kit::{Context, Window};
use ui_kit::ui::{self, ConfirmAction};

use super::{
    Following, Panel, Presentation, RelationsView,
    feed::{FeedLoad, FeedRequest, UnfollowedCard},
};

const UNFOLLOW_GRACE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Connections {
    pub(super) mutual_only: bool,
    pub(super) menu: Option<NonZeroU64>,
    staged_unfollows: BTreeMap<NonZeroU64, Instant>,
    refresh_after_menu: bool,
}

impl Connections {
    pub(super) fn clear_menu(&mut self) {
        self.menu = None;
        self.refresh_after_menu = false;
    }

    pub(super) fn staged(&self, uid: NonZeroU64) -> Option<bool> {
        self.staged_unfollows
            .get(&uid)
            .map(|deadline| Instant::now() >= *deadline)
    }
}

impl RelationsView {
    pub fn can_refresh_connections(&self) -> bool {
        !self.editing
    }

    pub fn refreshing_connections(&self) -> bool {
        self.feed.as_ref().is_some_and(|feed| {
            matches!(feed.load, FeedLoad::Loading { request: FeedRequest::Refresh(_), .. })
        })
    }

    pub fn refresh_connections(&mut self, cx: &mut Context<Self>) {
        if !self.can_refresh_connections()
            || self.refreshing_connections()
            || self.confirmation_request.is_some()
        {
            return;
        }
        self.notice = None;
        self.load_counts(cx);
        self.load_groups(cx);
        self.refresh_relation_feed(cx);
    }

    pub(super) fn set_mutual_filter(&mut self, mutual: bool, cx: &mut Context<Self>) {
        if !self.editing && self.connections.mutual_only != mutual {
            self.connections.mutual_only = mutual;
            self.go_to_page(NonZeroU64::MIN, cx);
        }
    }

    pub(super) fn set_connection_menu(&mut self, menu: Option<NonZeroU64>, cx: &mut Context<Self>) {
        if self.connections.menu == menu {
            return;
        }
        self.close_editor(cx);
        self.connections.menu = menu;
        if menu.is_none() && !self.editing && self.connections.refresh_after_menu {
            self.connections.refresh_after_menu = false;
            self.refresh_relation_feed(cx);
        }
        cx.notify();
    }

    pub(super) fn select_connection(&mut self, uid: NonZeroU64, selected: bool, cx: &mut Context<Self>) {
        self.selection.set(uid, selected);
        cx.notify();
    }

    pub(super) fn connection_selectable(&self, panel: Panel, user: &RelationUser) -> bool {
        self.connections.staged(user.uid).is_none()
            && match panel {
                Panel::Following => user.relationship.follows(),
                Panel::Fans | Panel::Blacklist => true,
                _ => false,
            }
    }

    pub(super) fn stage_unfollow(&mut self, uid: NonZeroU64, cx: &mut Context<Self>) {
        if self.editing || self.connections.staged(uid).is_some() {
            return;
        }
        let deadline = Instant::now() + UNFOLLOW_GRACE;
        self.connections.staged_unfollows.insert(uid, deadline);
        self.selection.set(uid, false);
        self.set_connection_menu(None, cx);
        self.notice = None;
        let view = cx.entity();
        let timer = cx.background_executor().timer(UNFOLLOW_GRACE);
        cx.spawn(async move |_, cx| {
            timer.await;
            let _ = view.update(cx, |view, cx| {
                if view.connections.staged_unfollows.get(&uid) == Some(&deadline) {
                    view.submit_due_unfollows(cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn undo_unfollow(&mut self, uid: NonZeroU64, cx: &mut Context<Self>) {
        if self.connections.staged(uid) == Some(false) {
            self.connections.staged_unfollows.remove(&uid);
            cx.notify();
        }
    }

    pub(super) fn submit_due_unfollows(&mut self, cx: &mut Context<Self>) {
        if !self.editing && self.confirmation_request.is_none() {
            let now = Instant::now();
            let targets = self
                .connections
                .staged_unfollows
                .iter()
                .filter_map(|(&uid, &deadline)| (now >= deadline).then_some(uid))
                .collect();
            self.edit_feed(targets, ConnectionEdit::Relationship(RelationshipChange::Unfollow), cx);
        }
    }

    pub(super) fn confirm_relationship_change(
        &mut self,
        label: &'static str,
        detail: String,
        targets: BTreeSet<NonZeroU64>,
        change: RelationshipChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() || self.editing || self.confirmation_request.is_some() {
            return;
        }
        let scope = self.relation_list();
        let response = ui::confirm(
            window,
            cx,
            format!("{label}？"),
            Some(detail.into()),
            ConfirmAction::Danger(label),
        );
        self.confirmation_request = Some(cx.spawn(async move |view, cx| {
            let confirmed = response.recv().await == Ok(true);
            let _ = view.update(cx, |view, cx| {
                view.confirmation_request = None;
                if confirmed && view.relation_list() == scope {
                    view.edit_feed(targets, ConnectionEdit::Relationship(change), cx);
                }
                view.submit_due_unfollows(cx);
            });
        }));
    }

    pub(super) fn edit_feed(
        &mut self,
        targets: BTreeSet<NonZeroU64>,
        edit: ConnectionEdit,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = self.viewer else { return };
        if targets.is_empty() || self.editing {
            return;
        }
        self.notice = None;
        let request_edit = edit.clone();
        let request_targets = targets.clone();
        let scope = self.relation_list();
        let staged: BTreeSet<_> = targets
            .iter()
            .copied()
            .filter(|uid| self.connections.staged_unfollows.contains_key(uid))
            .collect();
        let interrupted_refresh = self.feed.as_mut().is_some_and(|feed| {
            if let FeedLoad::Loading { request, .. } = feed.load {
                feed.load = FeedLoad::Idle;
                matches!(request, FeedRequest::Refresh(_))
            } else {
                false
            }
        });
        self.editing = true;
        self.batch_size = (targets.len() > 1).then_some(targets.len());
        self.request(
            cx,
            move |client| client.edit_connections(owner, request_edit, request_targets),
            move |view, result, cx| {
                view.editing = false;
                view.batch_size = None;
                if matches!(edit, ConnectionEdit::Relationship(RelationshipChange::Unfollow)) {
                    for uid in &targets {
                        view.connections.staged_unfollows.remove(uid);
                    }
                }
                match result {
                    Ok(batch) => {
                        let pending = targets.len().saturating_sub(batch.completed.len());
                        let mut succeeded = BTreeSet::new();
                        let mut errors = Vec::new();
                        for (uid, result) in batch.completed {
                            match result {
                                Ok(()) => {
                                    succeeded.insert(uid);
                                }
                                Err(error) => errors.push(error),
                            }
                        }
                        if !succeeded.is_empty()
                            && matches!(
                                edit,
                                ConnectionEdit::Relationship(
                                    RelationshipChange::Block | RelationshipChange::Unblock
                                )
                            )
                        {
                            cx.set_global(ui_core::feed::PlatformBlocksChanged);
                        }
                        view.selection.retain(|uid| !succeeded.contains(uid));
                        if view.relation_list() == scope {
                            view.apply_feed_changes(&succeeded, &staged, &edit, cx);
                        } else if !succeeded.is_empty() {
                            view.refresh_relation_feed(cx);
                        }
                        if !succeeded.is_empty()
                            && matches!(view.presentation, Presentation::Connections(_))
                            && matches!(edit, ConnectionEdit::Relationship(_))
                        {
                            view.load_counts(cx);
                        }
                        view.notice = if let Some(error) = batch.paused {
                            Some(if targets.len() == 1 {
                                error.to_string()
                            } else {
                                format!(
                                    "已完成 {} 项，失败 {} 项，暂停 {pending} 项：{error}",
                                    succeeded.len(),
                                    errors.len()
                                )
                            })
                        } else {
                            match errors.first() {
                                Some(error) if targets.len() == 1 => Some(error.to_string()),
                                Some(error) => Some(format!(
                                    "已完成 {} 项，{} 项失败：{error}",
                                    succeeded.len(),
                                    errors.len()
                                )),
                                None if targets.len() > 1 => {
                                    Some(format!("已完成 {} 项", succeeded.len()))
                                }
                                None => None,
                            }
                        };
                    }
                    Err(error) => view.notice = Some(error.to_string()),
                }
                if interrupted_refresh
                    && view
                        .feed
                        .as_ref()
                        .is_some_and(|feed| matches!(feed.load, FeedLoad::Idle))
                {
                    view.refresh_relation_feed(cx);
                }
                view.submit_due_unfollows(cx);
                cx.notify();
            },
        )
        .detach();
        cx.notify();
    }

    fn apply_feed_changes(
        &mut self,
        targets: &BTreeSet<NonZeroU64>,
        staged: &BTreeSet<NonZeroU64>,
        edit: &ConnectionEdit,
        cx: &mut Context<Self>,
    ) {
        use RelationshipChange::{Block, Follow, RemoveFan, Unblock, Unfollow};
        if targets.is_empty() {
            return;
        }

        let following = self.panel == Some(Panel::Following);
        let fans = self.panel == Some(Panel::Fans);
        let remove = matches!(edit, ConnectionEdit::Relationship(Block))
            || (self.panel == Some(Panel::Blacklist)
                && matches!(edit, ConnectionEdit::Relationship(Unblock)))
            || (fans && matches!(edit, ConnectionEdit::Relationship(RemoveFan)))
            || ((following || self.connections.mutual_only)
                && matches!(edit, ConnectionEdit::Relationship(Unfollow)));
        let mut refresh = remove;
        if let Some(feed) = &mut self.feed {
            if matches!(edit, ConnectionEdit::Relationship(Follow | Block)) {
                let before = feed.unfollowed.len();
                feed.unfollowed.retain(|card| !targets.contains(&card.user.uid));
                refresh |= before != feed.unfollowed.len();
            }
            if following && matches!(edit, ConnectionEdit::Relationship(Unfollow)) {
                let unfollowed: Vec<_> = feed
                    .cards()
                    .into_iter()
                    .enumerate()
                    .filter(|(_, user)| targets.contains(&user.uid) && staged.contains(&user.uid))
                    .map(|(position, user)| {
                        let mut user = user.clone();
                        user.relationship = Default::default();
                        UnfollowedCard { position, user }
                    })
                    .collect();
                feed.unfollowed.extend(unfollowed);
                feed.unfollowed.sort_by_key(|card| card.position);
            }
            feed.users.retain_mut(|user| {
                if !targets.contains(&user.uid) {
                    return true;
                }
                if remove {
                    return false;
                }
                let relation = &mut user.relationship;
                match edit {
                    ConnectionEdit::Relationship(Follow) => {
                        relation.state = if fans {
                            FollowState::Mutual
                        } else {
                            FollowState::Following
                        };
                    }
                    ConnectionEdit::Relationship(Unfollow) => *relation = Default::default(),
                    ConnectionEdit::Special(enabled) => {
                        relation.special = *enabled;
                        refresh |= following
                            && !enabled
                            && matches!(self.following, Following::Group(GroupId::SPECIAL));
                    }
                    ConnectionEdit::AssignGroups(groups) => {
                        relation.groups = groups.iter().copied().collect();
                        refresh |= following
                            && matches!(self.following, Following::Group(group)
                            if (group == GroupId::DEFAULT && !groups.is_empty())
                                || (group.is_custom() && !groups.contains(&group)));
                    }
                    _ => {}
                }
                true
            });
        }

        if self
            .connections
            .menu
            .is_some_and(|uid| remove && targets.contains(&uid))
        {
            self.connections.clear_menu();
        }
        if (refresh || self.connections.refresh_after_menu) && self.connections.menu.is_none() {
            self.connections.refresh_after_menu = false;
            self.refresh_relation_feed(cx);
        } else {
            self.connections.refresh_after_menu |= refresh;
        }
    }
}
