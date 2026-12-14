use std::{collections::HashSet, io::Cursor, sync::Arc};

use app_core::{
    Application,
    comments::{Comment, Replies, ReplyExport, Sort, Subject},
};
use gpui_kit::{
    Anchor, App, AsyncWindowContext, ClipboardItem, Context, Image, ImageFormat, Task, WeakEntity,
    Window,
    component::{
        WindowExt,
        button::Button,
        menu::{PopupMenu, PopupMenuItem},
        notification::{Notification, NotificationDelivery},
    },
    div,
    prelude::*,
};
use http::HeaderValue;
use image::{ImageReader, RgbaImage};

use super::{CommentsView, Id, comment_visible, format};
use ui_core::{preferences::CommentPrefs, snapshot::Load};
use ui_kit::ui::export::{self, ExportRow};

const LABEL: &str = "导出长图";

#[derive(Clone, Copy)]
enum Scope {
    Loaded,
    Fetch,
}

enum Phase {
    Fetching { loaded: usize, total: u64 },
    Rendering,
}

pub(super) struct Progress {
    phase: Phase,
    task: Option<Task<()>>,
}

impl Render for Progress {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let message = match self.phase {
            Phase::Fetching { loaded, total } => format!("正在拉取回复（{loaded}/{total}）…"),
            Phase::Rendering => "正在生成评论长图…".to_owned(),
        };
        div().text_sm().child(message)
    }
}

struct ExportRequest {
    api: Application,
    subject: Subject,
    cookie: Option<HeaderValue>,
    root: Comment,
    replies: ReplyExport,
    sort: Sort,
    scope: Scope,
    title: String,
    footer: Option<String>,
    prefs: CommentPrefs,
    blocked: HashSet<Id>,
    description: Option<String>,
}

struct Exported {
    image: Arc<Image>,
    replies: usize,
}

pub(super) fn menu(
    menu: PopupMenu,
    view: &WeakEntity<CommentsView>,
    row: &Comment,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = view.upgrade() else {
        return menu;
    };
    let comments = entity.read(cx);
    let (sort, loaded, total) = comments.export_snapshot(row);
    let missing =
        loaded.is_none_or(|replies| replies.next.is_some() && replies.items.len() < ReplyExport::LIMIT);
    let scope = if row.root.is_none() {
        Scope::Fetch
    } else {
        Scope::Loaded
    };
    if row.root.is_some() || !missing || total <= ReplyExport::QUICK_LIMIT {
        return menu.item(export_action(LABEL.into(), scope, view, row));
    }

    let count = loaded.map_or(0, |replies| {
        replies.items.iter().filter(|reply| comments.visible(reply)).count()
    });
    let loaded_label = if count == 0 {
        "只导出主评论".into()
    } else {
        format!("导出已加载回复（{count} 条）")
    };
    let limit = ReplyExport::LIMIT;
    let fetch_label = if total > limit as u64 {
        match sort {
            Sort::Hot => format!("拉取最多 {limit} 条并按热度导出"),
            Sort::New => format!("拉取最多 {limit} 条并按时间导出"),
        }
    } else {
        format!("拉取并导出全部（{total} 条）")
    };
    let view = view.clone();
    let row = row.clone();
    menu.submenu(LABEL, window, cx, move |menu, _, _| {
        menu.item(export_action(loaded_label.clone(), Scope::Loaded, &view, &row))
            .item(export_action(fetch_label.clone(), Scope::Fetch, &view, &row))
    })
}

fn export_action(
    label: String,
    scope: Scope,
    view: &WeakEntity<CommentsView>,
    row: &Comment,
) -> PopupMenuItem {
    let view = view.clone();
    let row = row.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let _ = view.update(cx, |view, cx| view.start_export(row.clone(), scope, window, cx));
    })
}

impl CommentsView {
    fn export_snapshot<'a>(&'a self, row: &Comment) -> (Sort, Option<&'a Replies>, u64) {
        let thread = self.inline_thread().filter(|thread| thread.root == row.id);
        let loaded = thread.and_then(|thread| match &thread.data {
            Load::Ready(data) => Some(&data.replies),
            _ => None,
        });
        let sort = thread.map_or(Sort::New, |thread| thread.sort);
        let total = loaded.map_or(row.reply_count, |replies| replies.root.reply_count);
        (sort, loaded, total)
    }

    fn start_export(
        &mut self,
        root: Comment,
        scope: Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .export
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .is_some_and(|job| job.read(cx).task.is_some())
        {
            window.push_notification("评论长图正在导出。", cx);
            return;
        }
        let Some(content) = self.content() else {
            return;
        };
        let (sort, loaded, total) = self.export_snapshot(&root);
        let replies = ReplyExport::new(&root, loaded);
        let phase = match (scope, replies.next_page()) {
            (Scope::Fetch, Ok(Some(_))) => Phase::Fetching {
                loaded: replies.loaded_count(),
                total: total.min(ReplyExport::LIMIT as u64),
            },
            _ => Phase::Rendering,
        };
        let request = ExportRequest {
            api: self.api.clone(),
            subject: content.subject,
            cookie: self.cookie(),
            replies,
            sort,
            scope,
            title: content.title.clone(),
            footer: self.interactions.image_source.then(|| self.link_for(&root).to_string()),
            prefs: self.prefs.clone(),
            blocked: self
                .blocked
                .iter()
                .map(|author| author.uid)
                .chain(self.platform.0.iter().copied())
                .collect(),
            description: self.source.is_none().then(|| content.description.clone()),
            root,
        };
        let job = cx.new(|_| Progress { phase, task: None });
        self.export = Some(job.downgrade());
        let key = ("comment-export", job.entity_id());
        let name = format!("评论-{}.png", request.root.id);
        job.update(cx, |progress, cx| {
            progress.task = Some(cx.spawn_in(window, async move |job, cx| {
                let result = request.generate(&job, cx).await;
                let _ = job.update_in(cx, |progress, window, cx| {
                    progress.task.take();
                    window.remove_notification1::<Progress>(key, cx);
                    match result {
                        Ok(result) => offer_save(result, name, window, cx),
                        Err(error) => window.push_notification(
                            Notification::error(format!("无法导出评论长图。{error}"))
                                .delivery(NotificationDelivery::InApp),
                            cx,
                        ),
                    }
                });
            }));
        });
        let cancel = job.downgrade();
        let close = job.downgrade();
        window.push_notification(
            Notification::new()
                .id1::<Progress>(key)
                .placement(Anchor::BottomRight)
                .delivery(NotificationDelivery::InApp)
                .content(move |_, _, _| job.clone().into_any_element())
                .on_close(move |_, cx| {
                    let _ = close.update(cx, |job, _| job.task.take());
                })
                .action(move |_, _, cx| {
                    let cancel = cancel.clone();
                    Button::new("cancel-comment-export").label("取消").on_click(cx.listener(
                        move |notice, _, window, cx| {
                            let _ = cancel.update(cx, |job, _| job.task.take());
                            notice.dismiss(window, cx);
                        },
                    ))
                }),
            cx,
        );
    }
}

impl ExportRequest {
    async fn generate(
        mut self,
        job: &WeakEntity<Progress>,
        cx: &mut AsyncWindowContext,
    ) -> Result<Exported, String> {
        if matches!(self.scope, Scope::Fetch) {
            while let Some(page) = self.replies.next_page().map_err(|error| error.to_string())? {
                let api = self.api.clone();
                let subject = self.subject;
                let root = self.root.id;
                let cookie = self.cookie.clone();
                let replies = cx
                    .background_executor()
                    .spawn(async move { api.comments().replies(subject, root, page, cookie.as_ref()) })
                    .await
                    .map_err(|error| error.to_string())?;
                let total = replies.root.reply_count;
                self.replies.receive(page, replies).map_err(|error| error.to_string())?;
                let loaded = self.replies.loaded_count().min(ReplyExport::LIMIT);
                let target = total.max(loaded as u64).min(ReplyExport::LIMIT as u64);
                job.update(cx, |job, cx| {
                    job.phase = Phase::Fetching { loaded, total: target };
                    cx.notify();
                })
                .map_err(|error| error.to_string())?;
            }
        }
        job.update(cx, |job, cx| {
            job.phase = Phase::Rendering;
            cx.notify();
        })
        .map_err(|error| error.to_string())?;

        let replies = self.replies.into_rows(self.sort, |reply| {
            comment_visible(reply, &self.prefs, self.description.as_deref(), |id| {
                self.blocked.contains(&id)
            })
        });
        let reply_count = replies.len();
        let comments = std::iter::once((self.root, 0)).chain(replies.into_iter().map(|row| (row, 1)));
        let mut rows = Vec::with_capacity(reply_count + 1);
        let mut pixels = 0;
        for (row, depth) in comments {
            let mut images = Vec::new();
            for picture in row.pictures {
                let api = self.api.clone();
                let image = cx
                    .background_executor()
                    .spawn(async move {
                        let bytes =
                            api.catalog().cover(&picture.url).map_err(|error| error.to_string())?;
                        thumbnail(&bytes)
                    })
                    .await?;
                pixels += image.width() * image.height();
                if pixels > export::MAX_PHOTO_PIXELS {
                    return Err(export::TOO_TALL.into());
                }
                images.push(image);
            }
            rows.push(ExportRow {
                author: row.author.name,
                message: row.message,
                timestamp: format::timestamp(row.posted_at),
                depth,
                images,
            });
        }
        let image = cx
            .background_executor()
            .spawn(async move {
                let bytes = export::png_bytes(&self.title, &rows, self.footer.as_deref())?;
                Ok::<_, String>(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
            })
            .await?;
        Ok(Exported { image, replies: reply_count })
    }
}

fn thumbnail(bytes: &[u8]) -> Result<RgbaImage, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let picture = reader.decode().map_err(|error| error.to_string())?;
    if picture.width() <= export::PHOTO_WIDTH && picture.height() <= export::PHOTO_HEIGHT {
        return Ok(picture.into_rgba8());
    }
    Ok(picture
        .thumbnail(export::PHOTO_WIDTH, export::PHOTO_HEIGHT)
        .into_rgba8())
}

fn offer_save(result: Exported, name: String, window: &mut Window, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_image(&result.image));
    let message = if result.replies == 0 {
        "已复制评论长图".to_owned()
    } else {
        format!("已复制评论长图（{} 条回复）", result.replies)
    };
    window.push_notification(
        Notification::success(message)
            .id::<Exported>()
            .placement(Anchor::BottomRight)
            .delivery(NotificationDelivery::InApp)
            .action(move |_, _, _| {
                let image = result.image.clone();
                let name = name.clone();
                Button::new("save-comment-export")
                    .label("另存为 PNG…")
                    .on_click(move |_, window, cx| save_as(image.clone(), &name, window, cx))
            })
            .autohide(true),
        cx,
    );
}

fn save_as(image: Arc<Image>, name: &str, window: &mut Window, cx: &mut App) {
    let dir = dirs::picture_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir);
    let prompt = cx.prompt_for_new_path(&dir, Some(name));
    window
        .spawn(cx, async move |cx| {
            let result = match prompt.await {
                Ok(Ok(Some(mut path))) => {
                    if path.extension().is_none() {
                        path.set_extension("png");
                    }
                    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("png")) {
                        cx.background_executor()
                            .spawn(async move {
                                export::save_png_bytes(&path, &image.bytes)?;
                                Ok(format!("评论长图已保存到 {}", path.display()))
                            })
                            .await
                    } else {
                        Err("文件名需以 .png 结尾。".into())
                    }
                }
                Ok(Err(error)) => Err(error.to_string()),
                _ => return,
            };
            let _ = cx.update(|window, cx| match result {
                Ok(message) => window.push_notification(message, cx),
                Err(error) => window.push_notification(
                    Notification::error(format!("无法保存评论长图。{error}"))
                        .delivery(NotificationDelivery::InApp),
                    cx,
                ),
            });
        })
        .detach();
}
