use std::{collections::BTreeSet, num::NonZeroU64};

use app_core::{
    RequestError,
    space::relations::{RelationList, RelationPage, RelationUser},
};
use gpui_kit::{Context, Task};

use super::RelationsView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::relations_view) enum FeedRequest {
    Refresh(NonZeroU64),
    Append(NonZeroU64),
}

pub(in crate::relations_view) enum FeedLoad {
    Idle,
    Loading { request: FeedRequest, _task: Task<()> },
    Failed { request: FeedRequest, error: RequestError },
}

pub(super) struct RelationFeed {
    pub scope: RelationList,
    pub users: Vec<RelationUser>,
    pub unfollowed: Vec<UnfollowedCard>,
    pub load: FeedLoad,
    last_page: Option<NonZeroU64>,
    next_page: Option<NonZeroU64>,
}

pub(super) struct UnfollowedCard {
    pub(super) position: usize,
    pub(super) user: RelationUser,
}

impl RelationFeed {
    fn new(scope: RelationList) -> Self {
        Self {
            scope,
            users: Vec::new(),
            unfollowed: Vec::new(),
            load: FeedLoad::Idle,
            last_page: None,
            next_page: None,
        }
    }

    pub fn next_request(&self) -> Option<FeedRequest> {
        match self.load {
            FeedLoad::Idle => self.next_page.map(FeedRequest::Append),
            _ => None,
        }
    }

    pub fn loaded(&self) -> bool {
        self.last_page.is_some()
    }

    pub fn cards(&self) -> Vec<&RelationUser> {
        let mut cards: Vec<_> = self.users.iter().collect();
        for card in &self.unfollowed {
            cards.insert(card.position.min(cards.len()), &card.user);
        }
        cards
    }

    fn accept(&mut self, request: FeedRequest, page: NonZeroU64, result: RelationPage) {
        if matches!(request, FeedRequest::Refresh(_)) {
            self.users.clear();
        }
        let mut seen: BTreeSet<_> = self
            .users
            .iter()
            .map(|user| user.uid)
            .chain(self.unfollowed.iter().map(|card| card.user.uid))
            .collect();
        self.users
            .extend(result.users.into_iter().filter(|user| seen.insert(user.uid)));
        self.last_page = Some(page);
        self.next_page = result.has_more.then(|| page.checked_add(1)).flatten();
        self.load = FeedLoad::Idle;
    }
}

impl RelationsView {
    pub(super) fn refresh_relation_feed(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.relation_list() else { return };
        if self.feed.as_ref().is_none_or(|feed| feed.scope != scope) {
            self.reset_scroll();
            self.selection.clear();
            self.feed = Some(RelationFeed::new(scope));
        }
        if let Some(feed) = &self.feed {
            self.load_relation_feed(FeedRequest::Refresh(feed.last_page.unwrap_or(NonZeroU64::MIN)), cx);
        }
    }

    pub(super) fn append_relation_feed(
        &mut self,
        scope: &RelationList,
        request: FeedRequest,
        cx: &mut Context<Self>,
    ) {
        if !self.editing
            && self
                .feed
                .as_ref()
                .is_some_and(|feed| &feed.scope == scope && feed.next_request() == Some(request))
        {
            self.load_relation_feed(request, cx);
        }
    }

    pub(super) fn retry_relation_feed(&mut self, cx: &mut Context<Self>) {
        if let Some(feed) = &self.feed
            && let FeedLoad::Failed { request, .. } = feed.load
        {
            self.load_relation_feed(request, cx);
        }
    }

    fn load_relation_feed(&mut self, request: FeedRequest, cx: &mut Context<Self>) {
        let page = match request {
            FeedRequest::Refresh(_) => NonZeroU64::MIN,
            FeedRequest::Append(page) => page,
        };
        self.fetch_feed_page(request, page, Vec::new(), cx);
    }

    fn fetch_feed_page(
        &mut self,
        request: FeedRequest,
        page: NonZeroU64,
        partial: Vec<RelationUser>,
        cx: &mut Context<Self>,
    ) {
        let Some(feed) = &self.feed else {
            return;
        };
        let scope = feed.scope.clone();
        let task = self.request(
            cx,
            move |client| client.relation_list(&scope, page),
            move |view, result, cx| {
                let Some(feed) = &mut view.feed else {
                    return;
                };
                match result {
                    Ok(mut result) => {
                        let mut users = partial;
                        users.append(&mut result.users);
                        if let FeedRequest::Refresh(last) = request
                            && result.has_more
                            && page < last
                        {
                            view.fetch_feed_page(request, page.saturating_add(1), users, cx);
                            return;
                        }
                        result.users = users;
                        feed.accept(request, page, result);
                        if matches!(request, FeedRequest::Refresh(_)) && view.selection.is_active() {
                            let visible: BTreeSet<_> = feed.users.iter().map(|user| user.uid).collect();
                            view.selection.retain(|uid| visible.contains(uid));
                        }
                    }
                    Err(error) => feed.load = FeedLoad::Failed { request, error },
                }
                cx.notify();
            },
        );
        if let Some(feed) = &mut self.feed {
            feed.load = FeedLoad::Loading { request, _task: task };
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(offset_from_first: u64) -> RelationUser {
        let uid = NonZeroU64::MIN.saturating_add(offset_from_first);
        RelationUser {
            uid,
            name: format!("UID {uid}"),
            avatar: None,
            signature: None,
            relationship: Default::default(),
            live: false,
        }
    }

    #[test]
    fn append_preserves_order_and_deduplicates_across_pages() {
        let first = NonZeroU64::MIN;
        let second = first.saturating_add(1);
        let mut feed = RelationFeed::new(RelationList::Blacklist);
        feed.accept(
            FeedRequest::Refresh(first),
            first,
            RelationPage { users: vec![user(1), user(2)], has_more: true },
        );
        assert_eq!(feed.next_request(), Some(FeedRequest::Append(second)));

        feed.accept(
            FeedRequest::Append(second),
            second,
            RelationPage { users: vec![user(2), user(3)], has_more: false },
        );
        assert_eq!(feed.users.iter().map(|user| user.uid.get()).collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(feed.next_request(), None);
    }

    #[test]
    fn refreshing_keeps_the_unfollowed_card_in_place_even_if_the_server_still_returns_it() {
        let first = NonZeroU64::MIN;
        let mut feed = RelationFeed::new(RelationList::Fans(first));
        feed.unfollowed.push(UnfollowedCard { position: 1, user: user(2) });
        feed.accept(
            FeedRequest::Refresh(first),
            first,
            RelationPage {
                users: vec![user(1), user(2), user(3)],
                has_more: false,
            },
        );
        assert_eq!(feed.users.len(), 2);
        assert_eq!(feed.cards().iter().map(|user| user.uid.get()).collect::<Vec<_>>(), [2, 3, 4]);
    }
}
