use ui_core::network::{Priority, ReadExecutor};
use std::time::Duration;

use app_core::{
    Application, RequestError,
    feed::Card,
    links::VideoId,
    streams::{VideoPreview, PreviewTarget},
};
use gpui_kit::{AppContext, Context, Entity, Task, Window};
use media_core::{
    playback::{Mode, Phase, Player},
    source::Source,
};

use ui_kit::ui::player::frame::VideoFrame;

use ui_core::playback::{PreviewStart, SuspendedPlayback, start_muted_preview};

use crate::{MainView, application};

pub(super) struct Preview {
    pub(super) id: VideoId,
    pub(super) frame: Entity<VideoFrame>,
    request: Option<Task<()>>,
    player: Option<Box<dyn Player>>,
    updates: Option<Task<()>>,
}

impl MainView {
    pub(super) fn hover_feed_cover(
        &mut self,
        card: &Card,
        hovered: bool,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app_core::feed::CardTarget::Video(id) = &card.target else {
            return;
        };
        let matches = self
            .home_feeds
            .preview
            .as_ref()
            .is_some_and(|preview| preview.id == *id);
        if !hovered {
            if matches {
                self.stop_feed_preview(window, cx);
            }
            return;
        }
        if matches
            || !window.is_window_active()
            || self.background_playback.is_some()
            || SuspendedPlayback::has_entry(cx)
        {
            return;
        }
        self.stop_feed_preview(window, cx);
        let api = application(cx);
        let identity = ui_core::feed::BrowseIdentity::playback(cx);
        let frame = cx.new(|_| VideoFrame::default());
        let request = (!cx.reduce_motion()).then(|| {
            let card = card.clone();
            cx.spawn_in(window, async move |view, cx| {
                cx.background_executor().timer(Duration::from_millis(400)).await;
                let Ok((true, prepared)) = view.update_in(cx, |_, window, cx| {
                    let detail = match &card.target {
                        app_core::feed::CardTarget::Video(id) if card.cid.is_none() => {
                            ui_core::feed::VideoIntent::detail(id, window, cx)
                        }
                        _ => None,
                    };
                    (window.is_window_hovered(), detail)
                }) else {
                    return;
                };
                let mut card = card;
                if let Some(prepared) = prepared
                    && let Some((_, detail)) = prepared.await
                {
                    card.cid = detail.parts.first().map(|part| part.cid);
                }
                let source = cx
                    .background_executor()
                    .spawn_read(Priority::Background, async move {
                        let source = preview_source(&api, &card, identity)?;
                        Ok::<_, RequestError>((source, card.title))
                    })
                    .await;
                let Ok((source, title)) = source else { return };
                let _ = view.update_in(cx, |view, window, cx| {
                    if cx.reduce_motion()
                        || !window.is_window_active()
                        || !window.is_window_hovered()
                        || SuspendedPlayback::has_entry(cx)
                    {
                        return;
                    }
                    let Ok((player, mut updates)) = start_muted_preview(
                        source,
                        title,
                        PreviewStart::Play(Mode::Video),
                        [width, width * 9. / 16.],
                        &view.settings.media,
                        window,
                        cx,
                    ) else {
                        return;
                    };
                    let Some(preview) = view.home_feeds.preview.as_mut() else {
                        return;
                    };
                    preview.player = Some(player);
                    preview.updates = Some(cx.spawn_in(window, async move |view, cx| {
                        while let Some(update) = updates.next().await {
                            let finished = update.status.as_ref().is_some_and(|status| {
                                matches!(status.phase, Phase::Ended | Phase::Failed(_))
                            });
                            let result = view.update_in(cx, |view, window, cx| {
                                let Some(preview) = view.home_feeds.preview.as_mut() else {
                                    return;
                                };
                                if finished {
                                    preview.player.take();
                                    preview
                                        .frame
                                        .update(cx, |frame, cx| frame.replace(None, window, cx));
                                } else if let Some(frame) = update.frame {
                                    if let Some(player) = preview.player.as_deref() {
                                        VideoFrame::bind_display(&preview.frame, player, window, cx);
                                    }
                                    preview.frame.update(cx, |view, cx| {
                                        view.replace(Some(frame), window, cx);
                                    });
                                }
                            });
                            if finished || result.is_err() {
                                break;
                            }
                        }
                    }));
                });
            })
        });
        self.home_feeds.preview = Some(Preview {
            id: id.clone(),
            frame,
            request,
            player: None,
            updates: None,
        });
        cx.notify();
    }

    pub(crate) fn reduce_feed_preview_motion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(preview) = &mut self.home_feeds.preview
            && preview.request.take().is_some()
        {
            preview.updates.take();
            preview.player.take();
            preview.frame.update(cx, |frame, cx| frame.clear(Some(window), cx));
        }
    }

    pub(crate) fn stop_feed_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_feed_preview(Some(window), cx);
    }

    pub(crate) fn clear_feed_preview(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(preview) = self.home_feeds.preview.take() {
            preview.frame.update(cx, |frame, cx| frame.clear(window, cx));
            cx.notify();
        }
    }
}

fn preview_source(
    api: &Application,
    card: &Card,
    identity: ui_core::feed::BrowseIdentity,
) -> Result<Source, RequestError> {
    let bvid = card
        .bvid()
        .ok_or_else(|| RequestError::Unavailable("该视频没有可用的预览。".into()))?;
    let account = identity.playback_account(api)?;
    let cid = match card.cid {
        Some(cid) => cid,
        None => api
            .catalog()
            .detail_for_playback(
                &VideoId::Bv(bvid.clone()),
                account.cookie.as_ref(),
                account.authenticated,
            )?
            .parts()
            .first()
            .map(|part| part.cid)
            .ok_or_else(|| RequestError::Unavailable("该视频没有可用的分 P。".into()))?,
    };
    api.preview_source(&PreviewTarget::Video(bvid, cid), VideoPreview::Hover, &account)
}
