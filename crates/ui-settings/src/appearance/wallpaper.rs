use std::path::PathBuf;

use gpui_kit::{
    App, Context, Div, Entity, ObjectFit, Subscription, Task, Window,
    assets::IconName,
    base::slider::{SliderEvent, SliderState},
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        slider::Slider,
    },
    div, img,
    prelude::*,
    rems, rgb,
};
use ui_core::preferences::{Wallpaper, WallpaperAdjustments};
use ui_kit::ui::{
    Palette,
    settings::{CONTROL_HEIGHT, SettingRow, action_flow, hint, settings_switch},
    wallpaper::{PreparedWallpaper, WallpaperFrame, WallpaperTarget},
};

use crate::{SettingsView, controls::disclosure_button, data};

pub(super) const LABEL: &str = "背景图片";
pub(super) const FOLLOW: &str = "跟随壁纸配色";
pub(super) const BLUR: &str = "背景模糊";
pub(super) const MASK: &str = "遮罩浓度";
pub(super) const OPACITY: &str = "界面不透明度";

pub(crate) struct WallpaperEditor {
    saved: Wallpaper,
    extracting: Option<Task<()>>,
    displayed: Option<WallpaperFrame>,
    expanded: bool,
    error: Option<String>,
    render_error: Option<&'static str>,
    loading: Option<Task<()>>,
    rendering: Option<Task<()>>,
    blur: Entity<SliderState>,
    mask: Entity<SliderState>,
    opacity: Entity<SliderState>,
    opacity_preview: Option<u8>,
    _subscriptions: [Subscription; 3],
    bounds: Option<Subscription>,
}

impl WallpaperEditor {
    pub(crate) fn new(
        saved: Wallpaper,
        prepared: Option<async_channel::Receiver<PreparedWallpaper>>,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) -> Self {
        let adjustments = saved.adjustments;
        let mut slider = |bounds: std::ops::RangeInclusive<u8>, value: u8| {
            cx.new(|_| {
                SliderState::new()
                    .min(f32::from(*bounds.start()))
                    .max(f32::from(*bounds.end()))
                    .step(1.)
                    .default_value(f32::from(value))
            })
        };
        let blur = slider(WallpaperAdjustments::BLUR, adjustments.blur);
        let mask = slider(WallpaperAdjustments::MASK, adjustments.mask);
        let opacity =
            slider(WallpaperAdjustments::INTERFACE_OPACITY, adjustments.interface_opacity(false));
        let subscriptions = [&blur, &mask, &opacity].map(|slider| {
            let opacity_changed = slider == &opacity;
            let blur_changed = slider == &blur;
            cx.subscribe_in(slider, window, move |view, _, event, window, cx| match event {
                SliderEvent::Change(value) => {
                    if opacity_changed {
                        view.wallpaper.opacity_preview = Some(value.end().round() as u8);
                    }
                    if blur_changed {
                        view.wallpaper.update_frame(window, cx);
                    }
                    window.refresh();
                    cx.notify();
                }
                SliderEvent::Release(_) => {
                    view.save_adjustments(window, cx);
                    if opacity_changed {
                        view.wallpaper.opacity_preview = None;
                    }
                }
            })
        });
        let mut editor = Self {
            saved,
            extracting: None,
            displayed: None,
            expanded: false,
            error: None,
            render_error: None,
            loading: None,
            rendering: None,
            blur,
            mask,
            opacity,
            opacity_preview: None,
            _subscriptions: subscriptions,
            bounds: None,
        };
        if let Some(job) = prepared {
            if let Ok(result) = job.try_recv() {
                editor.apply(result, window, cx);
            } else {
                editor.loading = Some(cx.spawn_in(window, async move |view, cx| {
                    let result = job.recv().await.unwrap_or(Err("背景图片加载失败，请重新选择"));
                    let _ = view.update_in(cx, |view, window, cx| {
                        view.wallpaper.apply(result, window, cx);
                    });
                }));
            }
        } else if let Some(path) = editor.saved.path.clone() {
            editor.load(path, false, window, cx);
        }
        editor
    }

    fn adjustments(&self, cx: &App) -> WallpaperAdjustments {
        WallpaperAdjustments {
            follow_colors: self.saved.adjustments.follow_colors,
            blur: self.blur.read(cx).value().end().round() as u8,
            mask: self.mask.read(cx).value().end().round() as u8,
            interface_opacity: self.opacity_preview.or(self.saved.adjustments.interface_opacity),
        }
        .normalized()
    }

    fn load(
        &mut self,
        path: PathBuf,
        selecting: bool,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) {
        let target = self.target(window, cx);
        let follow_colors = self.saved.adjustments.follow_colors;
        self.error = None;
        self.loading = Some(cx.spawn_in(window, async move |view, cx| {
            let worker_path = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { WallpaperFrame::load(&worker_path, target, follow_colors) })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                if selecting && result.is_ok() {
                    if let Err(error) =
                        view.try_edit_settings(window, cx, |s| s.wallpaper.path = Some(path))
                    {
                        view.wallpaper.loading = None;
                        view.wallpaper.error = Some(error);
                        cx.notify();
                        return;
                    }
                    view.wallpaper.saved = view.settings.wallpaper.clone();
                    view.wallpaper.expanded = true;
                }
                view.wallpaper.apply(result, window, cx);
            });
        }));
        cx.notify();
    }

    fn apply(&mut self, result: PreparedWallpaper, window: &mut Window, cx: &mut Context<SettingsView>) {
        self.loading = None;
        match result {
            Err(message) => self.error = Some(message.into()),
            Ok(frame) => self.display(frame, window, cx),
        }
        window.refresh();
        cx.notify();
    }

    fn display(&mut self, frame: WallpaperFrame, window: &mut Window, cx: &mut Context<SettingsView>) {
        self.rendering = None;
        self.extracting = None;
        self.bounds = Some(cx.observe_window_bounds(window, |view, window, cx| {
            view.wallpaper.update_frame(window, cx);
        }));
        WallpaperFrame::replace(&mut self.displayed, Some(frame), cx);
        self.prepare_colors(window, cx);
        self.update_frame(window, cx);
    }

    pub(crate) fn clear_images(&mut self, cx: &mut App) {
        self.bounds = None;
        self.rendering = None;
        self.extracting = None;
        WallpaperFrame::replace(&mut self.displayed, None, cx);
    }

    fn prepare_colors(&mut self, window: &mut Window, cx: &mut Context<SettingsView>) {
        let Some(frame) = &self.displayed else { return };
        if !self.saved.adjustments.follow_colors
            || frame.source.colors_ready()
            || self.extracting.is_some()
        {
            return;
        }
        let source = frame.source.clone();
        self.extracting = Some(cx.spawn_in(window, async move |view, cx| {
            cx.background_executor()
                .spawn(async move { source.prepare_colors() })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.wallpaper.extracting = None;
                if view.wallpaper.following() {
                    window.refresh();
                    cx.notify();
                }
            });
        }));
    }

    fn target(&self, window: &Window, cx: &App) -> WallpaperTarget {
        WallpaperTarget::new(window, self.blur.read(cx).value().end().round() as u8)
    }

    fn update_frame(&mut self, window: &mut Window, cx: &mut Context<SettingsView>) {
        let Some(frame) = &self.displayed else { return };
        let target = self.target(window, cx);
        self.render_error = None;
        if frame.matches(target) || self.rendering.is_some() {
            return;
        }
        let frame = frame.clone();
        self.rendering = Some(cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { frame.render(target) })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                let editor = &mut view.wallpaper;
                editor.rendering = None;
                let current = editor.target(window, cx);
                match result {
                    Ok(frame) if frame.matches(current) => {
                        WallpaperFrame::replace(&mut editor.displayed, Some(frame), cx);
                        window.refresh();
                        cx.notify();
                    }
                    Err(message) if current == target => {
                        editor.render_error = Some(message);
                        cx.notify();
                    }
                    _ => editor.update_frame(window, cx),
                }
            });
        }));
    }

    pub(super) fn controls(&self, palette: Palette, cx: &Context<SettingsView>) -> Div {
        let configured = self.saved.path.is_some();
        let status = if self.loading.is_some() {
            Some("正在加载…")
        } else if let Some(error) = self.error.as_deref().or(self.render_error) {
            Some(error)
        } else if !configured {
            Some("未设置")
        } else {
            None
        };
        let control = action_flow()
            .justify_end()
            .max_w_full()
            .children(status.map(|message| {
                hint(message.to_owned(), cx)
                    .when(self.error.is_some() || self.render_error.is_some(), |el| {
                        el.text_color(rgb(palette.danger.ink))
                    })
            }))
            .children(self.displayed.as_ref().map(|frame| {
                img(frame.source.thumbnail.clone())
                    .w(rems(3.25))
                    .h(CONTROL_HEIGHT)
                    .rounded_md()
                    .object_fit(ObjectFit::Cover)
            }))
            .child(
                Button::new("choose-wallpaper")
                    .small()
                    .secondary()
                    .outline()
                    .h(CONTROL_HEIGHT)
                    .label(if configured { "更换" } else { "选择图片…" })
                    .disabled(self.loading.is_some())
                    .on_click(cx.listener(|view, _, window, cx| view.choose_wallpaper(window, cx))),
            )
            .when(configured, |row| {
                row.child(
                    Button::new("remove-wallpaper")
                        .small()
                        .ghost()
                        .icon(IconName::X)
                        .accessibility_label("移除背景图片")
                        .tooltip("移除背景图片")
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.edit_settings(window, cx, |s| s.wallpaper.path = None);
                        })),
                )
            })
            .when(self.displayed.is_some(), |row| {
                row.child(disclosure_button("adjust-wallpaper", "调节", self.expanded).on_click(
                    cx.listener(|view, _, _, cx| {
                        view.wallpaper.expanded = !view.wallpaper.expanded;
                        cx.notify();
                    }),
                ))
            });
        SettingRow::new(LABEL, control).render(cx)
    }

    pub(crate) fn sync_opacity_slider(&self, palette: Palette, window: &mut Window, cx: &mut App) {
        if self.expanded && self.opacity_preview.is_none() {
            let value = f32::from(self.adjustments(cx).interface_opacity(palette.is_dark()));
            if self.opacity.read(cx).value().end() != value {
                self.opacity
                    .update(cx, |slider, cx| slider.set_value(value, window, cx));
            }
        }
    }

    pub(super) fn colors_ready(&self) -> bool {
        self.displayed.as_ref().is_some_and(|frame| frame.source.colors_ready())
    }

    pub(super) fn following(&self) -> bool {
        self.displayed.is_some() && self.saved.adjustments.follow_colors
    }

    pub(super) fn adjustment_rows(
        &self,
        palette: Palette,
        cx: &Context<SettingsView>,
    ) -> Option<[Div; 4]> {
        if !self.expanded || self.displayed.is_none() {
            return None;
        }
        let row = |label: &'static str, slider: &Entity<SliderState>, value: String| {
            let control = div()
                .flex()
                .items_center()
                .gap_3()
                .w(rems(23.))
                .max_w_full()
                .child(
                    div().flex_1().min_w_0().px_1().child(
                        Slider::new(slider)
                            .accessibility_label(label)
                            .bg(rgb(palette.primary_fill())),
                    ),
                )
                .child(div().w(rems(3.)).text_right().text_sm().child(value));
            SettingRow::new(label, control).render(cx)
        };
        let values = self.adjustments(cx);
        let follow = settings_switch("follow-wallpaper-colors", FOLLOW, values.follow_colors, cx)
            .on_change(cx.listener(|view, &checked, window, cx| {
                view.edit_settings(window, cx, |settings| {
                    settings.wallpaper.adjustments.follow_colors = checked;
                });
                view.sync_wallpaper(window, cx);
                window.refresh();
            }));
        Some([
            SettingRow::new(FOLLOW, follow).render(cx),
            row(BLUR, &self.blur, values.blur.to_string()),
            row(MASK, &self.mask, format!("{}%", values.mask)),
            row(
                OPACITY,
                &self.opacity,
                format!("{}%", values.interface_opacity(palette.is_dark())),
            ),
        ])
    }
}

impl SettingsView {
    pub fn wallpaper(&self, cx: &App) -> Option<(&WallpaperFrame, WallpaperAdjustments)> {
        Some((self.wallpaper.displayed.as_ref()?, self.wallpaper.adjustments(cx)))
    }

    fn choose_wallpaper(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(data::file_picker("选择背景图片"));
        self.wallpaper.loading = Some(cx.spawn_in(window, async move |view, cx| {
            let result = data::selected(prompt.await);
            let _ = view.update_in(cx, |view, window, cx| {
                view.wallpaper.loading = None;
                match result.map(data::first_path) {
                    Ok(Some(path)) => view.wallpaper.load(path, true, window, cx),
                    Ok(None) => {}
                    Err(message) => view.wallpaper.error = Some(message),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn save_adjustments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let adjustments = self.wallpaper.adjustments(cx);
        if self.settings.wallpaper.adjustments == adjustments {
            return;
        }
        self.edit_settings(window, cx, |s| s.wallpaper.adjustments = adjustments);
        self.sync_wallpaper(window, cx);
    }

    pub(crate) fn wallpaper_changed(&self) -> bool {
        self.wallpaper.saved != self.settings.wallpaper
    }

    pub(crate) fn sync_wallpaper(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = &self.settings.wallpaper;
        let editor = &mut self.wallpaper;
        if editor.saved.path != saved.path {
            editor.clear_images(cx);
            *editor = WallpaperEditor::new(saved.clone(), None, window, cx);
            window.refresh();
        } else {
            let values = saved.adjustments;
            editor.saved.adjustments = values;
            editor.prepare_colors(window, cx);
            let current = editor.adjustments(cx);
            if values.blur != current.blur {
                editor
                    .blur
                    .update(cx, |slider, cx| slider.set_value(f32::from(values.blur), window, cx));
                editor.update_frame(window, cx);
            }
            if values.mask != current.mask {
                editor
                    .mask
                    .update(cx, |slider, cx| slider.set_value(f32::from(values.mask), window, cx));
            }
        }
    }
}
