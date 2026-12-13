use super::*;
use crate::{LiveVisit, PlaybackSurface, shutdown};
use gpui_kit::{TestAppContext, TestDispatcher, component::Root};
use ui_core::{incognito::Incognito, services::CurrentSettings};

#[test]
fn player_chat_preserves_sidebar_replies_and_newer_drafts() {
    let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
    cx.update(gpui_kit::init);
    let cx = cx.add_empty_window();
    cx.update(|window, cx| {
        cx.set_global(Incognito::Off);
        let timer = shutdown::init(window, cx);
        let id = NonZeroU64::MIN;
        let live = cx.new(|cx| {
            LiveView::restore_with_snapshot(
                LiveVisit::Open(id),
                None,
                Default::default(),
                timer,
                window,
                cx,
            )
        });
        live.update(cx, |view, cx| {
            view.chat.session.reply =
                Some((DanmakuSender { uid: id, name: "观众".into() }, ReplyTo { uid: id, id: None }));
            view.chat
                .composer
                .update(cx, |input, cx| input.set_value("回复", window, cx));
            view.chat
                .player_input
                .update(cx, |input, cx| input.set_value("新草稿", window, cx));
            let sent = ChatPost::Player(" 旧草稿 ".into());
            assert!(matches!(
                sent.outgoing(),
                OutgoingDanmaku::Text { message: "旧草稿", reply: None }
            ));
            view.chat_sent(sent, window, cx);
            assert_eq!(view.chat.player_input.read(cx).value().as_ref(), "新草稿");
            view.chat_sent(ChatPost::Player("新草稿".into()), window, cx);
            assert!(view.chat.player_input.read(cx).value().is_empty());
            assert_eq!(view.chat.composer.read(cx).value().as_ref(), "回复");
            assert!(view.chat.session.reply.is_some());
        });
    });
}

#[test]
fn player_chat_switches_to_a_popup_and_restores_trigger_focus() {
    let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(Incognito::Off);
        cx.set_global(CurrentSettings(Default::default()));
    });
    let mut live = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        ui_kit::ui::theme::apply(Default::default(), window, ".SystemUIFont", cx);
        let timer = shutdown::init(window, cx);
        let view = cx.new(|cx| {
            let mut view = LiveView::restore_with_snapshot(
                LiveVisit::Open(NonZeroU64::MIN),
                None,
                Default::default(),
                timer,
                window,
                cx,
            );
            view.surface = PlaybackSurface::Page;
            view.width = 1200.;
            view.height = 700.;
            view
        });
        live = Some(view.clone());
        Root::new(view, window, cx)
    });
    let live = live.unwrap();
    cx.run_until_parked();
    cx.update(|window, cx| {
        live.update(cx, |view, cx| {
            assert!(view.chat.player_focus.scope.is_rendered(window));
            assert!(!view.chat.player_focus.trigger.is_rendered(window));
            view.width = 560.;
            cx.notify();
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        live.update(cx, |view, cx| {
            assert!(view.chat.player_focus.trigger.is_rendered(window));
            assert!(!view.chat.player_focus.scope.is_rendered(window));
            view.focus_player_chat(window, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        live.update(cx, |view, cx| {
            assert!(view.chat.player_focus.scope.is_rendered(window));
            assert!(view.dismiss_player(window, cx));
            assert!(view.chat.player_focus.trigger.is_focused(window));
        });
    });
}
