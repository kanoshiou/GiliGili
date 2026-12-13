use std::num::NonZeroU64;

use app_core::live_interaction::{FanMedal, MedalDisplayOption, RankPeriod, ShieldEdit, ShieldUser};
use gpui_kit::{Context, Focusable, Window, component::WindowExt};

use super::{LiveView, Load, MedalList, Pane, Selection};

impl MedalList {
    fn set_wearing(&mut self, id: Option<NonZeroU64>, candidate: Option<FanMedal>) {
        if let Some(candidate) = candidate
            && self.medals.iter().all(|item| item.id != candidate.id)
        {
            self.medals.insert(0, candidate);
        }
        for item in &mut self.medals {
            item.wearing = Some(item.id) == id;
        }
    }
}

impl LiveView {
    pub(super) fn toggle_chat_pane(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.chat.session.pane != Some(pane);
        self.chat.session.pane = open.then_some(pane);
        if self.chat.session.report.is_none() {
            self.chat.session.selected = None;
        }
        if open {
            self.load_pane(pane, window, cx);
        }
        if pane != Pane::Rank {
            window.focus(
                if open {
                    &self.chat.pane_focus
                } else if pane == Pane::Medals {
                    &self.chat.medals_focus
                } else {
                    &self.focus
                },
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn load_pane(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        match pane {
            Pane::Emotes => self.load_emotes(window, cx),
            Pane::Shields => self.load_shields(window, cx),
            Pane::Medals => self.load_medals(window, cx),
            Pane::Rank => self.load_rank(self.chat.session.period, window, cx),
        }
    }

    fn load_emotes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.chat.session.emotes.needs_load() {
            return;
        }
        let Some((client, room)) = self.main_client(false) else {
            return;
        };
        self.chat.session.emotes = Load::Loading {
            _task: Self::chat_request(
                window,
                cx,
                move || client.emotes(room),
                |view, result, _, _| {
                    view.chat.session.emotes = result.into();
                },
            ),
        };
    }

    pub(super) fn load_shields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.chat.session.shields.needs_load() {
            return;
        }
        let Some((client, room)) = self.main_client(true) else {
            return;
        };
        self.chat.session.shields = Load::Loading {
            _task: Self::chat_request(
                window,
                cx,
                move || client.shields(room),
                |view, result, _, _| {
                    view.chat.session.shields = result.into();
                    view.refresh_live_cues();
                },
            ),
        };
    }

    pub(crate) fn add_shield(&mut self, user: bool, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.chat.shield_input.read(cx).value().trim().to_owned();
        if value.is_empty() {
            return;
        }
        let edit = if user {
            let Ok(uid) = value.parse() else {
                self.chat.session.shield_input_error = Some("请输入有效的用户 UID。");
                cx.notify();
                return;
            };
            ShieldEdit::AddUser(ShieldUser { uid, name: String::new() })
        } else {
            ShieldEdit::AddKeyword(value.clone())
        };
        self.edit_live_shield(edit, Some(value), window, cx);
    }

    pub(super) fn edit_live_shield(
        &mut self,
        edit: ShieldEdit,
        input: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rules) = self.chat.shields() else {
            self.chat.session.pane = Some(Pane::Shields);
            self.load_shields(window, cx);
            cx.notify();
            return;
        };
        if self.chat.session.shield_write.is_some() {
            return;
        }
        let duplicate = match &edit {
            ShieldEdit::AddKeyword(keyword) => rules.keywords.iter().any(|rule| rule == keyword),
            ShieldEdit::AddUser(user) => rules.users.iter().any(|rule| rule.uid == user.uid),
            _ => false,
        };
        let from_menu = input.is_none() && matches!(&edit, ShieldEdit::AddUser(_));
        if duplicate {
            let message = "已存在相同的屏蔽规则。";
            if from_menu {
                window.push_notification(message, cx);
            } else {
                self.chat.session.shield_input_error = Some(message);
                cx.notify();
            }
            return;
        }
        let Some((client, room)) = self.main_client(true) else {
            return;
        };
        let submitted = edit.clone();
        self.chat.session.feedback = None;
        self.chat.session.shield_input_error = None;
        self.chat.session.shield_write = Some(Self::chat_request(
            window,
            cx,
            move || client.edit_shield(room, &submitted),
            move |view, result, window, cx| {
                view.chat.session.shield_write.take();
                match result {
                    Ok(updated) => {
                        if let ShieldEdit::AddUser(user) = &edit
                            && matches!(&view.chat.session.selected, Some(Selection::Menu { message, .. }) if message.sender.as_ref().is_some_and(|sender| sender.uid == user.uid))
                        {
                            view.dismiss_chat_message(window, cx);
                        }
                        if let Load::Ready(rules) = &mut view.chat.session.shields {
                            match edit {
                                ShieldEdit::AddKeyword(keyword) => rules.keywords.push(keyword),
                                ShieldEdit::RemoveKeyword(keyword) => {
                                    rules.keywords.retain(|current| *current != keyword)
                                }
                                ShieldEdit::AddUser(user) => {
                                    let updated = updated
                                        .filter(|updated| updated.uid == user.uid)
                                        .unwrap_or(user);
                                    rules.users.push(updated);
                                }
                                ShieldEdit::RemoveUser(user) => {
                                    rules.users.retain(|current| current.uid != user.uid)
                                }
                            }
                        }
                        view.refresh_live_cues();
                        if input.is_some_and(|submitted| {
                            view.chat.shield_input.read(cx).value().trim() == submitted
                        }) {
                            view.chat
                                .shield_input
                                .update(cx, |state, cx| state.set_value("", window, cx));
                            if view.chat.shield_input.read(cx).focus_handle(cx).is_focused(window) {
                                window.focus(&view.focus, cx);
                            }
                        }
                        if from_menu {
                            window.push_notification("已屏蔽发送者", cx);
                        }
                    }
                    Err(error) => view.chat.session.feedback = Some(error.to_string()),
                }
            },
        ));
        cx.notify();
    }

    pub(super) fn load_rank(&mut self, period: RankPeriod, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat.session.period == period && !self.chat.session.rank.needs_load() {
            return;
        }
        let Some((client, room)) = self.main_client(false) else {
            return;
        };
        let Some(anchor) = self.info.as_ref().and_then(|info| info.anchor) else {
            self.chat.session.rank = Load::Failed("平台未提供主播 UID。".into());
            return;
        };
        self.chat.session.period = period;
        self.chat.session.rank = Load::Loading {
            _task: Self::chat_request(
                window,
                cx,
                move || client.ranking(room, anchor, period),
                |view, result, _, _| {
                    view.chat.session.rank = result.into();
                },
            ),
        };
        cx.notify();
    }

    fn load_medals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_medal_list(None, window, cx);
        let Some((client, room)) = self.main_client(true) else {
            return;
        };
        if self.chat.session.medals.display.needs_load() {
            self.chat.session.medals.display = Load::Loading {
                _task: Self::chat_request(
                    window,
                    cx,
                    move || client.medal_display(room),
                    |view, result, _, _| {
                        view.chat.session.medals.display = result.into();
                    },
                ),
            };
        }
        cx.notify();
    }

    pub(super) fn load_medal_list(
        &mut self,
        known_worn: Option<FanMedal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.chat.session.medals.list.needs_load() {
            return;
        }
        let Some((client, room)) = self.main_client(true) else {
            return;
        };
        self.chat.session.medals.list = Load::Loading {
            _task: Self::chat_request(
                window,
                cx,
                move || client.medals(room, None, 1),
                move |view, result, _, _| {
                    view.chat.session.medals.list = result
                        .map(|page| {
                            let mut list = MedalList {
                                medals: page.items,
                                next_page: page.has_more.then_some(2),
                            };
                            if let Some(medal) = known_worn {
                                list.set_wearing(Some(medal.id), Some(medal));
                            }
                            list
                        })
                        .into();
                },
            ),
        };
    }

    pub(super) fn load_more_medals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &self.chat.session.medals;
        if panel.read_more.is_some() || panel.write.is_some() {
            return;
        }
        let Some(page) = panel.list.ready().and_then(|list| list.next_page) else {
            return;
        };
        let Some((client, room)) = self.main_client(true) else {
            return;
        };
        self.chat.session.medals.more_error = None;
        self.chat.session.medals.read_more = Some(Self::chat_request(
            window,
            cx,
            move || client.medals(room, None, page),
            move |view, result, _, _| {
                let panel = &mut view.chat.session.medals;
                panel.read_more.take();
                match result {
                    Ok(more) => {
                        if let Load::Ready(list) = &mut panel.list {
                            for medal in more.items {
                                if list.medals.iter().all(|existing| existing.id != medal.id) {
                                    list.medals.push(medal);
                                }
                            }
                            list.next_page = more.has_more.then_some(page.saturating_add(1));
                        }
                    }
                    Err(error) => panel.more_error = Some(error.to_string()),
                }
            },
        ));
        cx.notify();
    }

    pub(super) fn wear_medal(
        &mut self,
        medal: Option<NonZeroU64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &self.chat.session.medals;
        if panel.write.is_some() || panel.read_more.is_some() {
            return;
        }
        let Some((client, room)) = self.main_client(true) else {
            return;
        };
        self.chat.session.auto_wear_attempted = true;
        self.chat.session.feedback = None;
        self.chat.session.medals.write = Some(Self::chat_request(
            window,
            cx,
            move || client.wear(room, medal),
            move |view, result, window, cx| {
                view.chat.session.medals.write.take();
                match result {
                    Ok(()) => view.finish_wear(medal, None, window, cx),
                    Err(error) => view.chat.session.feedback = Some(error.to_string()),
                }
            },
        ));
        cx.notify();
    }

    fn finish_wear(
        &mut self,
        medal: Option<NonZeroU64>,
        candidate: Option<FanMedal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list = &mut self.chat.session.medals.list;
        if let Load::Ready(list) = list {
            list.set_wearing(medal, candidate);
        } else {
            *list = Load::Idle;
            self.load_medal_list(candidate, window, cx);
        }
    }

    pub(super) fn toggle_auto_wear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_display(|display| display.auto_wear_medal = !display.auto_wear_medal, cx);
        self.maybe_auto_wear(window, cx);
    }

    pub(super) fn maybe_auto_wear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.prefs.live_display.auto_wear_medal
            || self.chat.session.auto_wear_attempted
            || self.chat.session.medals.write.is_some()
            || self.chat.session.medals.read_more.is_some()
        {
            return;
        }
        let Some(anchor) = self.info.as_ref().and_then(|info| info.anchor) else {
            return;
        };
        let Some((client, room)) = self.main_client(true) else {
            return;
        };
        self.chat.session.auto_wear_attempted = true;
        self.chat.session.medals.write = Some(cx.spawn_in(window, async move |view, cx| {
            let mut page = 1u32;
            let candidate = loop {
                let read = client.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move { read.medals(room, Some(anchor), page) })
                    .await;
                match result {
                    Ok(list) => {
                        if let Some(medal) =
                            list.items.into_iter().find(|item| item.anchor == Some(anchor))
                        {
                            break Ok((!medal.wearing).then_some(medal));
                        }
                        if !list.has_more {
                            break Ok(None);
                        }
                        page += 1;
                    }
                    Err(error) => break Err(error),
                }
            };
            let result = match candidate {
                Ok(Some(medal)) => {
                    let allowed = view
                        .update(cx, |view, _| view.prefs.live_display.auto_wear_medal)
                        .unwrap_or(false);
                    if allowed {
                        cx.background_executor()
                            .spawn(async move {
                                client.wear(room, Some(medal.id))?;
                                Ok(Some(medal))
                            })
                            .await
                    } else {
                        Ok(None)
                    }
                }
                result => result,
            };
            let _ = view.update_in(cx, |view, window, cx| {
                view.chat.session.medals.write.take();
                match result {
                    Ok(Some(medal)) => view.finish_wear(Some(medal.id), Some(medal), window, cx),
                    Ok(None) => {}
                    Err(error) => view.chat.session.feedback = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn change_medal_display(
        &mut self,
        option: MedalDisplayOption,
        value: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat.session.medals.write.is_some() {
            return;
        }
        let Some((client, room)) = self.main_client(true) else {
            return;
        };
        self.chat.session.feedback = None;
        self.chat.session.medals.write = Some(Self::chat_request(
            window,
            cx,
            move || client.set_medal_display(room, option, value),
            move |view, result, _, _| {
                let panel = &mut view.chat.session.medals;
                panel.write.take();
                match result {
                    Ok(()) => {
                        if let Load::Ready(display) = &mut panel.display {
                            match option {
                                MedalDisplayOption::HideProfile => display.hide_profile = Some(value),
                                MedalDisplayOption::OnlyWearing => display.only_wearing = Some(value),
                            }
                        }
                    }
                    Err(error) => view.chat.session.feedback = Some(error.to_string()),
                }
            },
        ));
        cx.notify();
    }
}
