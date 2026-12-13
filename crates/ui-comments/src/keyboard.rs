use app_core::comments::{Comment, Sort, Vote};
use gpui_kit::{Context, FocusHandle, Subscription, Window};

use ui_core::{
    shortcuts::{CommentCommand, MovePlayerPane},
    snapshot::Load,
};

use super::{CommentsView, Id, Panel, thread};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Feed,
    Replies(Id),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Row {
    id: Id,
    section: Section,
}

#[derive(Clone, Copy)]
struct Cursor {
    row: Row,
    reveal: bool,
}

pub(super) enum ReplyTarget {
    Thread(Id),
    Branch(Id),
}

pub(super) struct KeyboardList {
    cursor: Option<Cursor>,
    advancing: Option<Section>,
    _focus_events: [Subscription; 2],
}

impl KeyboardList {
    pub(super) fn new(focus: &FocusHandle, window: &mut Window, cx: &mut Context<CommentsView>) -> Self {
        Self {
            cursor: None,
            advancing: None,
            _focus_events: [
                cx.on_focus(focus, window, |_, _, cx| cx.notify()),
                cx.on_blur(focus, window, |view, _, cx| {
                    view.keyboard.advancing = None;
                    cx.notify();
                }),
            ],
        }
    }

    fn row(&self) -> Option<Row> {
        self.cursor.map(|cursor| cursor.row)
    }

    fn select(&mut self, row: Row, reveal: bool) {
        self.cursor = Some(Cursor { row, reveal });
    }

    pub(super) fn clear_reveal(&mut self) {
        if let Some(cursor) = &mut self.cursor {
            cursor.reveal = false;
        }
    }

    pub(super) fn request_reveal(&mut self) -> bool {
        if let Some(cursor) = &mut self.cursor {
            cursor.reveal = true;
            true
        } else {
            false
        }
    }

    pub(super) fn cancel_advance(&mut self) {
        self.advancing = None;
    }

    pub(super) fn reset(&mut self) {
        self.cursor = None;
        self.cancel_advance();
    }
}

impl CommentsView {
    pub fn set_shortcut_hints(
        &mut self,
        hints: ui_kit::ui::keycaps::FixedHints,
        cx: &mut Context<Self>,
    ) {
        if !self.shortcut_hints.is_empty() || !hints.is_empty() {
            self.shortcut_hints = hints;
            cx.notify();
        }
    }

    pub fn command_available(&self, command: CommentCommand, window: &Window) -> bool {
        if !self.keyboard_focus.is_focused(window) || matches!(self.panel, Panel::Blocked) {
            return false;
        }
        let idle = self.work.is_none();
        match command {
            CommentCommand::Previous | CommentCommand::Next => self.keyboard.row().is_some(),
            CommentCommand::Compose | CommentCommand::Sort => idle,
            CommentCommand::Reply => idle && self.keyboard.row().is_some(),
            CommentCommand::Like => {
                idle && self.keyboard.row().is_some()
                    && self.request.is_none()
                    && self.thread_request.is_none()
            }
            CommentCommand::ToggleReplies => {
                idle && ui_core::shortcuts::has_context(
                    window,
                    ui_core::shortcuts::COMMENT_REPLIES_CONTEXT,
                )
            }
            CommentCommand::OpenPicture => {
                idle && self.keyboard.row().is_some_and(|current| {
                    self.keyboard_rows()
                        .into_iter()
                        .any(|(id, row)| id == current && self.can_open_picture(row.comment))
                })
            }
        }
    }

    fn can_open_picture(&self, comment: &Comment) -> bool {
        !comment.pictures.is_empty() && (!comment.folded || self.expanded.contains(&comment.id))
    }

    pub fn focus_keyboard_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keyboard_focus.focus(window, cx);
        self.sync_keyboard(window);
        if self.keyboard.request_reveal() {
            cx.notify();
        } else {
            self.scroll_to_top(window, cx);
        }
    }

    pub(super) fn displayed_feed(&self) -> Vec<&Comment> {
        self.feed_entries().into_iter().map(|(_, row)| row).collect()
    }

    fn keyboard_rows(&self) -> Vec<(Row, thread::Row<'_>)> {
        if matches!(self.panel, Panel::Blocked) {
            return Vec::new();
        }
        let mut rows = Vec::new();
        let thread = self.inline_thread();
        for comment in self.displayed_feed() {
            rows.push((
                Row { id: comment.id, section: Section::Feed },
                thread::Row { comment, depth: 0, branch: false },
            ));
            if let Some(thread) = thread.filter(|thread| thread.root == comment.id)
                && let Load::Ready(data) = &thread.data
            {
                rows.extend(thread.display_rows(self).iter().map(|row| {
                    (
                        Row { id: row.id, section: Section::Replies(thread.root) },
                        thread::Row {
                            comment: &data.replies.items[row.index],
                            depth: row.depth,
                            branch: row.branch,
                        },
                    )
                }));
            }
        }
        rows
    }

    pub(super) fn sync_keyboard(&mut self, window: &Window) -> Option<ReplyTarget> {
        if !self.keyboard_focus.is_focused(window) {
            return None;
        }
        let rows = self.keyboard_rows();
        let current = self.keyboard.row();
        let position = rows.iter().position(|(row, _)| Some(*row) == current);
        let lost_row = current.is_some() && position.is_none();
        let advance = self.keyboard.advancing.filter(|section| {
            !lost_row
                && match section {
                    Section::Feed => self.request.is_none(),
                    Section::Replies(_) => self.thread_request.is_none(),
                }
        });
        let next = advance.and_then(|section| {
            rows.get(position.map_or(0, |index| index + 1))
                .filter(|(row, _)| row.section == section)
        });
        let selected = next.or_else(|| position.map(|index| &rows[index])).or_else(|| {
            rows.iter()
                .find(|(row, _)| Some(row.id) == self.selected)
                .or_else(|| {
                    let Section::Replies(root) = current?.section else {
                        return None;
                    };
                    rows.iter().find(|(row, _)| row.id == root)
                })
                .or_else(|| rows.first())
        });
        let reply_target = selected.and_then(|(_, row)| self.reply_target(row));
        let selected = selected.map(|(row, _)| *row);
        let advanced = next.is_some();
        if lost_row || advance.is_some() {
            self.keyboard.cancel_advance();
        }
        if advanced || position.is_none() {
            self.keyboard.cursor = selected.map(|row| Cursor {
                row,
                reveal: advanced || window.last_input_was_keyboard(),
            });
        }
        reply_target
    }

    fn reply_target(&self, row: &thread::Row<'_>) -> Option<ReplyTarget> {
        if self.work.is_some() {
            None
        } else if self.can_open_replies(row.comment) {
            Some(ReplyTarget::Thread(row.comment.id))
        } else {
            row.branch.then_some(ReplyTarget::Branch(row.comment.id))
        }
    }

    pub(super) fn keyboard_command(
        &mut self,
        command: CommentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.keyboard_focus.is_focused(window) || matches!(self.panel, Panel::Blocked) {
            cx.propagate();
            return;
        }
        if command != CommentCommand::Next {
            self.keyboard.cancel_advance();
        }
        let reply_target = self.sync_keyboard(window);
        match command {
            CommentCommand::Previous | CommentCommand::Next => {
                self.move_keyboard(command == CommentCommand::Next, window, cx);
            }
            CommentCommand::Compose => {
                if self.work.is_none() {
                    self.focus_composer(window, cx);
                }
            }
            CommentCommand::Sort => {
                if self.work.is_none() {
                    let sort = if self.sort == Sort::Hot {
                        Sort::New
                    } else {
                        Sort::Hot
                    };
                    self.sort_page(sort, cx);
                }
            }
            CommentCommand::ToggleReplies => match reply_target {
                Some(ReplyTarget::Thread(id)) => self.open_thread_from_list(id, window, cx),
                Some(ReplyTarget::Branch(id)) => self.toggle_reply_branch(id, cx),
                None => cx.propagate(),
            },
            CommentCommand::OpenPicture | CommentCommand::Like | CommentCommand::Reply => {
                let Some((_, row)) = self
                    .keyboard_rows()
                    .into_iter()
                    .find(|(row, _)| Some(*row) == self.keyboard.row())
                else {
                    return;
                };
                let comment = row.comment;
                match command {
                    CommentCommand::OpenPicture
                        if self.work.is_none() && self.can_open_picture(comment) =>
                    {
                        super::pictures::open(comment.pictures.clone().into(), 0, window, cx);
                    }
                    CommentCommand::Like => self.vote(comment.id, comment.vote, Vote::Like, window, cx),
                    CommentCommand::Reply if self.work.is_none() => {
                        let comment = comment.clone();
                        self.reply_to(&comment, window, cx)
                    }
                    _ => {}
                }
            }
        }
    }

    fn move_keyboard(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.keyboard_rows();
        let current = self.keyboard.row();
        let index = rows.iter().position(|(row, _)| Some(*row) == current);
        let next_index = match index {
            Some(index) if forward => Some(index + 1),
            Some(index) => index.checked_sub(1),
            None => Some(0),
        };
        let next = next_index.and_then(|index| rows.get(index).map(|(row, _)| *row));
        let more = if forward {
            self.more_rows_after(current, next)
        } else {
            None
        };
        if let Some(section) = more {
            if self.work.is_none() && !self.sync_reader(cx) {
                match section {
                    Section::Feed if self.request.is_none() => self.load_page(false, cx),
                    Section::Replies(_) if self.thread_request.is_none() => self.load_thread(cx),
                    _ => {}
                }
                self.keyboard.advancing = Some(section);
            }
        } else if let Some(row) = next {
            self.keyboard.advancing = None;
            self.keyboard.select(row, true);
            cx.notify();
        } else if !forward && self.player_pane {
            window.dispatch_action(Box::new(MovePlayerPane::Up), cx);
        }
    }

    fn more_rows_after(&self, current: Option<Row>, next: Option<Row>) -> Option<Section> {
        if let (Some(row), Some(thread)) = (current, self.inline_thread())
            && (row.id == thread.root || row.section == Section::Replies(thread.root))
            && next.is_none_or(|row| row.section != Section::Replies(thread.root))
            && matches!(&thread.data, Load::Ready(data) if data.replies.next.is_some())
        {
            return Some(Section::Replies(thread.root));
        }
        if next.is_none() && self.next_offset().is_some() {
            return Some(Section::Feed);
        }
        None
    }

    pub(super) fn keyboard_row_focused(&self, id: Id, window: &Window) -> bool {
        self.keyboard_focus.is_focused(window) && self.keyboard.row().is_some_and(|row| row.id == id)
    }

    pub(super) fn keyboard_thread_focused(&self, window: &Window) -> bool {
        self.keyboard_focus.is_focused(window)
            && self.inline_thread().is_some_and(|thread| {
                self.keyboard.row().is_some_and(|row| {
                    row.id == thread.root || row.section == Section::Replies(thread.root)
                })
            })
    }

    pub(super) fn keyboard_row_to_reveal(&self, window: &Window) -> Option<Id> {
        self.keyboard
            .cursor
            .filter(|cursor| cursor.reveal && self.keyboard_focus.is_focused(window))
            .map(|cursor| cursor.row.id)
    }

    pub(super) fn keyboard_reveal_marker(&self, id: Id, cx: &Context<Self>) -> gpui_kit::Canvas<()> {
        self.reveal_marker(self.scroll.active().target.clone(), cx, move |view, window| {
            if view.keyboard_row_to_reveal(window) != Some(id) {
                return false;
            }
            view.keyboard.clear_reveal();
            true
        })
    }
}
