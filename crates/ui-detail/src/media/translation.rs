use app_core::streams::{AudioTranslation, CatalogRequest};
use gpui_kit::component::button::Button;
use gpui_kit::{Context, Div, Task, Window, div, prelude::*, rgb};

use ui_kit::ui;

use super::{DetailView, Load, Playback};

#[derive(Default)]
pub(super) struct TranslationState {
    request: Option<Task<()>>,
    error: Option<String>,
}

impl DetailView {
    pub(crate) fn has_translation(&self) -> bool {
        self.media
            .streams
            .as_ref()
            .is_some_and(|streams| !streams.catalog.translations.is_empty())
    }

    pub(crate) fn translation_button(&self, cx: &Context<Self>) -> Option<Button> {
        if !self.has_translation() {
            return None;
        }
        Some(ui::button("audio-translation", "原声翻译", false).on_click(cx.listener(
            |view, _, window, cx| {
                view.open_control_panel(crate::chrome::ControlPanel::Translation, window, cx)
            },
        )))
    }

    pub(crate) fn translation_options(&self, cx: &Context<Self>) -> Div {
        let Some(streams) = self
            .media
            .streams
            .as_ref()
            .filter(|streams| !streams.catalog.translations.is_empty())
        else {
            return div().text_sm().child("此视频未提供原声翻译。");
        };
        let choices = std::iter::once((AudioTranslation::Off, String::from("关闭翻译"))).chain(
            streams.catalog.translations.iter().map(|language| {
                let label = if language.automatic {
                    format!("{}（AI）", language.label)
                } else {
                    language.label.clone()
                };
                (AudioTranslation::Language(language.code.clone()), label)
            }),
        );
        let status = self
            .media
            .translation
            .error
            .as_deref()
            .or_else(|| self.media.translation.request.is_some().then_some("正在切换原声翻译…"));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(super::super::options::row("原声翻译").children(choices.enumerate().map(
                |(index, (translation, label))| {
                    ui::button(
                        ("translation-language", index),
                        &label,
                        translation == streams.catalog.translation,
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.select_translation(translation.clone(), window, cx)
                    }))
                },
            )))
            .children(status.map(|status| {
                div()
                    .text_sm()
                    .text_color(rgb(self.palette.muted))
                    .child(status.to_owned())
            }))
    }

    fn select_translation(
        &mut self,
        translation: AudioTranslation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Load::Ready(video), Playback::Active { .. }, Some(streams)) =
            (&self.detail, &self.playback, &self.media.streams)
        else {
            return;
        };
        self.media.translation = TranslationState::default();
        if streams.catalog.translation == translation {
            cx.notify();
            return;
        }
        let Some(cid) = self
            .interaction
            .active_cid()
            .or_else(|| video.start.as_ref().ok().map(|start| start.cid))
        else {
            return;
        };
        let bvid = video.detail.bvid.clone();
        let episode = self.mode.season().and_then(|season| season.playback_episode());
        let episode_restriction = self.mode.season().and_then(|season| season.episode().restriction);
        let api = self.api.clone();
        self.media.translation.request = Some(cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let account = api.playback_account()?;
                    CatalogRequest {
                        bvid,
                        cid,
                        episode,
                        episode_restriction,
                        account,
                        translation: Some(translation),
                    }
                    .fetch(api.streams())
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.media.translation.request = None;
                if let (Some(streams), Playback::Active { .. }) =
                    (&mut view.media.streams, &view.playback)
                {
                    match result {
                        Ok(mut catalog) => {
                            if catalog.translations.is_empty() {
                                catalog.translations = std::mem::take(&mut streams.catalog.translations);
                            }
                            streams.selection = streams.selection_in(&catalog, &streams.profile);
                            streams.catalog = catalog;
                            view.restart_selection(None, window, cx);
                        }
                        Err(error) => {
                            view.media.translation.error = Some(format!("无法切换原声翻译。{error}"))
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}
