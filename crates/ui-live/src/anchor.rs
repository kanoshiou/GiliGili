use ui_core::network::{Priority, ReadExecutor};
use std::num::NonZeroU64;

use app_core::{
    RequestError,
    space::relations::{RelationEdit, RelationshipChange},
};
use gpui_kit::{Context, Task, Window, component::WindowExt};

use ui_core::snapshot::Load;

use super::LiveView;

pub(super) struct Anchor {
    pub(super) uid: NonZeroU64,
    pub(super) profile: Option<Profile>,
    pub(super) following: Load<Following>,
    pub(super) follow_request: Option<Task<()>>,
    profile_request: Option<Task<()>>,
}

#[derive(Clone)]
pub(super) struct Profile {
    pub(super) name: String,
    pub(super) avatar: Option<String>,
    pub(super) description: String,
}

#[derive(Clone, Copy)]
pub(super) enum Following {
    Guest,
    Unavailable,
    Signed { account: NonZeroU64, follows: bool },
}

impl Anchor {
    pub(super) fn new(uid: NonZeroU64, profile: Option<Profile>) -> Self {
        Self {
            uid,
            profile,
            profile_request: None,
            following: Load::Loading,
            follow_request: None,
        }
    }
}

impl LiveView {
    pub(super) fn sync_anchor(&mut self, cx: &mut Context<Self>) {
        let Some(uid) = self.info.as_ref().and_then(|info| info.anchor) else {
            self.anchor = None;
            return;
        };
        let changed = self.anchor.as_ref().is_none_or(|anchor| anchor.uid != uid);
        if changed {
            self.anchor = Some(Anchor::new(uid, None));
        }
        let Some(anchor) = &mut self.anchor else {
            return;
        };
        let initial_sync = matches!(anchor.following, Load::Loading) && anchor.follow_request.is_none();
        if (initial_sync || anchor.profile.is_none()) && anchor.profile_request.is_none() {
            let api = ui_core::services::application(cx);
            anchor.profile_request = Some(cx.spawn(async move |view, cx| {
                let result = cx
                    .background_executor()
                    .spawn_read(Priority::Background, async move { api.space_client()?.profile(uid) })
                    .await;
                let _ = view.update(cx, |view, cx| {
                    if let Some(anchor) = &mut view.anchor
                        && anchor.uid == uid
                    {
                        anchor.profile_request = None;
                        if let Ok(profile) = result {
                            if let super::State::Active(active) = &view.state {
                                active.media_track.update_artist(profile.name.as_str().into());
                            }
                            anchor.profile = Some(Profile {
                                name: profile.name,
                                avatar: profile.avatar,
                                description: profile.description,
                            });
                        }
                        cx.notify();
                    }
                });
            }));
        }
        if initial_sync {
            self.refresh_anchor_follow(cx);
        }
    }

    pub(super) fn refresh_anchor_follow(&mut self, cx: &mut Context<Self>) {
        let Some(anchor) = &mut self.anchor else {
            return;
        };
        let uid = anchor.uid;
        let api = ui_core::services::application(cx);
        anchor.following = Load::Loading;
        anchor.follow_request = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn_read(Priority::Background, async move {
                    let client = api.space_client()?;
                    let Some(account) = client.uid() else {
                        return Ok(Following::Guest);
                    };
                    if account == uid {
                        return Ok(Following::Unavailable);
                    }
                    let relationship = client.relationship(account, uid)?;
                    Ok(if relationship.blocked() {
                        Following::Unavailable
                    } else {
                        Following::Signed { account, follows: relationship.follows() }
                    })
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                if let Some(anchor) = &mut view.anchor {
                    anchor.follow_request = None;
                    anchor.following = result.into();
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn toggle_anchor_follow(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(anchor) = &mut self.anchor else {
            return;
        };
        let Load::Ready(Following::Signed { account, follows }) = anchor.following else {
            return;
        };
        if anchor.follow_request.is_some() {
            return;
        }
        let uid = anchor.uid;
        let api = ui_core::services::application(cx);
        let change = if follows {
            RelationshipChange::Unfollow
        } else {
            RelationshipChange::Follow
        };
        anchor.follow_request = Some(cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let client = api.space_client()?;
                    if client.uid() != Some(account) {
                        return Err(RequestError::Unavailable("主账号已切换，请重试。".into()));
                    }
                    client.edit_relations(account, RelationEdit::Relationship(uid, change))
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                if let Some(anchor) = &mut view.anchor {
                    anchor.follow_request = None;
                    match result {
                        Ok(()) => {
                            anchor.following =
                                Load::Ready(Following::Signed { account, follows: !follows })
                        }
                        Err(error) => window.push_notification(error.to_string(), cx),
                    }
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}
