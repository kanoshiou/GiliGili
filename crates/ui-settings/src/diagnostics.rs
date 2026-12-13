use gpui_kit::{
    Context, Div, Entity, EventEmitter, Stateful, Window,
    base::input::TextareaState,
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        input::Textarea,
    },
    div,
    prelude::*,
    rems,
};

use crate::{Card, SettingsDetail, SettingsEvent, SettingsView, choices, local_data, ui};
use ui::settings::{SettingRow, hint, row_inset};

const OPEN: &str = "打开日志目录";
const CLEAR: &str = "清理日志";
const ENVIRONMENT: &str = "诊断环境信息";

#[derive(Default)]
pub(crate) struct ErrorLog {
    input: Option<Entity<TextareaState>>,
    error: Option<String>,
}

fn log_usage(size: Option<u64>) -> (String, bool) {
    match size {
        Some(bytes) => (ui::format_bytes(bytes), bytes > 0),
        None => ("无法读取大小".into(), false),
    }
}

pub(super) fn rows<V: EventEmitter<SettingsEvent> + 'static>(
    matches: impl Fn(Card, &str) -> bool,
    size: impl FnOnce() -> Option<u64>,
    cdn_summary: impl FnOnce() -> String,
    cx: &Context<V>,
) -> [Option<(Card, Stateful<Div>)>; 3] {
    let visible = |titles: &[&str]| titles.iter().any(|title| matches(Card::Diagnostics, title));
    let entry = |detail: SettingsDetail, summary: String| {
        let button = detail.entry(hint(summary, cx).truncate(), cx);
        (Card::Diagnostics, div().id(detail.title()).child(button))
    };
    let log = SettingsDetail::ErrorLog;
    let cdn = SettingsDetail::Cdn;
    [
        visible(&[log.title(), OPEN, CLEAR, "查看日志"]).then(|| entry(log, log_usage(size()).0)),
        visible(&[
            cdn.title(),
            "网络诊断",
            "视频链接",
            "BV 号",
            "测试 CDN",
            "线路测速",
            "测速结果",
            crate::cdn::SUMMARY,
        ])
        .then(|| entry(cdn, cdn_summary())),
        visible(&[ENVIRONMENT, "复制环境信息", "复制信息"]).then(|| {
            let copy = ui::feedback::copy_button(
                "copy-environment",
                "复制信息",
                platform::diagnostic_environment().to_owned(),
                |button| button.secondary().outline(),
            );
            (
                Card::Diagnostics,
                SettingRow::new(ENVIRONMENT, copy).render(cx).id(ENVIRONMENT),
            )
        }),
    ]
}

impl SettingsView {
    pub(super) fn log_detail(&self, cx: &Context<Self>) -> Div {
        let opts = &self.error_log;
        let (label, can_clear) = log_usage(local_data(cx).error_log_size().ok());
        let actions = choices([
            Button::new("open-error-log-directory")
                .secondary()
                .outline()
                .small()
                .label(OPEN)
                .on_click(cx.listener(|view, _, _, cx| match local_data(cx).error_log_directory() {
                    Ok(path) => cx.open_with_system(&path),
                    Err(error) => {
                        view.error_log.error = Some(format!("无法打开日志目录。{error}"));
                        cx.notify();
                    }
                })),
            Button::new("clear-error-log")
                .when(can_clear, |button| button.danger())
                .when(!can_clear, |button| button.secondary())
                .outline()
                .small()
                .disabled(!can_clear)
                .label(CLEAR)
                .on_click(cx.listener(|view, _, window, cx| match local_data(cx).clear_error_log() {
                    Ok(()) => view.show_error_log(window, cx),
                    Err(error) => {
                        view.error_log.error = Some(format!("无法清理日志。{error}"));
                        cx.notify();
                    }
                })),
        ]);
        let contents = row_inset()
            .pt_0()
            .flex()
            .flex_col()
            .gap_2()
            .children(
                opts.error
                    .as_ref()
                    .map(|error| hint(error.clone(), cx).text_color(cx.theme().danger)),
            )
            .children(opts.input.as_ref().map(|input| {
                Textarea::new(input)
                    .readonly(true)
                    .bg(ui::settings::input_surface(cx))
                    .border_color(ui::settings::control_border(cx))
                    .h(rems(if input.read(cx).value().is_empty() {
                        3.
                    } else {
                        20.
                    }))
                    .accessibility_id("error-log-content")
            }));
        let row = SettingRow::new("日志占用", actions)
            .status(Some(label.into_any_element()))
            .render(cx);
        ui::settings::section("本地日志", None, [div().child(row).child(contents)], cx)
    }

    pub(super) fn show_error_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match local_data(cx).read_error_log() {
            Ok(text) => {
                let log = self.error_log.input.get_or_insert_with(|| {
                    cx.new(|cx| TextareaState::new(window, cx).placeholder("暂无错误记录"))
                });
                log.update(cx, |input, cx| input.set_value(text, window, cx));
                self.error_log.error = None;
            }
            Err(error) => {
                self.error_log.input = None;
                self.error_log.error = Some(format!("无法读取日志。{error}"));
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_nonempty_logs_can_be_cleared() {
        assert_eq!(log_usage(None), ("无法读取大小".into(), false));
        assert_eq!(log_usage(Some(0)), ("0 B".into(), false));
        assert_eq!(log_usage(Some(79)), ("79 B".into(), true));
    }
}

#[cfg(all(test, debug_assertions))]
mod interaction_tests {
    use super::*;
    use gpui_kit::{Modifiers, TestAppContext, TestDispatcher, component::Root, px};
    use std::{cell::Cell, rc::Rc};

    struct Diagnostics;
    impl EventEmitter<SettingsEvent> for Diagnostics {}

    impl Render for Diagnostics {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let rows = rows(
                |card, _| card.visible_in(crate::Section::General),
                || Some(0),
                || crate::cdn::SUMMARY.into(),
                cx,
            );
            div()
                .w(px(500.))
                .children(rows.into_iter().flatten().map(|(_, row)| row))
        }
    }

    #[test]
    fn diagnostics_open_general_subpages_and_copy_only_environment_fields() {
        let mut app = TestAppContext::build(TestDispatcher::new(0), None);
        app.update(gpui_kit::init);
        let selected = Rc::new(Cell::new(None));
        let (page, _events) = app.update(|cx| {
            let page = cx.new(|_| Diagnostics);
            let current = selected.clone();
            let events = cx.subscribe(&page, move |_, event: &SettingsEvent, _| {
                if let SettingsEvent::OpenDetail(detail) = event {
                    current.set(Some(*detail));
                }
            });
            (page, events)
        });
        let (_, cx) = app.add_window_view(|window, cx| Root::new(page, window, cx));
        cx.run_until_parked();
        for detail in [SettingsDetail::ErrorLog, SettingsDetail::Cdn] {
            assert_eq!(detail.section(), crate::Section::General);
            let mut point = cx.debug_bounds(detail.title()).unwrap().center();
            point.x = px(430.);
            cx.simulate_click(point, Modifiers::default());
            cx.run_until_parked();
            assert!(selected.take() == Some(detail));
        }
        let mut point = cx.debug_bounds(ENVIRONMENT).unwrap().center();
        point.x = px(450.);
        cx.simulate_click(point, Modifiers::default());
        cx.run_until_parked();
        let text = cx
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .unwrap();
        let fields = text.lines().collect::<Vec<_>>();
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[0], format!("GiliGili v{}", env!("CARGO_PKG_VERSION")));
        assert!(fields[1].starts_with("系统："));
        assert_eq!(fields[2], format!("应用架构：{}", std::env::consts::ARCH));
        assert!(fields[3].starts_with("界面渲染：GPUI / "));
    }
}
