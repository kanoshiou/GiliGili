use std::num::NonZeroU64;

use app_core::{
    RequestError,
    messages::{Outgoing, ShareCard},
    space::relations::{FollowOrder, RelationList, RelationUser},
};
use gpui_kit::{
    Context, Div, Entity, ObjectFit, Subscription, Window,
    assets::IconName,
    base::input::{InputEvent, InputState},
    component::{
        Selectable, WindowExt,
        button::{Button, ButtonVariants},
        input::Input,
    },
    div,
    prelude::*,
    px, rgb,
};

use ui_kit::ui;

use super::{MessageTab, MessagesView, Paged, Screen, inbox::Peer, input};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ContactList {
    Following,
    Fans,
}

struct ShareDraft {
    card: ShareCard,
    recipient: Option<Peer>,
}

pub(super) struct Contacts {
    pub(super) from_tab: MessageTab,
    tab: ContactList,
    query: String,
    search: Entity<InputState>,
    _search_events: Subscription,
    people: Paged<RelationUser, NonZeroU64>,
    share: Option<ShareDraft>,
}

impl Contacts {
    pub(super) fn share_card(&self) -> Option<&ShareCard> {
        self.share.as_ref().map(|draft| &draft.card)
    }
}

impl MessagesView {
    pub fn share(&mut self, card: ShareCard, window: &mut Window, cx: &mut Context<Self>) {
        self.open_contacts(Some(card), self.screen.tab(), window, cx);
    }

    pub(super) fn open_contacts(
        &mut self,
        card: Option<ShareCard>,
        from_tab: MessageTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let search = input("搜索关注用户或输入 UID", window, cx);
        let search_events = cx.subscribe(&search, |view, _, event, cx| match event {
            InputEvent::PressEnter { .. } => view.search_contacts(cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        self.change_screen(
            Screen::Contacts(Contacts {
                from_tab,
                tab: ContactList::Following,
                query: String::new(),
                search,
                _search_events: search_events,
                people: Paged::default(),
                share: card.map(|card| ShareDraft { card, recipient: None }),
            }),
            cx,
        );
        self.load_contacts(true, cx);
    }

    fn contact_tab(&mut self, tab: ContactList, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Contacts(contacts) = &mut self.screen else {
            return;
        };
        if contacts.tab != tab {
            contacts.tab = tab;
            contacts.query.clear();
            contacts.search.update(cx, |input, cx| input.set_value("", window, cx));
            self.load_contacts(true, cx);
        }
    }

    fn search_contacts(&mut self, cx: &mut Context<Self>) {
        let Screen::Contacts(contacts) = &mut self.screen else {
            return;
        };
        contacts.query = contacts.search.read(cx).value().trim().to_owned();
        self.load_contacts(true, cx);
    }

    pub(super) fn load_contacts(&mut self, reset: bool, cx: &mut Context<Self>) {
        let (Screen::Contacts(contacts), Ok(Some(client))) =
            (&mut self.screen, self.client.as_ref().cloned())
        else {
            return;
        };
        if !reset && self.page_request.is_some() {
            return;
        }
        let page = contacts.people.begin(reset).unwrap_or(NonZeroU64::MIN);
        let owner = client.owner();
        let target = match contacts.tab {
            ContactList::Fans => RelationList::Fans(owner),
            ContactList::Following if contacts.query.is_empty() => {
                RelationList::Following { uid: owner, order: FollowOrder::Recent }
            }
            ContactList::Following => {
                RelationList::SearchFollowing { owner, name: contacts.query.clone() }
            }
        };
        let api = ui_core::services::application(cx);
        self.page_request = Some(Self::fetch(
            cx,
            client,
            move |_| {
                let space = api.space_client()?;
                if space.uid() != Some(owner) {
                    return Err(RequestError::Unavailable("主账号已切换。".into()));
                }
                space.relation_list(&target, page)
            },
            move |view, result, cx| {
                view.page_request = None;
                if let Screen::Contacts(contacts) = &mut view.screen {
                    contacts.people.complete(
                        result.map(|people| {
                            let next = people.has_more.then(|| page.checked_add(1)).flatten();
                            (people.users, next)
                        }),
                        false,
                    );
                    cx.notify();
                }
            },
        ));
        cx.notify();
    }

    fn pick_contact(&mut self, peer: Peer, window: &mut Window, cx: &mut Context<Self>) {
        if let Screen::Contacts(contacts) = &mut self.screen
            && let Some(draft) = &mut contacts.share
        {
            draft.recipient = Some(peer);
            cx.notify();
        } else {
            self.open_chat(peer, window, cx);
        }
    }

    fn send_share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Contacts(Contacts { share: Some(draft), .. }) = &self.screen else {
            return;
        };
        let Some(recipient) = draft.recipient.clone() else {
            return;
        };
        let id = recipient.id();
        let card = draft.card.clone();
        let original = card.clone();
        self.run(
            window,
            cx,
            move |client| client.send(id, Outgoing::Share(card)),
            move |view, window, cx| {
                if let Screen::Contacts(contacts) = &view.screen
                    && contacts.share_card() == Some(&original)
                {
                    view.open_chat(recipient, window, cx);
                }
                window.push_notification("已分享到私信", cx);
                view.load_inbox(true, cx);
            },
        );
    }

    pub(super) fn contacts_view(&self, contacts: &Contacts, cx: &Context<Self>) -> Div {
        let sharing = contacts.share.as_ref();
        let recipient = sharing.and_then(|draft| draft.recipient.as_ref());
        let uid = contacts
            .search
            .read(cx)
            .value()
            .trim()
            .parse::<NonZeroU64>()
            .ok()
            .filter(|uid| matches!(&self.client, Ok(Some(client)) if client.owner() != *uid));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .children(sharing.map(|draft| {
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .p_3()
                    .bg(rgb(self.palette.surface))
                    .children(draft.card.cover.as_ref().map(|cover| {
                        div()
                            .w(px(84.))
                            .h(px(52.))
                            .rounded_md()
                            .overflow_hidden()
                            .child(ui::cover(Some(cover), ObjectFit::Cover))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.title("分享到私信"))
                            .child(self.caption(draft.card.title.clone()).truncate())
                            .children(
                                recipient.map(|peer| self.caption(format!("收件人 {}", peer.name()))),
                            ),
                    )
                    .child(
                        self.header_button("cancel-message-share", "取消分享", IconName::X)
                            .on_click(cx.listener(|view, _, _, cx| view.open_inbox(cx))),
                    )
                    .children(recipient.map(|_| {
                        self.write_button("send-message-share", "确认发送")
                            .primary()
                            .on_click(cx.listener(|view, _, window, cx| view.send_share(window, cx)))
                    }))
            }))
            .child(
                div()
                    .flex_none()
                    .p_3()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("contacts-following")
                            .ghost()
                            .label("关注")
                            .selected(contacts.tab == ContactList::Following)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.contact_tab(ContactList::Following, window, cx)
                            })),
                    )
                    .child(
                        Button::new("contacts-fans")
                            .ghost()
                            .label("粉丝")
                            .selected(contacts.tab == ContactList::Fans)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.contact_tab(ContactList::Fans, window, cx)
                            })),
                    )
                    .when(contacts.tab == ContactList::Following, |bar| {
                        bar.child(
                            div()
                                .min_w(px(184.))
                                .flex_1()
                                .max_w(px(440.))
                                .child(Input::new(&contacts.search)),
                        )
                        .child(
                            self.header_button("search-contacts", "搜索", IconName::Search)
                                .on_click(cx.listener(|view, _, _, cx| view.search_contacts(cx))),
                        )
                        .children(uid.map(|uid| {
                            let label = if sharing.is_some() {
                                format!("选择 UID {uid}")
                            } else {
                                format!("私信 UID {uid}")
                            };
                            self.header_button("choose-contact-uid", &label, IconName::User)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.pick_contact(
                                        Peer::direct(uid, format!("UID {uid}"), None),
                                        window,
                                        cx,
                                    );
                                }))
                        }))
                    }),
            )
            .child(self.divider())
            .child(ui::virtual_list(
                "contacts-list",
                &contacts.people.rows,
                cx,
                |view, index, cx| {
                    let Screen::Contacts(contacts) = &view.screen else {
                        return None;
                    };
                    let row = if let Some(person) = contacts.people.items.get(index) {
                        let sharing = contacts.share.as_ref();
                        let recipient = sharing.and_then(|draft| draft.recipient.as_ref());
                        let uid = person.uid;
                        let peer = Peer::direct(uid, person.name.clone(), person.avatar.clone());
                        let chosen = recipient.is_some_and(|recipient| recipient.id() == peer.id());
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .p_2()
                            .rounded_md()
                            .bg(rgb(view.palette.surface))
                            .child(view.avatar(person.avatar.as_ref(), &person.name))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(view.title(person.name.clone()).truncate())
                                    .children(
                                        person
                                            .signature
                                            .as_ref()
                                            .map(|text| view.caption(text.clone()).truncate()),
                                    ),
                            )
                            .child(
                                view.write_button(
                                    ("contact", uid.get()),
                                    match (sharing.is_some(), chosen) {
                                        (true, true) => "已选择",
                                        (true, false) => "选择",
                                        (false, _) => "发私信",
                                    },
                                )
                                .selected(chosen)
                                .on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.pick_contact(peer.clone(), window, cx);
                                    },
                                )),
                            )
                            .into_any_element()
                    } else {
                        view.list_status(
                            &contacts.people,
                            "没有找到用户",
                            "加载更多用户",
                            "more-contacts",
                            Self::load_contacts,
                            cx,
                        )
                        .into_any_element()
                    };
                    Some(
                        div()
                            .px_3()
                            .pb_2()
                            .when(index == 0, |row| row.pt_3())
                            .child(row)
                            .into_any_element(),
                    )
                },
            ))
    }
}
