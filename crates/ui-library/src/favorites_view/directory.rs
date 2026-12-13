use super::*;
use app_core::favorites::Subscription as Collection;
use ui_core::snapshot::AppendPage;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Group {
    Folders,
    Subscriptions,
    Other,
}

#[derive(Clone)]
pub(super) struct CollapsedGroups(BTreeSet<Group>);

impl Default for CollapsedGroups {
    fn default() -> Self {
        Self(BTreeSet::from([Group::Subscriptions]))
    }
}

impl CollapsedGroups {
    pub(super) fn is_open(&self, group: Group) -> bool {
        !self.0.contains(&group)
    }

    pub(super) fn toggle(&mut self, group: Group) {
        if !self.0.remove(&group) {
            self.0.insert(group);
        }
    }
}

#[derive(Default)]
pub(super) struct Directory {
    pub(super) collapsed: CollapsedGroups,
    pub(super) scroll: ScrollHandle,
    pub(super) started: bool,
    pub(super) expanded: bool,
    pub(super) subscriptions: Vec<Collection>,
    pub(super) next: AppendPage,
}

impl FavoritesView {
    pub(super) fn reset_location(&mut self, location: Location, tab: FavoritesTab) {
        self.search_delay = None;
        self.keyword.clear();
        self.reset_input = true;
        self.reverse = matches!(location, Location::Detail { id: SubscriptionId::Season(_), .. });
        self.order = FavoriteOrder::Added;
        self.location = location;
        self.tab = tab;
        self.details = CollectionDetails::default();
        self.batch_selection = None;
        self.selected_notes.clear();
        self.panel = None;
        self.notice = None;
        self.scope = SearchScope::Current;
    }

    pub(super) fn select_directory_item(
        &mut self,
        location: Location,
        tab: FavoritesTab,
        cx: &mut Context<Self>,
    ) {
        if self.work.is_some() || self.panel.is_some() || self.refresh_account(cx) {
            return;
        }
        if let Some(directory) = &mut self.directory {
            directory.expanded = false;
        }
        self.reset_location(location, tab);
        self.first(cx);
    }

    pub(super) fn install_folders(&mut self, folders: Vec<Folder>) {
        self.folders = folders;
        if let Location::Detail {
            id: SubscriptionId::Folder(id),
            origin: DetailOrigin::Folder,
            ..
        } = self.location
            && !self.folders.iter().any(|folder| folder.id == id)
        {
            self.reset_location(Location::Favorites, FavoritesTab::Videos);
        }
        self.select_default_folder();
    }

    pub(super) fn select_default_folder(&mut self) {
        if matches!(self.location, Location::Favorites)
            && self.tab == FavoritesTab::Videos
            && let Some(folder) = default_folder(&self.folders)
        {
            self.location = Location::Detail {
                id: SubscriptionId::Folder(folder.id),
                title: folder.title.clone(),
                origin: DetailOrigin::Folder,
            };
        }
    }

    pub(super) fn load_subscriptions(&mut self, reset: bool, cx: &mut Context<Self>) {
        let (Some(directory), Some(uid)) = (&mut self.directory, self.uid) else {
            return;
        };
        if reset {
            directory.started = true;
            directory.next = AppendPage::default();
        }
        let Some(page) = directory.next.page_to_load() else {
            return;
        };
        let api = ui_core::services::application(cx);
        let revision = self.revision;
        let task = cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let identity = VideoIdentity::selected(&api)?
                        .filter(|identity| identity.mid() == uid)
                        .ok_or_else(|| RequestError::Unavailable("主账号已切换".into()))?;
                    api.favorites().favorite_subscriptions(
                        uid,
                        u64::from(page.get()),
                        identity.account().cookie,
                    )
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                if revision != AccountChanges::revision(cx, Purpose::Main) {
                    view.refresh_account(cx);
                    return;
                }
                let Some(directory) = &mut view.directory else {
                    return;
                };
                directory.next = match result {
                    Ok(data) => {
                        if page.get() == 1 {
                            directory.subscriptions.clear();
                        }
                        directory.subscriptions.extend(data.items);
                        AppendPage::after(page, data.has_more)
                    }
                    Err(error) => AppendPage::Failed { page, error },
                };
                cx.notify();
            });
        });
        directory.next = AppendPage::Loading { _task: task };
        cx.notify();
    }
}

pub(super) fn default_folder(folders: &[Folder]) -> Option<&Folder> {
    folders
        .iter()
        .find(|folder| folder.is_default())
        .or_else(|| folders.first())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_subscriptions_start_collapsed_and_toggles_are_independent() {
        let mut groups = CollapsedGroups::default();
        assert!(groups.is_open(Group::Folders));
        assert!(groups.is_open(Group::Other));
        assert!(!groups.is_open(Group::Subscriptions));
        groups.toggle(Group::Subscriptions);
        groups.toggle(Group::Folders);
        assert!(groups.is_open(Group::Subscriptions));
        assert!(!groups.is_open(Group::Folders));
        assert!(groups.is_open(Group::Other));
    }
}
