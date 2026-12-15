use ui_core::network::{Priority, ReadExecutor};
use std::{collections::HashMap, num::NonZeroU64};

use app_core::{
    Application, RequestError,
    accounts::Purpose,
    links::LinkTarget,
    pgc::{FollowStatus, SeasonLink},
    pgc_browse::{BrowseKind, FollowChange, PgcCard},
    search::{SearchItem, SearchKind},
    space::relations::{RelationEdit, RelationshipChange},
};
use gpui_kit::{
    App, Context, Div, Global,
    assets::IconName,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
    },
    div,
    prelude::*,
    px, rgb,
};

use ui_core::accounts::VideoIdentity;

use ui_core::accounts::AccountChanges;
use ui_core::snapshot::publish_follow_change;
use ui_kit::ui::page::soft_accent_colors;

use super::{LiveFollowing, SearchAccount, SearchView};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum FollowTarget {
    User(NonZeroU64),
    Season(NonZeroU64, BrowseKind),
}

impl FollowTarget {
    pub(super) fn season(target: &LinkTarget, kind: BrowseKind) -> Option<Self> {
        match target {
            LinkTarget::Page(url) => match SeasonLink::from_url(url)? {
                SeasonLink::Season(id) => Some(Self::Season(id, kind)),
                _ => None,
            },
            _ => None,
        }
    }

    fn apply(
        self,
        intent: FollowIntent,
        api: &Application,
        identity: &VideoIdentity,
        card: Option<PgcCard>,
    ) -> Result<Option<FollowChange>, RequestError> {
        match self {
            Self::User(uid) => {
                let client = api.space_client()?;
                let owner = identity.mid();
                if client.uid() != Some(owner) {
                    return Err(RequestError::SignIn("主账号已切换，请重试。".into()));
                }
                if uid == owner {
                    return Err(RequestError::Unavailable("无法关注自己。".into()));
                }
                let relation = client.relationship(owner, uid)?;
                if relation.blocked() {
                    return Err(RequestError::Unavailable("请先在用户主页解除拉黑。".into()));
                }
                if relation.follows() != intent.followed() {
                    let change = match intent {
                        FollowIntent::Follow => RelationshipChange::Follow,
                        FollowIntent::Unfollow => RelationshipChange::Unfollow,
                    };
                    client.edit_relations(owner, RelationEdit::Relationship(uid, change))?;
                }
            }
            Self::Season(id, kind) => {
                let account = identity.account();
                let seasons = api.seasons();
                let previous = seasons.season_follow(id, &account)?;
                let mut status = previous;
                if (previous != FollowStatus::Unfollowed) != intent.followed() {
                    status = match intent {
                        FollowIntent::Follow => FollowStatus::Watching,
                        FollowIntent::Unfollow => FollowStatus::Unfollowed,
                    };
                    seasons.set_season_follow(id, previous, status, &account)?;
                }
                return Ok(Some(match card {
                    Some(card) => FollowChange::with_card(account.mid, id, status, kind, card),
                    None => FollowChange::new(account.mid, id, status, Some(kind)),
                }));
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FollowIntent {
    Follow,
    Unfollow,
}

impl FollowIntent {
    fn followed(self) -> bool {
        self == Self::Follow
    }
}

enum FollowState {
    Confirmed(bool),
    Saving,
    Failed {
        followed: bool,
        intent: FollowIntent,
        error: RequestError,
    },
}

impl FollowState {
    fn followed(&self) -> bool {
        matches!(self, Self::Confirmed(true) | Self::Failed { followed: true, .. })
    }

    fn intent(state: Option<&Self>) -> Option<FollowIntent> {
        match state {
            Some(Self::Saving) => None,
            Some(Self::Confirmed(true)) => Some(FollowIntent::Unfollow),
            Some(Self::Failed { intent, .. }) => Some(*intent),
            _ => Some(FollowIntent::Follow),
        }
    }
}

#[derive(Default)]
pub(super) struct SearchFollows {
    revision: u64,
    states: HashMap<FollowTarget, FollowState>,
}

impl Global for SearchFollows {}

impl SearchFollows {
    fn state(target: FollowTarget, cx: &App) -> Option<&FollowState> {
        let follows = cx.try_global::<Self>()?;
        if follows.revision == AccountChanges::revision(cx, Purpose::Main) {
            follows.states.get(&target)
        } else {
            None
        }
    }
}

impl LiveFollowing {
    pub(super) fn contains(&self, item: &SearchItem, cx: &App) -> bool {
        if self.revision != AccountChanges::revision(cx, Purpose::Main) {
            return false;
        }
        if let Some(uid) = item.uid
            && let Some(FollowState::Confirmed(followed)) =
                SearchFollows::state(FollowTarget::User(uid), cx)
        {
            return *followed;
        }
        matches!(&item.kind, SearchKind::Live(live) if self.rooms.contains(&live.room))
    }
}

impl SearchView {
    pub(super) fn load_live_following(&mut self, cx: &mut Context<Self>) {
        let Some(results) = &mut self.results else { return };
        let revision = AccountChanges::revision(cx, Purpose::Main);
        if results.key.account == SearchAccount::Incognito
            || results
                .ready
                .following
                .as_ref()
                .is_some_and(|state| state.revision == revision)
            || !results.has_live_preview()
        {
            return;
        }
        let api = ui_core::services::application(cx);
        let task = cx.spawn(async move |view, cx| {
            let identity = cx
                .background_executor()
                .spawn(async move { VideoIdentity::selected(&api).map(|identity| (api, identity)) })
                .await;
            let Ok((api, Some(identity))) = identity else {
                return;
            };
            let mut rooms = std::collections::HashSet::new();
            let mut page = std::num::NonZeroU32::MIN;
            loop {
                let api = api.clone();
                let cookie = identity.account().cookie.clone();
                let result = cx
                    .background_executor()
                    .spawn_read(Priority::Background, async move {
                        api.live_directory().live_following(page, &cookie)
                    })
                    .await;
                let Ok(batch) = result else {
                    eprintln!("Search live following: failed to load page {page}");
                    break;
                };
                let previous = rooms.len();
                rooms.extend(batch.rooms.into_iter().map(|room| room.room));
                if !batch.has_next || rooms.len() == previous {
                    break;
                }
                let Some(next) = page.checked_add(1) else { break };
                page = next;
            }
            let _ = view.update(cx, |view, cx| {
                if revision == AccountChanges::revision(cx, Purpose::Main)
                    && let Some(state) = view.results.as_mut().and_then(|r| r.ready.following.as_mut())
                {
                    state.rooms = rooms;
                    cx.notify();
                }
            });
        });
        results.ready.following =
            Some(LiveFollowing { revision, rooms: Default::default(), _task: task });
        cx.notify();
    }

    pub(super) fn follow_control(
        &self,
        target: FollowTarget,
        label: &'static str,
        card: Option<PgcCard>,
        cx: &Context<Self>,
    ) -> Div {
        let state = SearchFollows::state(target, cx);
        let saving = matches!(state, Some(FollowState::Saving));
        let followed = state.is_some_and(FollowState::followed);
        let colors = if !saving && !followed {
            const FOLLOW_PRESSED_OPACITY: f32 = 0.28;
            soft_accent_colors(self.palette, cx)
                .active(rgb(self.palette.accent).opacity(FOLLOW_PRESSED_OPACITY).into())
        } else {
            ButtonCustomVariant::new(cx)
                .color(self.palette.subtle_fill().into())
                .foreground(rgb(self.palette.muted).into())
                .hover(self.palette.pressed_fill().into())
                .active(self.palette.pressed_fill().into())
        };
        let action_icon = match target {
            FollowTarget::Season(..) => IconName::Heart,
            FollowTarget::User(_) => IconName::Plus,
        };
        let button = Button::new("follow-search-result")
            .small()
            .custom(colors)
            .h(px(26.))
            .px_2p5()
            .rounded(px(6.))
            .disabled(saving)
            .when(!saving && !followed, |button| button.icon(action_icon).label(label))
            .when(saving, |button| button.label("处理中"))
            .when(!saving && followed, |button| {
                button
                    .icon(IconName::Check)
                    .label(format!("已{label}"))
                    .tooltip(format!("取消{label}"))
                    .accessibility_label(format!("已{label}，点击取消{label}"))
            })
            .on_click(cx.listener(move |view, _, _, cx| view.follow_result(target, card.clone(), cx)));
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .items_start()
            .child(button)
            .when_some(
                match state {
                    Some(FollowState::Failed { error, .. }) => Some(error.to_string()),
                    _ => None,
                },
                |control, error| {
                    control.child(
                        div()
                            .text_xs()
                            .max_w_40()
                            .text_color(rgb(self.palette.danger.ink))
                            .child(error),
                    )
                },
            )
    }

    fn follow_result(&mut self, target: FollowTarget, card: Option<PgcCard>, cx: &mut Context<Self>) {
        let state = SearchFollows::state(target, cx);
        let Some(intent) = FollowState::intent(state) else {
            return;
        };
        let followed = state.is_some_and(FollowState::followed);
        let api = ui_core::services::application(cx);
        let revision = AccountChanges::revision(cx, Purpose::Main);
        let snapshot_revision = api.snapshots().revision();
        let identity = VideoIdentity::required(&api);
        let follows = cx.default_global::<SearchFollows>();
        if follows.revision != revision {
            follows.revision = revision;
            follows.states.clear();
        }
        let identity = match identity {
            Ok(identity) => identity,
            Err(error) => {
                follows
                    .states
                    .insert(target, FollowState::Failed { followed, intent, error });
                return;
            }
        };
        follows.states.insert(target, FollowState::Saving);
        cx.spawn(async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { target.apply(intent, &api, &identity, card) })
                .await;
            cx.update(|cx| {
                if let Ok(Some(change)) = &result {
                    publish_follow_change(cx, change.clone(), snapshot_revision);
                }
                if revision != AccountChanges::revision(cx, Purpose::Main) {
                    return;
                }
                cx.global_mut::<SearchFollows>().states.insert(
                    target,
                    match result {
                        Ok(_) => FollowState::Confirmed(intent.followed()),
                        Err(error) => FollowState::Failed { followed, intent, error },
                    },
                );
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{FollowIntent, FollowState, RequestError};

    #[test]
    fn a_confirmed_follow_can_be_undone() {
        assert_eq!(FollowState::intent(None), Some(FollowIntent::Follow));
        assert_eq!(
            FollowState::intent(Some(&FollowState::Confirmed(true))),
            Some(FollowIntent::Unfollow)
        );
        assert_eq!(
            FollowState::intent(Some(&FollowState::Confirmed(false))),
            Some(FollowIntent::Follow)
        );
        assert_eq!(FollowState::intent(Some(&FollowState::Saving)), None);
    }

    #[test]
    fn a_failed_write_keeps_the_previous_label_and_retries_the_same_intent() {
        for (followed, intent) in [(false, FollowIntent::Follow), (true, FollowIntent::Unfollow)] {
            let state = FollowState::Failed {
                followed,
                intent,
                error: RequestError::Unavailable("暂时无法处理。".into()),
            };

            assert_eq!(state.followed(), followed);
            assert_eq!(FollowState::intent(Some(&state)), Some(intent));
        }
    }
}
