use std::num::NonZeroU32;

use app_core::{
    RequestError,
    accounts::{LoginTarget, Purpose},
    comments::{Action, Comment, EmoteChoice, EmotePackage, NewComment, Subject},
    history::SentComment,
    links::CommentAnchor,
    search::{Category, Filters, SearchItem},
};
use gpui_kit::{
    AppContext, Context, Entity, EntityId, FocusHandle, Focusable, PathPromptOptions, Subscription,
    ScrollHandle, Task, Window,
    base::input::{InlineToken, InputContent, InputEvent, InputState, TextareaState},
    component::WindowExt,
};

use super::{CommentCountChange, CommentsView, Id, Panel, ThreadTarget, format, scroll_to};
use ui_core::{
    services::LocalHistory,
    snapshot::{Load, Read},
};
use ui_kit::ui::{
    ConfirmAction, confirm,
    picture_input::{PictureInput, PictureSource},
};

pub(super) const MAX_PICTURES: usize = 9;
const MAX_LENGTH: usize = 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Picker {
    Emotes,
    Users,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Editor {
    Main,
    Reply,
}

#[derive(Clone, Copy)]
pub(super) enum Destination {
    Main,
    Reply(Id),
}

impl Destination {
    pub(super) fn editor(self) -> Editor {
        match self {
            Self::Main => Editor::Main,
            Self::Reply(_) => Editor::Reply,
        }
    }

    fn comment(self, active: Option<&ReplyTo>, input: &InputContent) -> Option<NewComment> {
        let reply = match self {
            Self::Main => None,
            Self::Reply(id) => Some(active.filter(|reply| reply.id == id)?),
        };
        let text = input.text().trim();
        let message = match reply {
            Some(reply) if reply.root != reply.id => format!("回复 @{} : {text}", reply.name),
            _ => text.to_owned(),
        };
        let mentions = input
            .tokens()
            .iter()
            .filter_map(|span| {
                let token = span.token();
                let id = token.id().strip_prefix("mention:")?.parse().ok()?;
                Some((token.text().strip_prefix('@')?.to_owned(), id))
            })
            .collect();
        Some(NewComment {
            message,
            reply_to: reply.map(ReplyTo::address),
            mentions,
            pictures: Vec::new(),
        })
    }
}

pub(super) struct Composers {
    main: Composer,
    inline: Composer,
    pub emotes: Read<Vec<EmotePackage>>,
    pub target: Option<ReplyTo>,
    pub report_input: Entity<InputState>,
    pub report: Option<Report>,
}

impl Composers {
    pub fn new(window: &mut Window, cx: &mut Context<CommentsView>) -> Self {
        Self {
            main: Composer::new(Editor::Main, window, cx),
            inline: Composer::new(Editor::Reply, window, cx),
            emotes: Read::Idle,
            target: None,
            report_input: cx.new(|cx| InputState::new(window, cx).placeholder("补充说明")),
            report: None,
        }
    }

    pub fn cancel_reply(&mut self) {
        self.target = None;
        self.inline.picture_import.take();
        self.inline.pictures.clear();
    }

    pub fn reset_account(&mut self) {
        self.cancel_reply();
        self.report = None;
        self.emotes = Read::Idle;
        self.main.reset_account();
        self.inline.reset_account();
    }

    pub fn for_editor(&self, editor: Editor) -> Option<&ReplyTo> {
        self.target.as_ref().filter(|_| editor == Editor::Reply)
    }

    pub fn replying_to(&self, id: Id) -> bool {
        self.target.as_ref().is_some_and(|target| target.id == id)
    }
}

impl std::ops::Index<Editor> for Composers {
    type Output = Composer;

    fn index(&self, editor: Editor) -> &Self::Output {
        match editor {
            Editor::Main => &self.main,
            Editor::Reply => &self.inline,
        }
    }
}

impl std::ops::IndexMut<Editor> for Composers {
    fn index_mut(&mut self, editor: Editor) -> &mut Self::Output {
        match editor {
            Editor::Main => &mut self.main,
            Editor::Reply => &mut self.inline,
        }
    }
}

pub(super) struct ReplyTo {
    pub root: Id,
    id: Id,
    pub name: String,
    pub author: Option<Id>,
}

impl ReplyTo {
    fn address(&self) -> (Id, Id) {
        (self.root, self.id)
    }
}

pub(super) struct Report {
    pub id: Id,
    pub author: Option<(Id, String)>,
    pub reason: Option<u32>,
}

pub(super) struct PictureImport {
    _task: Task<()>,
    queued: Vec<PictureInput>,
}

pub(super) struct Composer {
    pub input: Entity<TextareaState>,
    pub focus: FocusHandle,
    pub user_input: Entity<InputState>,
    pub notice: Option<String>,
    pub pictures: Vec<PictureSource>,
    pub picker: Option<Picker>,
    pub emote_scroll: ScrollHandle,
    pub emote_package: usize,
    pub emote_trigger: FocusHandle,
    pub reveal_emotes: bool,
    pub users: Option<Load<Vec<SearchItem>>>,
    pub picture_import: Option<PictureImport>,
    lookup: Option<Task<()>>,
    formula: Option<(InputContent, InputContent)>,
    input_blurs: u64,
    _events: [Subscription; 4],
}

pub(super) enum SendOrigin {
    Button,
    Shortcut,
}

#[derive(PartialEq, Eq)]
struct ComposerFocus {
    input: EntityId,
    input_blurs: u64,
}

struct Submission {
    editor: Editor,
    subject: Subject,
    input: InputContent,
    draft: NewComment,
    return_to_list: Option<ComposerFocus>,
    pictures: Vec<PictureSource>,
}

impl Composer {
    fn new(editor: Editor, window: &mut Window, cx: &mut Context<CommentsView>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .placeholder(match editor {
                    Editor::Main => "写评论…",
                    Editor::Reply => "写回复…",
                })
        });
        let focus = cx.focus_handle();
        let input_focus = input.focus_handle(cx);
        let events = [
            cx.on_blur(&input_focus, window, move |view, _, _| {
                let composer = &mut view.composers[editor];
                composer.input_blurs = composer.input_blurs.wrapping_add(1);
            }),
            cx.on_focus_in(&focus, window, |_, _, cx| cx.notify()),
            cx.on_focus_out(&focus, window, |_, _, _, cx| cx.notify()),
            cx.subscribe(&input, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        Self {
            input,
            focus,
            user_input: cx.new(|cx| InputState::new(window, cx).placeholder("搜索用户名")),
            notice: None,
            pictures: Vec::new(),
            picker: None,
            emote_scroll: ScrollHandle::new(),
            emote_package: 0,
            emote_trigger: cx.focus_handle(),
            reveal_emotes: false,
            users: None,
            picture_import: None,
            lookup: None,
            formula: None,
            input_blurs: 0,
            _events: events,
        }
    }

    pub fn reset_account(&mut self) {
        self.notice = None;
        self.picker = None;
        self.lookup.take();
        self.emote_scroll = ScrollHandle::new();
        self.emote_package = 0;
        self.reveal_emotes = false;
        self.users = None;
    }

    fn active_input(&self, window: &Window, cx: &Context<CommentsView>) -> Option<ComposerFocus> {
        self.input.focus_handle(cx).is_focused(window).then_some(ComposerFocus {
            input: self.input.entity_id(),
            input_blurs: self.input_blurs,
        })
    }

    pub fn math_on(&self, cx: &Context<CommentsView>) -> bool {
        self.formula
            .as_ref()
            .is_some_and(|(_, converted)| self.input.read(cx).content() == *converted)
    }
}

fn prepare_pictures(
    existing: &[PictureSource],
    inputs: Vec<PictureInput>,
) -> (Vec<PictureSource>, Option<String>) {
    let mut pictures = Vec::new();
    let mut notice = None;
    for input in inputs {
        if existing.len() + pictures.len() >= MAX_PICTURES {
            notice = Some(format!("最多添加 {MAX_PICTURES} 张图片。"));
            break;
        }
        match input.prepare() {
            Ok(source) if !existing.contains(&source) && !pictures.contains(&source) => {
                pictures.push(source);
            }
            Ok(_) => {}
            Err(error) => notice = Some(error),
        }
    }
    (pictures, notice)
}

const EMOTE_PREFIX: &str = "emote:";

fn emote_token(url: &str, text: &str) -> InlineToken {
    InlineToken::new(format!("{EMOTE_PREFIX}{url}"), text.to_owned())
}

pub(super) fn emote_url(token: &InlineToken) -> Option<&str> {
    token.id().strip_prefix(EMOTE_PREFIX).filter(|url| !url.is_empty())
}

impl CommentsView {
    pub(super) fn reply_to(&mut self, row: &Comment, window: &mut Window, cx: &mut Context<Self>) {
        if !self.composers.replying_to(row.id) {
            self.composers.inline = Composer::new(Editor::Reply, window, cx);
        }
        self.composers.target = Some(ReplyTo {
            root: row.root.unwrap_or(row.id),
            id: row.id,
            name: row.author.name.clone(),
            author: row.author.id,
        });
        self.composers[Editor::Reply].notice = None;
        self.composers[Editor::Reply]
            .input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(super) fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        scroll_to(&self.scroll.active().draft, window, cx);
        self.composers[Editor::Main]
            .input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(super) fn toggle_picker(
        &mut self,
        editor: Editor,
        picker: Picker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composers[editor].picker == Some(picker) {
            self.composers[editor].picker = None;
            self.composers[editor].lookup.take();
        } else {
            self.composers[editor].picker = Some(picker);
            match picker {
                Picker::Emotes => {
                    self.composers[editor].reveal_emotes = true;
                    window.focus(&self.composers[editor].emote_trigger, cx);
                    if matches!(self.composers.emotes, Read::Idle | Read::Failed(_)) {
                        self.fetch_emotes(cx);
                    }
                }
                Picker::Users => self.composers[editor]
                    .user_input
                    .update(cx, |input, cx| input.focus(window, cx)),
            }
        }
        cx.notify();
    }

    pub(super) fn dismiss_emotes(
        &mut self,
        editor: Editor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composer = &mut self.composers[editor];
        if composer.input.read(cx).is_composing() {
            cx.propagate();
            return;
        }
        composer.picker = None;
        window.focus(&composer.emote_trigger, cx);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn fetch_emotes(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let cookie = self.cookie();
        let task = cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { api.comments().comment_emote_packages(cookie.as_ref()) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.composers.emotes = result.into();
                cx.notify();
            });
        });
        self.composers.emotes = Read::Loading { _task: task };
        cx.notify();
    }

    pub(super) fn search_users(&mut self, editor: Editor, cx: &mut Context<Self>) {
        let term = self.composers[editor].user_input.read(cx).value().trim().to_owned();
        if term.is_empty() {
            self.composers[editor].lookup.take();
            self.composers[editor].users = None;
            cx.notify();
            return;
        }
        self.composers[editor].users = Some(Load::Loading);
        let api = self.api.clone();
        let cookie = self.cookie();
        self.composers[editor].lookup = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    api.search()
                        .search(
                            &term,
                            Category::User,
                            Filters::default(),
                            NonZeroU32::MIN,
                            cookie.as_ref(),
                        )
                        .map(|page| page.items)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.composers[editor].lookup.take();
                view.composers[editor].users = Some(result.into());
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn insert_emote(
        &mut self,
        editor: Editor,
        emote: &EmoteChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match emote {
            EmoteChoice::Image(image) => {
                self.insert_token(editor, emote_token(&image.url, &image.token), false, window, cx);
            }
            EmoteChoice::Text(text) => {
                self.composers[editor].input.update(cx, |input, cx| {
                    input.replace(text.clone(), window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            }
        }
    }

    pub(super) fn insert_mention(
        &mut self,
        editor: Editor,
        name: &str,
        id: Id,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_token(
            editor,
            InlineToken::new(format!("mention:{id}"), format!("@{name}")),
            true,
            window,
            cx,
        );
    }

    fn insert_token(
        &mut self,
        editor: Editor,
        token: InlineToken,
        space: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self.composers[editor].input.update(cx, |input, cx| {
            input.replace_with_token(token, window, cx)?;
            if space {
                input.insert(" ", window, cx);
            }
            input.focus(window, cx);
            Ok::<(), gpui_kit::base::input::InlineTokenError>(())
        });
        if let Err(error) = result {
            self.composers[editor].notice = Some(format!("无法插入到草稿。{error}"));
        } else if self.composers[editor].picker == Some(Picker::Users) {
            self.composers[editor].picker = None;
        }
        cx.notify();
    }

    pub(super) fn toggle_math(&mut self, editor: Editor, window: &mut Window, cx: &mut Context<Self>) {
        let original = self.composers[editor].input.read(cx).content();
        if self.composers[editor].math_on(cx)
            && let Some((original, _)) = self.composers[editor].formula.take()
        {
            self.composers[editor]
                .input
                .update(cx, |input, cx| input.set_value(original, window, cx));
        } else {
            let converted = convert_formula(&original);
            if converted == original {
                self.composers[editor].notice = Some("草稿中没有可转换的 $…$ 公式。".into());
            } else {
                self.composers[editor].notice = None;
                self.composers[editor].formula = Some((original, converted.clone()));
                self.composers[editor]
                    .input
                    .update(cx, |input, cx| input.set_value(converted, window, cx));
            }
        }
        cx.notify();
    }

    pub(super) fn choose_pictures(&mut self, editor: Editor, cx: &mut Context<Self>) {
        let composer = &mut self.composers[editor];
        if self.work.is_some()
            || composer.picture_import.is_some()
            || composer.pictures.len() >= MAX_PICTURES
        {
            return;
        }
        composer.notice = None;
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("添加评论图片".into()),
        });
        self.import_pictures(
            editor,
            async move {
                match prompt.await {
                    Ok(Ok(Some(paths))) => Ok(paths.into_iter().map(PictureInput::File).collect()),
                    Ok(Err(error)) => Err(format!("无法选择图片。{error}")),
                    _ => Ok(Vec::new()),
                }
            },
            cx,
        );
    }

    pub(super) fn paste_pictures(
        &mut self,
        editor: Editor,
        inputs: Vec<PictureInput>,
        cx: &mut Context<Self>,
    ) {
        if self.work.is_some() {
            return;
        }
        let composer = &mut self.composers[editor];
        if let Some(import) = &mut composer.picture_import {
            let remaining = MAX_PICTURES.saturating_sub(composer.pictures.len() + import.queued.len());
            if inputs.len() > remaining {
                composer.notice = Some(format!("最多添加 {MAX_PICTURES} 张图片。"));
                cx.notify();
            }
            import.queued.extend(inputs.into_iter().take(remaining));
        } else {
            composer.notice = None;
            self.import_pictures(editor, std::future::ready(Ok(inputs)), cx);
        }
    }

    fn import_pictures(
        &mut self,
        editor: Editor,
        selection: impl Future<Output = Result<Vec<PictureInput>, String>> + 'static,
        cx: &mut Context<Self>,
    ) {
        let composer = &mut self.composers[editor];
        let existing = composer.pictures.clone();
        let task = cx.spawn(async move |view, cx| {
            let (pictures, notice) = match selection.await {
                Ok(inputs) => {
                    cx.background_executor()
                        .spawn(async move { prepare_pictures(&existing, inputs) })
                        .await
                }
                Err(error) => (Vec::new(), Some(error)),
            };
            let _ = view.update(cx, |view, cx| {
                let composer = &mut view.composers[editor];
                composer.pictures.extend(pictures);
                if notice.is_some() {
                    composer.notice = notice;
                }
                if let Some(import) = composer.picture_import.take()
                    && !import.queued.is_empty()
                {
                    view.import_pictures(editor, std::future::ready(Ok(import.queued)), cx);
                }
                cx.notify();
            });
        });
        composer.picture_import = Some(PictureImport { _task: task, queued: Vec::new() });
        cx.notify();
    }

    pub(super) fn send(
        &mut self,
        destination: Destination,
        origin: SendOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = destination.editor();
        if self.request.is_some()
            || self.thread_request.is_some()
            || self.work.is_some()
            || self.composers[editor].picture_import.is_some()
        {
            return;
        }
        if self.sync_reader(cx) {
            self.composers[editor].notice = Some("主账号已切换，请确认后再发送。".into());
            cx.notify();
            return;
        }
        let draft = self.composers[editor].input.read(cx).content();
        let message = draft.text().trim();
        if message.is_empty() && self.composers[editor].pictures.is_empty() {
            self.composers[editor].notice = Some("请输入评论或添加图片。".into());
            cx.notify();
            return;
        }
        let Some(comment) = destination.comment(self.composers.target.as_ref(), &draft) else {
            return;
        };
        if comment.message.chars().count() > MAX_LENGTH {
            self.composers[editor].notice = Some("评论最多 1000 个字。".into());
            cx.notify();
            return;
        }
        let Some(subject) = self.subject() else {
            return;
        };
        self.send_draft(
            Submission {
                editor,
                subject,
                input: draft,
                draft: comment,
                pictures: self.composers[editor].pictures.clone(),
                return_to_list: match origin {
                    SendOrigin::Button => None,
                    SendOrigin::Shortcut => self.composers[editor].active_input(window, cx),
                },
            },
            window,
            cx,
        );
    }

    fn offer_draft_login(
        &self,
        target: LoginTarget,
        submission: Submission,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        (self.integrations.offer_login)(
            target,
            window,
            cx,
            Box::new(move |view, window, cx| view.send_draft(submission, window, cx)),
        );
    }

    fn send_draft(&mut self, mut submission: Submission, window: &mut Window, cx: &mut Context<Self>) {
        if self.work.is_some() || self.subject() != Some(submission.subject) {
            return;
        }
        self.sync_reader(cx);
        let (account, uid) = match &self.reader {
            Ok(reader) => match (&reader.writer, self.uid()) {
                (Some(account), Some(uid)) => (account.clone(), uid),
                _ => {
                    let target = LoginTarget::for_account(Purpose::Main, self.uid());
                    self.offer_draft_login(target, submission, window, cx);
                    return;
                }
            },
            Err(error) => {
                self.notice = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        let editor = submission.editor;
        let api = self.api.clone();
        let record = self.prefs.record_sent;
        let check = self.interactions.check_visibility;
        self.composers[editor].notice = Some("正在发送…".into());
        self.work = Some(cx.spawn_in(window, async move |view, cx| {
            let (submission, result) = cx
                .background_executor()
                .spawn(async move {
                    let result = (|| {
                        for picture in submission.pictures.iter().skip(submission.draft.pictures.len()) {
                            submission
                                .draft
                                .pictures
                                .push(api.comments().upload_comment_picture(picture.path(), &account)?);
                        }
                        api.comments().post_comment(
                            submission.subject,
                            submission.draft.clone(),
                            &account,
                        )
                    })();
                    (submission, result)
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.work.take();
                match result {
                    Ok(row) => {
                        view.change_comment_count(submission.subject, CommentCountChange::Added, cx);
                        let return_to_list = submission.return_to_list.is_some_and(|focus| {
                            view.composers[editor].active_input(window, cx) == Some(focus)
                        });
                        view.composers[editor].notice = None;
                        if view.composers.for_editor(editor).map(ReplyTo::address)
                            == submission.draft.reply_to
                            && view.composers[editor].input.read(cx).content() == submission.input
                            && view.composers[editor].pictures == submission.pictures
                        {
                            view.composers[editor]
                                .input
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            if editor == Editor::Reply {
                                view.composers.target = None;
                            }
                            view.composers[editor].pictures.clear();
                            view.composers[editor].formula = None;
                            view.composers[editor].picker = None;
                        }
                        let Some(row) = row else {
                            if return_to_list {
                                view.focus_keyboard_list(window, cx);
                            }
                            view.notice =
                                Some("已发送评论。哔哩哔哩未返回评论详情，可刷新查看。".into());
                            cx.notify();
                            return;
                        };
                        let id = row.id;
                        let anchor = CommentAnchor { id, root: row.root };
                        view.notice = None;
                        if record {
                            let entry = SentComment {
                                id,
                                link: view.link_for(&row).to_string(),
                                message: row.message.clone(),
                                created_at: row.posted_at,
                            };
                            if let Err(error) = cx.global::<LocalHistory>().store().and_then(|store| {
                                store
                                    .record_sent_comment(uid, &entry)
                                    .map_err(|error| error.to_string())
                            }) {
                                view.notice = Some(format!("已发送评论。无法保存记录。{error}"));
                            }
                        }
                        if view.uid() == Some(uid) && view.subject() == Some(submission.subject) {
                            view.sent.index.record(anchor);
                            if let super::Filter::Ready(rows) = &mut view.sent.filter
                                && row.root.is_none()
                                && !rows.iter().any(|item| item.id == row.id)
                            {
                                rows.insert(0, row.clone());
                            } else if matches!(
                                view.sent.filter,
                                super::Filter::Loading { .. } | super::Filter::Failed
                            ) {
                                view.load_sent(cx);
                            }
                        }
                        if view.uid() == Some(uid)
                            && !view.show_sent_comment(row, cx)
                            && view.notice.is_none()
                        {
                            window.push_notification("已发送评论", cx);
                        }
                        if return_to_list {
                            view.keyboard.reset();
                            view.focus_keyboard_list(window, cx);
                        }
                        if check {
                            view.check_visibility(anchor, true, cx);
                        }
                    }
                    Err(RequestError::SignIn(message)) => {
                        view.composers[editor].notice = Some(message);
                        let target = LoginTarget::for_account(Purpose::Main, Some(uid));
                        view.offer_draft_login(target, submission, window, cx);
                    }
                    Err(error) => view.composers[editor].notice = Some(format!("发送失败。{error}")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn show_sent_comment(&mut self, row: Comment, cx: &mut Context<Self>) -> bool {
        let id = row.id;
        if let Some(root) = row.root {
            self.edit_comment(root, |row| row.reply_count = row.reply_count.saturating_add(1));
            if let Panel::Thread(thread) = &mut self.panel
                && thread.root == root
                && let Load::Ready(replies) = &mut thread.data
            {
                replies.insert_posted(row);
                thread.invalidate();
                thread.mode = super::ThreadMode::List;
                self.select(id);
            } else {
                self.open_thread(
                    super::Thread::new(root, Some(ThreadTarget::Posted(Box::new(row)))),
                    cx,
                );
                return false;
            }
        } else if (matches!(self.panel, Panel::Comments) || self.inline_thread().is_some())
            && let Load::Ready(page) = &mut self.page
        {
            if !page.items.iter().any(|row| row.id == id) {
                let index = page.items.iter().take_while(|row| row.pin.is_some()).count();
                page.items.insert(index, row);
            }
            self.select(id);
        } else {
            self.open_anchor(app_core::links::CommentAnchor { id, root: None }, cx);
            return false;
        }
        true
    }

    pub(super) fn confirm_delete(
        &mut self,
        id: Id,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const PREVIEW_LENGTH: usize = 80;
        if self.work.is_some() {
            return;
        }
        let text = message.trim();
        let detail = text.lines().next().map(|line| {
            let end = line
                .char_indices()
                .nth(PREVIEW_LENGTH)
                .map_or(line.len(), |(index, _)| index);
            if end == text.len() {
                line.to_owned().into()
            } else {
                format!("{}…", &line[..end]).into()
            }
        });
        let response = confirm(window, cx, "删除这条评论？", detail, ConfirmAction::Danger("删除"));
        self.work = Some(cx.spawn_in(window, async move |view, cx| {
            let confirmed = response.recv().await == Ok(true);
            let _ = view.update_in(cx, |view, window, cx| {
                view.work.take();
                if confirmed {
                    view.action(id, Action::Delete, window, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn start_report(
        &mut self,
        id: Id,
        author: Option<(Id, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.writer(cx).is_none() {
            return;
        }
        self.composers.report = Some(Report { id, author, reason: None });
        self.composers
            .report_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        scroll_to(&self.scroll.active().draft, window, cx);
        cx.notify();
    }

    pub(super) fn report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&Report { id, reason: Some(reason), .. }) = self.composers.report.as_ref() else {
            self.notice = Some("请选择举报原因。".into());
            cx.notify();
            return;
        };
        let detail = self.composers.report_input.read(cx).value().trim().to_owned();
        if matches!(reason, 0 | 22) && detail.is_empty() {
            self.notice = Some("请填写举报说明。".into());
            cx.notify();
            return;
        }
        self.action(id, Action::Report { reason, detail }, window, cx);
    }
}

fn convert_formula(original: &InputContent) -> InputContent {
    let text = original.text();
    let mut output = String::new();
    let mut tokens = Vec::new();
    let mut end = 0;
    for span in original.tokens() {
        let range = span.range();
        output.push_str(&format::unicode_math(&text[end..range.start]));
        let start = output.len();
        output.push_str(&text[range.clone()]);
        tokens.push((start..output.len(), span.token().clone()));
        end = range.end;
    }
    output.push_str(&format::unicode_math(&text[end..]));
    tokens
        .into_iter()
        .try_fold(InputContent::new(output), |content, (range, token)| {
            content.with_token(range, token)
        })
        .unwrap_or_else(|_| original.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{ClipboardEntry, ClipboardItem, ClipboardString, Image, ImageFormat};

    fn screenshot() -> Image {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 3)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        Image::from_bytes(ImageFormat::Png, bytes.into_inner())
    }

    #[test]
    fn image_paste_uses_the_remaining_comment_slots_and_skips_caption_text() {
        let item = ClipboardItem {
            entries: vec![
                ClipboardEntry::String(ClipboardString::new("图片说明".into())),
                ClipboardEntry::Image(screenshot()),
                ClipboardEntry::Image(screenshot()),
            ],
        };
        let existing = (0..MAX_PICTURES - 1)
            .map(|_| PictureInput::Image(screenshot()).prepare().unwrap())
            .collect::<Vec<_>>();
        let inputs = PictureInput::from_clipboard(&item).unwrap();
        assert_eq!(inputs.len(), 2);
        let (added, notice) = prepare_pictures(&existing, inputs);
        assert_eq!(added.len(), 1);
        assert!(notice.is_some());
    }

    #[test]
    fn file_selection_and_paste_share_deduplication_and_keep_valid_images_on_error() {
        let file = PictureInput::Image(screenshot()).prepare().unwrap();
        let path = file.path().to_owned();
        let inputs = vec![
            PictureInput::File(path.clone()),
            PictureInput::File(path.clone()),
            PictureInput::Image(Image::empty()),
            PictureInput::File("invalid.txt".into()),
        ];
        let (added, notice) = prepare_pictures(&[], inputs);
        assert_eq!(added.len(), 1);
        assert!(notice.is_some());
        let (duplicates, notice) = prepare_pictures(&added, vec![PictureInput::File(path)]);
        assert!(duplicates.is_empty());
        assert!(notice.is_none());
    }

    fn target(root: u64, id: u64) -> ReplyTo {
        ReplyTo {
            root: Id::new(root).unwrap(),
            id: Id::new(id).unwrap(),
            name: "小明".into(),
            author: None,
        }
    }

    #[test]
    fn top_level_comment_ignores_an_open_inline_editor() {
        let active = target(5, 8);
        let input = InputContent::new(" 顶部草稿 ");
        let comment = Destination::Main.comment(Some(&active), &input).unwrap();
        assert_eq!(comment.reply_to, None);
        assert_eq!(comment.message, "顶部草稿");
    }

    #[test]
    fn emote_tokens_and_plain_text_faces_survive_comment_and_reply_submission() {
        let first = "[doge_金箍]";
        let second = "[热词系列_三连]";
        let text = format!("{first}{second}( ゜- ゜)つロ");
        let input = InputContent::new(text.clone())
            .with_token(0..first.len(), emote_token("https://i0.hdslb.com/first.png", first))
            .unwrap()
            .with_token(
                first.len()..first.len() + second.len(),
                emote_token("https://i0.hdslb.com/second.png", second),
            )
            .unwrap();
        assert_eq!(emote_url(input.tokens()[0].token()), Some("https://i0.hdslb.com/first.png"));
        assert_eq!(emote_url(input.tokens()[1].token()), Some("https://i0.hdslb.com/second.png"));
        let comment = Destination::Main.comment(None, &input).unwrap();
        assert_eq!(comment.message, text);
        assert!(comment.mentions.is_empty());
        assert!(comment.pictures.is_empty());
        let active = target(5, 8);
        let reply = Destination::Reply(active.id).comment(Some(&active), &input).unwrap();
        assert_eq!(reply.message, format!("回复 @小明 : {text}"));
        assert!(reply.mentions.is_empty());
    }

    #[test]
    fn inline_reply_keeps_root_and_clicked_parent() {
        for (active, expected) in [(target(5, 5), "你好"), (target(5, 8), "回复 @小明 : 你好")] {
            let input = InputContent::new(" 你好 ");
            let comment = Destination::Reply(active.id).comment(Some(&active), &input).unwrap();
            assert_eq!(comment.reply_to, Some(active.address()));
            assert_eq!(comment.message, expected);
        }
    }

    #[test]
    fn queued_reply_action_cannot_post_after_cancel_or_target_switch() {
        let first = target(5, 8);
        let second = target(5, 9);
        let input = InputContent::new("只回复第一位");
        let destination = Destination::Reply(first.id);
        assert!(destination.comment(None, &input).is_none());
        assert!(destination.comment(Some(&second), &input).is_none());
    }
}
