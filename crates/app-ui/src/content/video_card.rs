use app_core::{
    RequestError,
    accounts::{LoginTarget, Purpose},
    favorites::Folder,
    video::VideoTarget,
};
use gpui_kit::{
    App, Context, WeakEntity, Window,
    component::{Disableable, WindowExt, button::Button},
    div,
    prelude::*,
};
use ui_core::accounts::{AccountChanges, VideoIdentity};
use ui_kit::{
    gallery::{VideoCardAction, VideoCardWrite, VideoCreator, WriteResult},
    ui::{self, feedback::Feedback},
};

use crate::{MainView, VideoOpen, account_view::offer_login, navigation::Route};

impl MainView {
    pub(crate) fn run_video_card_action(
        &mut self,
        action: &VideoCardAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            VideoCardAction::Play(link, anchor) => {
                self.open_detail(
                    link.clone(),
                    VideoOpen {
                        anchor: *anchor,
                        play_now: true,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
            }
            VideoCardAction::Write(action, revision, feedback) => {
                if video_card_account_current(*revision, window, cx) {
                    self.run_video_card_write(action.clone(), feedback.clone(), window, cx);
                }
            }
            VideoCardAction::Block(id, creator) => {
                if let Some(creator) = creator {
                    self.block_video_creator(creator, window, cx);
                    return;
                }
                let id = id.clone();
                let identity = ui_core::feed::BrowseIdentity::playback(cx);
                let api = crate::application(cx);
                cx.spawn_in(window, async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let detail = identity.detail(&api, &id)?;
                            VideoCreator::known(detail.owner_id, &detail.owner).ok_or_else(|| {
                                RequestError::Unavailable("无法识别该视频的 UP 主。".into())
                            })
                        })
                        .await;
                    let _ = view.update_in(cx, |view, window, cx| match result {
                        Ok(creator) => view.block_video_creator(&creator, window, cx),
                        Err(error) => window.push_notification(error.to_string(), cx),
                    });
                })
                .detach();
            }
        }
    }

    fn run_video_card_write(
        &mut self,
        action: VideoCardWrite,
        feedback: Option<WeakEntity<Feedback>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let identity = match VideoIdentity::required(&crate::application(cx)) {
            Ok(identity) => identity,
            Err(error) if error.needs_sign_in() => {
                offer_login(
                    LoginTarget::for_account(Purpose::Main, None),
                    window,
                    cx,
                    move |view, window, cx| {
                        view.run_video_card_write(action, feedback, window, cx);
                    },
                );
                return;
            }
            Err(error) => {
                window.push_notification(error.to_string(), cx);
                return;
            }
        };
        let preferred_folder = self
            .settings
            .video
            .quick_favorite
            .then(|| self.settings.video.default_folders.get(&identity.mid()).copied())
            .flatten();
        let api = crate::application(cx);
        let revision = AccountChanges::revision(cx, Purpose::Main);
        let target = LoginTarget::for_account(Purpose::Main, Some(identity.mid()));
        let retry = action.clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { action.submit(&api, &identity, preferred_folder) })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                if !video_card_account_current(revision, window, cx) {
                    return;
                }
                match result {
                    Ok(WriteResult::WatchLater) => window.push_notification("已加入稍后再看", cx),
                    Ok(WriteResult::Favorited) => {
                        if let Some(feedback) = feedback {
                            let _ = feedback.update(cx, |state, cx| state.show(cx));
                        }
                    }
                    Ok(WriteResult::ChooseFolder(target, folders)) => {
                        view.choose_video_card_folder(target, folders, revision, feedback, window, cx);
                    }
                    Err(error) if error.needs_sign_in() => {
                        offer_login(target, window, cx, move |view, window, cx| {
                            view.run_video_card_write(retry, feedback, window, cx);
                        });
                    }
                    Err(error) => window.push_notification(error.to_string(), cx),
                }
            });
        })
        .detach();
    }

    fn choose_video_card_folder(
        &mut self,
        target: VideoTarget,
        folders: Vec<Folder>,
        revision: u64,
        feedback: Option<WeakEntity<Feedback>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if folders.is_empty() {
            window.push_notification("当前账号没有收藏夹", cx);
            return;
        }
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, _| {
            ui::dialog(dialog, window, ui::DialogSize::Large)
                .title("选择收藏夹")
                .child(
                    div()
                        .id("video-card-favorite-folders")
                        .flex()
                        .flex_col()
                        .gap_2()
                        .max_h(window.viewport_size().height / 2.)
                        .overflow_y_scroll()
                        .children(folders.iter().map(|folder| {
                            let id = folder.id;
                            let view = view.clone();
                            let target = target.clone();
                            let feedback = feedback.clone();
                            let label = if folder.contains_video {
                                format!("{} · 已收藏", folder.title)
                            } else if folder.is_full() {
                                format!("{} · 已满", folder.title)
                            } else {
                                folder.title.clone()
                            };
                            Button::new(format!("video-card-favorite-{id}"))
                                .label(label)
                                .disabled(folder.contains_video || folder.is_full())
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = view.update(cx, |view, cx| {
                                        if video_card_account_current(revision, window, cx) {
                                            view.run_video_card_write(
                                                VideoCardWrite::AddToFolder(target.clone(), id),
                                                feedback.clone(),
                                                window,
                                                cx,
                                            );
                                        }
                                    });
                                })
                        })),
                )
        });
    }

    fn block_video_creator(
        &mut self,
        creator: &VideoCreator,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = cx.global::<crate::LocalHistory>().store().and_then(|store| {
            store
                .block_author(creator.id, &creator.name)
                .map_err(|error| error.to_string())
        });
        match result {
            Ok(()) => {
                self.refresh_local_blocks(cx);
                if let Some(search) = self.current_search() {
                    search.update(cx, |search, cx| search.refresh_local_blocks(cx));
                }
                match self.history.current() {
                    Route::Dynamics { view, .. } => view.update(cx, |dynamics, cx| {
                        dynamics.refresh_local_blocks(cx);
                        cx.notify();
                    }),
                    Route::Detail { view, .. } => view.update(cx, |detail, cx| {
                        detail.hide_blocked_related_creator(creator.id, cx);
                    }),
                    _ => {}
                }
                window.push_notification("已在本地屏蔽该 UP 主", cx);
            }
            Err(error) => window.push_notification(error, cx),
        }
    }
}

fn video_card_account_current(revision: u64, window: &mut Window, cx: &mut App) -> bool {
    if AccountChanges::revision(cx, Purpose::Main) == revision {
        return true;
    }
    window.push_notification("账号已切换，请重新操作", cx);
    false
}
