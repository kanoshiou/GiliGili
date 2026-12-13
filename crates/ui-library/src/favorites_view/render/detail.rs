use std::num::NonZeroU64;

use app_core::{
    favorites::{FavoriteResource, Folder, MANUAL_SORT_LIMIT, SubscriptionId, Transfer},
    links::LinkTarget,
};
use chrono::Utc;
use gpui_kit::{
    Anchor, Context, Div, FontWeight, ObjectFit, Window,
    assets::IconName,
    base::input::InputState,
    component::{
        Disableable, Sizable,
        menu::{DropdownMenu, PopupMenuItem},
    },
    div,
    prelude::*,
};
use ui_core::services::CurrentSettings;
use ui_kit::{
    gallery::VideoCreator,
    ui::{
        self,
        browse::CONTROL_HEIGHT,
        page::{
            BatchBar, LibraryToolbar, PageHeader, RowActions, RowSelection, SelectionMark, VideoRow,
            batch_action, batch_button, batch_done, batch_remove, icon_button, library_body_width,
            more_button, search_input, thumbnail,
        },
    },
};

use super::{DetailOrigin, FavoritesEvent, FavoritesView, Location, Resources, bar};
use crate::{
    favorites_view::{Confirmation, Panel},
    relative_date,
};

impl FavoritesView {
    fn detail_heading(&self, title: &str, cx: &Context<Self>) -> Div {
        let info = self.details.info.as_ref();
        let title = info.map_or(title, |info| &info.title);
        let summary = info.map(|info| {
            let count = format!("{} 个内容", info.media_count);
            if self.folder_id().is_some() {
                let privacy = if info.is_public() { "公开" } else { "私密" };
                format!("{count} · {privacy}")
            } else {
                count
            }
        });

        bar()
            .child(
                icon_button("back-from-favorites", IconName::ArrowLeft, "返回")
                    .disabled(self.work.is_some())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FavoritesEvent::CloseFolder))),
            )
            .child(div().min_w_0().line_clamp(2).child(title.to_owned()))
            .children(self.folder_switcher(cx))
            .children(summary.map(|summary| self.caption(summary).font_weight(FontWeight::NORMAL)))
    }

    fn folder_switcher(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let current = self.folder_id()?;
        if self.folders.iter().all(|folder| folder.id == current) {
            return None;
        }
        let view = cx.weak_entity();
        Some(
            icon_button("switch-favorite-folder", IconName::ChevronDown, "切换收藏夹")
                .disabled(self.work.is_some())
                .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, cx| {
                    let Some(owner) = view.upgrade() else { return menu };
                    owner.read(cx).folders.iter().fold(menu, |menu, folder| {
                        let view = view.clone();
                        let id = folder.id;
                        let title = folder.title.clone();
                        menu.item(PopupMenuItem::new(title.clone()).checked(id == current).on_click(
                            move |_, _, cx| {
                                if id != current {
                                    let _ = view.update(cx, |_, cx| {
                                        cx.emit(FavoritesEvent::Show(Location::Detail {
                                            id: SubscriptionId::Folder(id),
                                            title: title.clone(),
                                            origin: DetailOrigin::Folder,
                                        }));
                                    });
                                }
                            },
                        ))
                    })
                }),
        )
    }

    pub(super) fn detail_header(
        &self,
        title: &str,
        resources: Option<&Resources>,
        cx: &Context<Self>,
    ) -> PageHeader {
        let header = PageHeader::new(self.detail_heading(title, cx), self.palette);
        if let Some(panel) = self.panel(cx) {
            return header.filter(panel);
        }
        let selecting = self.batch_selection.is_some();
        let mut toolbar = LibraryToolbar {
            filters: Some(self.resource_order(cx).into_any_element()),
            view: Some(
                self.layout
                    .switch("favorite-view", self.palette, cx, |view, layout, cx| {
                        if view.layout != layout {
                            view.layout = layout;
                            view.scroll.set_offset(Default::default());
                            cx.notify();
                        }
                    })
                    .into_any_element(),
            ),
            search: self
                .searchable()
                .then(|| search_input(&self.input, cx).disabled(self.work.is_some())),
            primary: vec![
                self.playback_control(resources.filter(|_| !selecting), cx)
                    .into_any_element(),
            ],
            more: self.folder_menu(cx).map(IntoElement::into_any_element),
            ..LibraryToolbar::default()
        };
        if let Location::Detail { id, .. } = self.location
            && let Some(subscribed) = self.details.subscribed
            && (self.folder_id().is_none() || self.details.info.as_ref().is_some_and(Folder::is_public))
        {
            toolbar.primary.push(
                self.subscription_button("favorite-detail-subscription", id, subscribed, cx)
                    .small()
                    .h(CONTROL_HEIGHT)
                    .into_any_element(),
            );
        }

        if self.can_select_resources() {
            let has_selectable_items =
                resources.is_some_and(|page| page.items.iter().any(|item| item.id.is_some()));
            toolbar.batch = Some(
                batch_button("manage-favorite-resources", selecting, self.palette, cx)
                    .disabled(
                        self.work.is_some() || (!selecting && (self.busy() || !has_selectable_items)),
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        if view.batch_selection.is_some() {
                            view.finish_batch(cx);
                        } else {
                            view.batch_selection = Some(Default::default());
                            cx.notify();
                        }
                    })),
            );
        }
        let header = header.library_toolbar(toolbar);
        if selecting && let Some(folder) = self.folder_id() {
            return header.batch(self.batch_toolbar(folder, resources, cx));
        }
        header
    }

    fn folder_menu(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let folder = self.folder_id()?;
        let info = self.details.info.as_ref()?;
        let owned = self.owned_folder().is_some();
        if !owned && !info.is_public() {
            return None;
        }
        let info = info.clone();
        let view = cx.weak_entity();
        Some(
            more_button("favorite-folder-actions")
                .h(CONTROL_HEIGHT)
                .disabled(self.busy())
                .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                    if owned {
                        let edit_view = view.clone();
                        let edit_info = info.clone();
                        let sort_view = view.clone();
                        let clean_view = view.clone();
                        menu = menu
                            .item(PopupMenuItem::new("编辑收藏夹").icon(IconName::Pencil).on_click(
                                move |_, window, cx| {
                                    let _ = edit_view.update(cx, |view, cx| {
                                        view.edit_folder(Some(edit_info.clone()), window, cx)
                                    });
                                },
                            ))
                            .item(
                                PopupMenuItem::new("手动排序")
                                    .icon(IconName::ArrowUpDown)
                                    .disabled(!(2..=MANUAL_SORT_LIMIT).contains(&info.media_count))
                                    .on_click(move |_, window, cx| {
                                        let _ = sort_view.update(cx, |view, cx| {
                                            view.start_resource_order(folder, window, cx)
                                        });
                                    }),
                            )
                            .item(PopupMenuItem::new("清除失效内容").icon(IconName::Delete).on_click(
                                move |_, _, cx| {
                                    let _ = clean_view.update(cx, |view, cx| {
                                        view.panel = Some(Panel::Confirm(Confirmation::Clean(folder)));
                                        view.notice = None;
                                        cx.notify();
                                    });
                                },
                            ));
                    }
                    if info.is_public() {
                        let share_view = view.clone();
                        if owned {
                            menu = menu.separator();
                        }
                        menu = menu
                            .item(
                                ui::feedback::copy_text_item("复制收藏夹链接", info.link().to_string())
                                    .icon(IconName::Link2),
                            )
                            .item(PopupMenuItem::new("分享到动态").icon(IconName::Send).on_click(
                                move |_, window, cx| {
                                    let _ = share_view.update(cx, |view, cx| {
                                        if view.uid.is_none() {
                                            cx.emit(FavoritesEvent::SignIn);
                                            return;
                                        }
                                        let text = cx.new(|cx| {
                                            InputState::new(window, cx).placeholder("分享留言（可选）")
                                        });
                                        view.panel = Some(Panel::Share { folder, text });
                                        view.notice = None;
                                        cx.notify();
                                    });
                                },
                            ));
                    }
                    if owned && !info.is_default() {
                        let delete_view = view.clone();
                        menu = menu.separator().item(
                            PopupMenuItem::new("删除收藏夹")
                                .icon(IconName::Trash)
                                .danger()
                                .on_click(move |_, _, cx| {
                                    let _ = delete_view.update(cx, |view, cx| {
                                        view.panel = Some(Panel::Confirm(Confirmation::Delete(folder)));
                                        view.notice = None;
                                        cx.notify();
                                    });
                                }),
                        );
                    }
                    menu
                }),
        )
    }

    fn batch_toolbar(
        &self,
        folder: NonZeroU64,
        resources: Option<&Resources>,
        cx: &Context<Self>,
    ) -> BatchBar {
        let busy = self.busy();
        let selection = self.batch_selection.as_ref();
        let count = selection.map_or(0, |items| items.len());
        let ids: Vec<_> = resources
            .into_iter()
            .flat_map(|resources| resources.items.iter().enumerate())
            .filter_map(|(index, item)| item.id.map(|id| (index, id)))
            .collect();
        let selected = |id| selection.is_some_and(|items| items.contains_key(&id));
        let mark = SelectionMark::from_selection(
            !ids.is_empty() && ids.iter().all(|&(_, id)| selected(id)),
            ids.iter().any(|&(_, id)| selected(id)),
        );
        let select_all = mark
            .checkbox("select-favorite-page", "全选本页")
            .disabled(busy || ids.is_empty())
            .on_click(cx.listener(move |view, &checked: &bool, _, cx| {
                view.set_resource_selection(&ids, checked, cx);
            }));
        let done = batch_done("finish-favorite-management")
            .disabled(self.work.is_some())
            .on_click(cx.listener(|view, _, _, cx| view.finish_batch(cx)));
        let bar = BatchBar::new(self.palette, select_all, count, done).action(self.transfer_menu(
            folder,
            Transfer::Copy,
            cx,
        ));
        if self.owned_folder().is_some() {
            bar.action(self.transfer_menu(folder, Transfer::Move, cx)).remove(
                batch_remove("remove-favorite-resources", "移除", self.palette, cx)
                    .disabled(busy || count == 0)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.confirm_resource_removal(folder, view.selected_resources(), cx);
                    })),
            )
        } else {
            bar
        }
    }

    fn transfer_menu(
        &self,
        source: NonZeroU64,
        operation: Transfer,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let has_target = self.folders.iter().any(|folder| folder.id != source);
        let view = cx.weak_entity();
        let (id, icon, label) = match operation {
            Transfer::Copy => ("copy-favorite-resources", IconName::Copy, "复制到"),
            Transfer::Move => ("move-favorite-resources", IconName::ArrowRight, "移动到"),
        };
        batch_action(id, icon, label)
            .dropdown_caret(true)
            .disabled(
                self.busy()
                    || self.batch_selection.as_ref().is_none_or(|items| items.is_empty())
                    || !has_target,
            )
            .dropdown_menu(move |menu, _, cx| {
                let Some(owner) = view.upgrade() else { return menu };
                owner.read(cx).folders.iter().filter(|folder| folder.id != source).fold(
                    menu,
                    |menu, folder| {
                        let target = folder.clone();
                        let view = view.clone();
                        menu.item(PopupMenuItem::new(folder.title.clone()).on_click(
                            move |_, window, cx| {
                                let _ = view.update(cx, |view, cx| {
                                    view.transfer(source, &target, operation, window, cx)
                                });
                            },
                        ))
                    },
                )
            })
    }

    pub(super) fn resource_rows(
        &self,
        resources: &Resources,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        if self.shows_folder_grid() {
            return self.folder_grid(window, cx);
        }
        if resources.items.is_empty() {
            return self.empty();
        }
        let settings = &cx.global::<CurrentSettings>().0;
        let width = library_body_width(self.width, window);
        let (grid, height) = self.layout.row_grid(width, settings);
        let scale = settings.scale();
        let metrics = ui::MediaRow::new(width / scale, scale);
        let now = Utc::now();
        let selecting = self.batch_selection.is_some();
        div().child(grid.items(resources.items.len(), height, cx, move |view, index, cx| {
            let ui_core::snapshot::Read::Ready(super::Page::Resources(resources)) = &view.data else {
                return None;
            };
            let item = resources.items.get(index)?;
            let creator = VideoCreator::known(item.owner_id, &item.subtitle);
            let event = item.target.as_ref().filter(|_| !selecting).map(|target| {
                if let LinkTarget::Video(link) = target
                    && let Some(mut card) = ui_core::content_links::video_card_preview(
                        link,
                        &item.title,
                        creator.as_ref().map_or("", |creator| creator.name.as_str()),
                        item.owner_id,
                        item.cover.as_deref(),
                    )
                {
                    card.duration = item.duration;
                    card.views = item.views;
                    FavoritesEvent::Video { link: link.clone(), card, play_now: false }
                } else {
                    FavoritesEvent::Open(target.clone())
                }
            });
            let cover = thumbnail(
                ui::cover(item.cover.as_ref(), ObjectFit::Cover),
                item.duration,
                None,
                view.palette,
            );
            let row = VideoRow::new(("favorite-resource", index), view.layout, metrics, view.palette);
            let link = row.content(&item.title, &item.subtitle, Some(cover));
            let link = view.card_link(link, &item.title, item.cover.as_deref(), event, creator, cx);
            let selection = item.id.filter(|_| selecting && view.can_select_resources()).map(|id| {
                let checked = view
                    .batch_selection
                    .as_ref()
                    .is_some_and(|items| items.contains_key(&id));
                RowSelection::new(
                    format!("选择 {}", item.title),
                    checked,
                    view.busy() || view.panel.is_some(),
                    cx.listener(move |view, &checked: &bool, _, cx| {
                        view.set_resource_selection(&[(index, id)], checked, cx);
                    }),
                )
            });
            Some(
                row.metadata(
                    [
                        item.added_at.map(|time| format!("收藏于 {}", relative_date(time, now))),
                        item.views
                            .map(|views| format!("{} 次播放", ui::abbreviated_count(views))),
                    ]
                    .into_iter()
                    .flatten(),
                )
                .selection(selection)
                .actions(view.resource_actions(item, cx))
                .render(link)
                .into_any_element(),
            )
        }))
    }

    fn resource_actions(&self, item: &FavoriteResource, cx: &Context<Self>) -> Option<RowActions> {
        if self.batch_selection.is_some() || self.panel.is_some() || !self.location.public() {
            return None;
        }
        let remove = self.folder_id().zip(item.id).filter(|_| self.owned_folder().is_some());
        let watch_later = match &item.target {
            Some(LinkTarget::Video(link)) => {
                let video = link.id.clone();
                Some(
                    icon_button("favorite-watch-later", IconName::Clock, "加入稍后再看")
                        .disabled(self.busy())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.add_watch_later(video.clone(), window, cx)
                        })),
                )
            }
            _ => None,
        };
        let remove =
            remove.map(|(folder, id)| {
                icon_button("favorite-remove-resource", IconName::Trash, "移出收藏夹")
                    .disabled(self.busy())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.confirm_resource_removal(folder, vec![id], cx)
                    }))
            });
        (watch_later.is_some() || remove.is_some())
            .then(|| RowActions::default().children(watch_later).children(remove))
    }
}
