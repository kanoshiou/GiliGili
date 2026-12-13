use std::time::Duration;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, FontWeight, Div, EventEmitter, ScrollHandle,
    assets::IconName,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
    },
    div,
    prelude::*,
    px, rgb,
};
use crate::{
    Card, Section, SettingsEvent, SettingsView, SettingsVisit,
    content::Filter,
    network_data::NetworkPage,
    messages::Panel,
    ui::{
        self, Palette,
        settings::{SECTION_GAP, section, hint},
    },
    INSET, READING_WIDTH,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsDetail {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Uninstall,
    ErrorLog,
    Cdn,
    Filter(Filter),
    NetworkData(NetworkPage),
    Privacy,
    Messages(Panel),
    Engine,
    DanmakuRules,
    DanmakuMotion,
    Sponsor,
    Interaction,
    Shortcuts(crate::shortcuts::Group),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsBreadcrumb {
    Category(Section),
    Group(SettingsDetail),
}

impl SettingsBreadcrumb {
    pub fn section(self) -> Section {
        match self {
            Self::Category(section) => section,
            Self::Group(detail) => detail.section(),
        }
    }
}

impl SettingsDetail {
    pub(super) fn parent(self) -> Card {
        match self {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            Self::Uninstall => Card::AboutAndUpdates,
            Self::ErrorLog | Self::Cdn => Card::Diagnostics,
            Self::Filter(_) => Card::Filters,
            Self::NetworkData(page) => page.card(),
            Self::Privacy | Self::Messages(_) => Card::Cloud,
            Self::Engine => Card::PlaybackQuality,
            Self::Sponsor => Card::AutoSkip,
            Self::Interaction => Card::PlaybackBehavior,
            Self::DanmakuRules => Card::DanmakuFilters,
            Self::DanmakuMotion => Card::DanmakuDefaults,
            Self::Shortcuts(_) => Card::ShortcutGroups,
        }
    }

    pub fn section(self) -> Section {
        self.parent().section()
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            Self::Uninstall => crate::uninstall::TITLE,
            Self::ErrorLog => "运行与错误日志",
            Self::Cdn => "视频 CDN 测速",
            Self::Filter(filter) => filter.title(),
            Self::NetworkData(page) => page.title(),
            Self::Privacy => ui_account::privacy::TITLE,
            Self::Messages(panel) => panel.title(),
            Self::Engine => crate::media::ENGINE,
            Self::DanmakuMotion => "弹幕运动与交互",
            Self::DanmakuRules => crate::danmaku::RULES_TITLE,
            Self::Shortcuts(group) => group.label(),
            Self::Sponsor => crate::segments::SPONSOR_BLOCK_TITLE,
            Self::Interaction => "播放与全屏细节",
        }
    }

    pub(super) fn entry_title(self) -> &'static str {
        match self {
            Self::Interaction => "更多播放与全屏细节",
            Self::NetworkData(NetworkPage::LocalBackup) => "本地备份",
            Self::NetworkData(NetworkPage::WebDav) => "WebDAV 云备份",
            _ => self.title(),
        }
    }

    pub(super) fn entry<V: EventEmitter<SettingsEvent> + 'static>(
        self,
        summary: Div,
        cx: &Context<V>,
    ) -> Button {
        ui::settings::detail_entry(self.entry_title(), summary, ui::settings::Entry::Page)
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(SettingsEvent::OpenDetail(self))))
    }

    fn breadcrumb(self) -> [&'static str; 3] {
        let parent = self.parent();
        [parent.section().category().label(), parent.heading(), self.title()]
    }

    fn canvas<V: EventEmitter<SettingsEvent> + 'static>(
        self,
        scale: f32,
        scroll: &ScrollHandle,
        body: impl IntoElement,
        cx: &Context<V>,
    ) -> AnyElement {
        let [category, group, title] = self.breadcrumb();
        let link = |id: &'static str, label: &'static str, target: SettingsBreadcrumb| {
            Button::new(id)
                .small()
                .custom(
                    ButtonCustomVariant::new(cx)
                        .hover_foreground(cx.theme().ring)
                        .active(cx.theme().ring.alpha(0.1)),
                )
                .px_1()
                .min_w_0()
                .accessibility_label(label)
                .when(matches!(target, SettingsBreadcrumb::Category(_)), |button| {
                    button.icon(IconName::ChevronLeft)
                })
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(label)
                        .debug_selector(move || id.to_owned()),
                )
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(SettingsEvent::Breadcrumb(target))))
        };
        let bar = reading_column(scale).flex_none().mb(SECTION_GAP).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .pb_2()
                .border_b_1()
                .border_color(ui::settings::control_border(cx))
                .child(link(
                    "breadcrumb-category",
                    category,
                    SettingsBreadcrumb::Category(self.section()),
                ))
                .child(hint("/", cx))
                .child(link("breadcrumb-group", group, SettingsBreadcrumb::Group(self)))
                .child(hint("/", cx))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title)
                        .debug_selector(|| "breadcrumb-title".into()),
                ),
        );
        let page = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .pt(px(INSET * scale))
            .child(bar)
            .child(ui::scroll_area(
                scroll,
                div()
                    .id(self.title())
                    .w_full()
                    .child(reading_column(scale).pb(px(INSET * scale)).child(body)),
            ));
        if cx.reduce_motion() {
            return page.into_any_element();
        }
        page.with_animation(self.title(), Animation::new(Duration::from_millis(150)), |page, t| {
            page.relative()
                .left(px(12. * (1. - t) * (1. - t)))
                .opacity(0.65 + 0.35 * t)
        })
        .into_any_element()
    }
}

pub(super) fn reading_column(scale: f32) -> Div {
    div()
        .w_full()
        .max_w(px((READING_WIDTH + 2. * INSET) * scale))
        .mx_auto()
        .px(px(INSET * scale))
}

impl SettingsView {
    pub(super) fn detail_page(
        &self,
        detail: SettingsDetail,
        visit: &SettingsVisit,
        width: f32,
        palette: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let content = match detail {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            SettingsDetail::Uninstall => match &self.uninstall {
                Some(view) => div().child(view.clone()),
                None => hint("当前安装方式不支持应用内卸载", cx),
            },
            SettingsDetail::ErrorLog => self.log_detail(cx),
            SettingsDetail::Cdn => self.cdn_test_control(cx),
            SettingsDetail::Filter(filter) => self.filter_controls(filter, palette, cx),
            SettingsDetail::NetworkData(page) => self.network_data_detail(page, cx),
            SettingsDetail::Privacy => div().child(self.cloud_privacy.clone()),
            SettingsDetail::Messages(_) => div().child(self.message_settings.clone()),
            SettingsDetail::Engine => self.engine_controls(visit.playback.read(cx).preset, cx),
            SettingsDetail::DanmakuMotion => section(
                "运动与交互",
                None,
                self.motion_rows(cx)
                    .into_iter()
                    .map(|row| crate::watching::render_row(row, cx)),
                cx,
            ),
            SettingsDetail::DanmakuRules => {
                section("自定义规则", None, [self.danmaku_rule_controls(width, palette, cx)], cx)
            }
            SettingsDetail::Sponsor => self.sponsor_details(palette, cx),
            SettingsDetail::Shortcuts(group) => self.shortcut_group(group, palette, cx),
            SettingsDetail::Interaction => self.interaction_settings(palette, cx),
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(SECTION_GAP)
            .children(
                self.settings_error
                    .as_ref()
                    .map(|error| hint(error.clone(), cx).text_color(rgb(palette.danger.ink))),
            )
            .child(content);
        detail.canvas(self.settings.scale(), &visit.detail_scroll, body, cx)
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use app_core::space::account::{PrivacyKey, PrivacySetting};
    use gpui_kit::{TestAppContext, TestDispatcher, Window, component::Root};
    use ui_account::privacy::PrivacyForm;

    #[test]
    fn breadcrumb_includes_the_card_between_category_and_setting() {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        assert_eq!(
            SettingsDetail::Uninstall.breadcrumb(),
            ["系统", "关于与更新", "卸载 GiliGili"]
        );
        assert_eq!(SettingsDetail::ErrorLog.breadcrumb(), ["系统", "诊断", "运行与错误日志"]);
        assert_eq!(
            SettingsDetail::Filter(Filter::Video).breadcrumb(),
            ["内容", "屏蔽与过滤", "视频过滤"]
        );
        assert_eq!(
            SettingsDetail::Messages(Panel::Inbox).breadcrumb(),
            ["账号", "B 站云端设置", "互动提醒与私信拦截"]
        );
    }

    #[test]
    fn breadcrumb_identifies_the_selected_setting() {
        for (detail, category, title) in [
            (SettingsDetail::ErrorLog, "系统", "运行与错误日志"),
            (SettingsDetail::Interaction, "观看", "播放与全屏细节"),
            (SettingsDetail::Cdn, "系统", "视频 CDN 测速"),
            (SettingsDetail::Filter(Filter::Video), "内容", "视频过滤"),
            (SettingsDetail::Filter(Filter::Comments), "内容", "评论屏蔽"),
            (SettingsDetail::Filter(Filter::Dynamics), "内容", "动态屏蔽"),
            (SettingsDetail::Messages(Panel::Inbox), "账号", "互动提醒与私信拦截"),
        ] {
            assert_eq!(detail.section().category().label(), category);
            assert_eq!(detail.title(), title);
        }
    }

    struct NavigationPage(std::rc::Rc<SettingsVisit>);
    impl EventEmitter<SettingsEvent> for NavigationPage {}
    impl Render for NavigationPage {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let visit = &self.0;
            let page = div().flex().flex_col().w(px(600.)).h(px(300.));
            if let Some(detail) = visit.detail.get() {
                return page.child(detail.canvas(1., &visit.detail_scroll, div(), cx));
            }
            page.child(ui::scroll_area(
                &visit.scroll,
                div().id("options").child(
                    div().child(div().h(px(400.))).child(
                        div()
                            .id("filters")
                            .h(px(500.))
                            .anchor_scroll(visit.anchor_for(Card::Filters)),
                    ),
                ),
            ))
        }
    }

    #[test]
    fn breadcrumb_clicks_return_to_the_group_or_the_top() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true)
        });
        let mut owner = None;
        let (_, cx) = app.add_window_view(|window, cx| {
            let page = cx.new(|cx| {
                NavigationPage(SettingsVisit::new(Section::Content, ScrollHandle::new(), window, cx))
            });
            owner = Some(page.clone());
            cx.subscribe_in(&page, window, move |_, sender, event: &SettingsEvent, window, cx| {
                if let SettingsEvent::Breadcrumb(target) = event {
                    sender.update(cx, |page, cx| {
                        page.0.detail.set(None);
                        page.0.follow_breadcrumb(*target, window, cx);
                        cx.notify();
                    });
                }
            })
            .detach();
            Root::new(page, window, cx)
        });
        let page = owner.unwrap();
        for (selector, offset) in [("breadcrumb-group", -400.), ("breadcrumb-category", 0.)] {
            cx.update(|_, cx| {
                page.update(cx, |page, cx| {
                    page.0.detail.set(Some(SettingsDetail::Filter(Filter::Video)));
                    cx.notify();
                })
            });
            cx.run_until_parked();
            let title = cx.debug_bounds("breadcrumb-title").unwrap().center();
            cx.simulate_click(title, gpui_kit::Modifiers::default());
            cx.run_until_parked();
            cx.update(|_, cx| assert!(page.read(cx).0.detail.get().is_some()));
            let point = cx.debug_bounds(selector).unwrap().center();
            cx.simulate_click(point, gpui_kit::Modifiers::default());
            cx.run_until_parked();
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            cx.update(|_, cx| {
                let visit = &page.read(cx).0;
                assert!(visit.detail.get().is_none());
                assert_eq!(visit.scroll.offset().y, px(offset));
            });
        }
    }

    struct PrivacyPage(ScrollHandle);
    impl EventEmitter<SettingsEvent> for PrivacyPage {}
    impl Render for PrivacyPage {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let form = PrivacyForm::new(
                PrivacyKey::ALL
                    .map(|key| PrivacySetting { key, enabled: false })
                    .to_vec(),
            );
            let body = form.render(false, |_, _, _| {}, |_, _, _| {}, cx);
            div()
                .flex()
                .flex_col()
                .w(px(780.))
                .h(px(380.))
                .debug_selector(|| "viewport".into())
                .child(SettingsDetail::Privacy.canvas(1., &self.0, body, cx))
        }
    }

    #[test]
    fn privacy_list_scrolls_without_moving_the_breadcrumb() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true)
        });
        let page = app.update(|cx| cx.new(|_| PrivacyPage(ScrollHandle::new())));
        let (_, cx) = app.add_window_view(|window, cx| Root::new(page.clone(), window, cx));
        cx.run_until_parked();
        let back = cx.debug_bounds("breadcrumb-category").unwrap();
        let group = cx.debug_bounds("breadcrumb-group").unwrap();
        let title = cx.debug_bounds("breadcrumb-title").unwrap();
        assert!(back.right() < group.left() && group.right() < title.left());
        let viewport = cx.debug_bounds("viewport").unwrap();
        cx.update(|_, cx| {
            page.update(cx, |view, cx| {
                view.0.scroll_to_bottom();
                cx.notify()
            })
        });
        cx.run_until_parked();
        let last = cx.debug_bounds(PrivacyKey::LessonVideo.label()).unwrap();
        assert_eq!(cx.debug_bounds("breadcrumb-category").unwrap(), back);
        assert!(last.origin.y > back.bottom() && last.bottom() <= viewport.bottom());
        cx.update(|_, cx| assert!(page.read(cx).0.offset().y < px(0.)));
    }
}
