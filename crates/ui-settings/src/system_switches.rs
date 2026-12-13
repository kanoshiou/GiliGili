use std::{collections::HashMap, io};

use gpui_kit::{
    AnyElement, App, Task,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::*,
};

use platform::desktop::{links, shortcut};

use super::Section;
use crate::{local_data, ui::settings::settings_switch};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Setting {
    DesktopShortcut,
    LinkProtocol,
}

enum Status {
    Ready(bool),
    Pending { checked: bool, _task: Task<()> },
    Failed { change: Option<bool>, message: String },
}

#[derive(Default)]
struct Switches(HashMap<Setting, Status>);

impl gpui_kit::Global for Switches {}

impl Setting {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::DesktopShortcut => "桌面图标",
            Self::LinkProtocol => "B 站深度链接",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::DesktopShortcut => "desktop-shortcut",
            Self::LinkProtocol => "bilibili-link-protocol",
        }
    }

    pub(super) fn search_matches(self, query: &str) -> bool {
        let labels: &[_] = match self {
            Self::DesktopShortcut => &[
                "添加到桌面",
                "从桌面移除",
                "桌面快捷方式",
                "添加桌面图标",
                "移除桌面图标",
            ],
            Self::LinkProtocol => &["bilibili://", "设为默认应用"],
        };
        labels.iter().any(|label| label.contains(query))
    }

    fn status(self, cx: &App) -> Option<&Status> {
        cx.try_global::<Switches>()?.0.get(&self)
    }

    pub(super) fn controls(self, cx: &App) -> (Option<AnyElement>, AnyElement) {
        let (present, busy) = match self.status(cx) {
            None => (false, true),
            Some(Status::Ready(present)) => (*present, false),
            Some(Status::Pending { checked, .. }) => (*checked, true),
            Some(Status::Failed { message, .. }) => {
                let retry = Button::new(format!("retry-{}", self.id()))
                    .secondary()
                    .outline()
                    .small()
                    .label("重试")
                    .on_click(move |_, _, cx| {
                        if let Some(Status::Failed { change, .. }) = self.status(cx) {
                            self.refresh(*change, cx);
                        }
                    });
                return (Some(message.clone().into_any_element()), retry.into_any_element());
            }
        };
        let control = settings_switch(self.id(), self.title(), present, cx)
            .disabled(busy)
            .on_change(move |&checked, _, cx| {
                if let Some(Status::Ready(present)) = self.status(cx)
                    && checked != *present
                {
                    self.refresh(Some(checked), cx);
                }
            });
        (None, control.into_any_element())
    }

    pub(super) fn help(self) -> &'static str {
        match self {
            Self::DesktopShortcut => "",
            Self::LinkProtocol => "允许系统用 GiliGili 打开 bilibili:// 链接",
        }
    }

    fn sync(self, change: Option<bool>) -> io::Result<bool> {
        match (self, change) {
            (Self::DesktopShortcut, None) => shortcut::present(),
            (Self::DesktopShortcut, Some(enabled)) => shortcut::set_present(enabled),
            (Self::LinkProtocol, None) => links::protocol_enabled(),
            (Self::LinkProtocol, Some(enabled)) => links::set_protocol_enabled(enabled),
        }
    }

    fn refresh(self, change: Option<bool>, cx: &mut App) {
        let operation = match change {
            Some(true) => "启用",
            Some(false) => "停用",
            None => "读取",
        };
        let data = local_data(cx);
        let task = cx.spawn(async move |cx| {
            let result = cx.background_executor().spawn(async move { self.sync(change) }).await;
            let status = match result {
                Ok(present) => Status::Ready(present),
                Err(error) => {
                    let operation = format!("无法{operation}{}", self.title());
                    data.record_error(&operation, &error.to_string());
                    Status::Failed { change, message: format!("{operation}。{error}") }
                }
            };
            cx.update(|cx| {
                cx.global_mut::<Switches>().0.insert(self, status);
                cx.refresh_windows();
            });
        });
        cx.default_global::<Switches>().0.insert(
            self,
            Status::Pending {
                checked: change.is_some_and(|checked| !checked),
                _task: task,
            },
        );
        cx.refresh_windows();
    }
}

pub(super) fn refresh_on_entry(section: Section, cx: &mut App) {
    for setting in [Setting::DesktopShortcut, Setting::LinkProtocol] {
        if setting == Setting::LinkProtocol && !crate::desktop::can_register_associations() {
            continue;
        }
        match setting.status(cx) {
            None => setting.refresh(None, cx),
            Some(Status::Ready(_) | Status::Failed { .. }) if section == Section::General => {
                setting.refresh(None, cx);
            }
            _ => {}
        }
    }
}
