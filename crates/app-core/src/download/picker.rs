use std::collections::BTreeSet;

use super::{Catalog, EpisodeIndex};

const SEARCH_THRESHOLD: usize = 24;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Parts { group: Option<usize> },
    Group(usize),
}

pub struct Picker {
    catalog: Catalog,
    has_parts: bool,
    scope: Scope,
    visible: Vec<EpisodeIndex>,
    selected: BTreeSet<EpisodeIndex>,
    anchor: Option<EpisodeIndex>,
}

impl Picker {
    pub fn new(catalog: Catalog) -> Self {
        let current = catalog.selected;
        let group = catalog
            .groups
            .iter()
            .enumerate()
            .filter(|(_, group)| group.episodes.contains(&current))
            .min_by_key(|(_, group)| group.episodes.len())
            .map(|(index, _)| index);
        let scope = match group {
            Some(group)
                if catalog.parts.len() <= 1
                    || catalog.groups[group].episodes.len() < catalog.parts.len() =>
            {
                Scope::Group(group)
            }
            group => Scope::Parts {
                group: group.or_else(|| (!catalog.groups.is_empty()).then_some(0)),
            },
        };
        Self {
            has_parts: catalog.parts.len() > 1 || !catalog.parts.is_empty() && group.is_none(),
            visible: members(&catalog, scope).to_vec(),
            catalog,
            scope,
            selected: BTreeSet::from([current]),
            anchor: None,
        }
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub fn has_parts(&self) -> bool {
        self.has_parts
    }

    pub fn in_parts(&self) -> bool {
        matches!(self.scope, Scope::Parts { .. })
    }

    pub fn group(&self) -> Option<usize> {
        match self.scope {
            Scope::Parts { group } => group,
            Scope::Group(group) => Some(group),
        }
    }

    pub fn show_parts(&mut self) -> bool {
        self.has_parts() && self.set_scope(Scope::Parts { group: self.group() })
    }

    pub fn show_group(&mut self, group: usize) -> bool {
        self.set_scope(Scope::Group(group))
    }

    pub fn needs_search(&self) -> bool {
        members(&self.catalog, self.scope).len() > SEARCH_THRESHOLD
    }

    pub fn visible(&self) -> &[EpisodeIndex] {
        &self.visible
    }

    pub fn selected(&self) -> &BTreeSet<EpisodeIndex> {
        &self.selected
    }

    pub fn filter(&mut self, query: &str) -> bool {
        if !self.needs_search() {
            return false;
        }
        let query = query.trim().to_lowercase();
        let number = query.strip_prefix('p').unwrap_or(&query).parse::<usize>().ok();
        let visible: Vec<_> = members(&self.catalog, self.scope)
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(position, id)| {
                let episode = self.catalog.episode(id)?;
                let ordinal = if self.in_parts() {
                    episode.part.get() as usize
                } else {
                    position + 1
                };
                (query.is_empty()
                    || number == Some(ordinal)
                    || episode.title.to_lowercase().contains(&query))
                .then_some(id)
            })
            .collect();
        if visible == self.visible {
            return false;
        }
        self.visible = visible;
        self.anchor = None;
        true
    }

    pub fn check(
        &mut self,
        id: EpisodeIndex,
        checked: bool,
        extend: bool,
        available: &BTreeSet<EpisodeIndex>,
    ) -> bool {
        if !available.contains(&id) {
            return false;
        }
        let Some(position) = self.visible.iter().position(|&item| item == id) else {
            return false;
        };
        if extend
            && let Some(anchor) = self
                .anchor
                .and_then(|anchor| self.visible.iter().position(|&item| item == anchor))
        {
            let start = anchor.min(position);
            let end = anchor.max(position);
            let before = self.selected.len();
            self.selected.extend(
                self.visible[start..=end]
                    .iter()
                    .copied()
                    .filter(|id| available.contains(id)),
            );
            return self.selected.len() != before;
        }

        self.anchor = Some(id);
        if checked {
            self.selected.insert(id)
        } else {
            self.selected.remove(&id)
        }
    }

    pub fn check_visible(&mut self, available: &BTreeSet<EpisodeIndex>) -> bool {
        self.anchor = None;
        let before = self.selected.len();
        self.selected
            .extend(self.visible.iter().copied().filter(|id| available.contains(id)));
        self.selected.len() != before
    }

    pub fn only_current(&mut self, available: &BTreeSet<EpisodeIndex>) -> bool {
        let current = self.catalog.selected;
        if !available.contains(&current) || self.selected.len() == 1 && self.selected.contains(&current)
        {
            return false;
        }
        self.selected = BTreeSet::from([current]);
        self.anchor = None;
        true
    }

    pub fn clear(&mut self) -> bool {
        self.anchor = None;
        !std::mem::take(&mut self.selected).is_empty()
    }

    fn set_scope(&mut self, scope: Scope) -> bool {
        let items = members(&self.catalog, scope);
        if scope == self.scope || items.is_empty() {
            return false;
        }
        self.scope = scope;
        self.visible = items.to_vec();
        self.anchor = None;
        true
    }
}

fn members(catalog: &Catalog, scope: Scope) -> &[EpisodeIndex] {
    match scope {
        Scope::Parts { .. } => &catalog.parts,
        Scope::Group(index) => catalog.groups.get(index).map_or(&[], |group| group.episodes.as_slice()),
    }
}

#[cfg(test)]
mod tests {
    use std::num::{NonZeroU32, NonZeroU64};

    use super::*;
    use crate::{download::Episode, links::Bvid};

    fn episode(video: u64, part: u32, title: impl Into<String>) -> Episode {
        let aid = NonZeroU64::new(video).unwrap();
        Episode {
            bvid: Bvid::from_aid(aid).unwrap(),
            aid: Some(aid),
            cid: NonZeroU64::new(video * 100 + u64::from(part)).unwrap(),
            part: NonZeroU32::new(part).unwrap(),
            episode_id: None,
            video_title: "作品".into(),
            title: title.into(),
            cover: None,
            duration_ms: 0,
            group: None,
        }
    }

    fn grouped_picker() -> Picker {
        let parts: Vec<_> = (1..=38).map(|part| episode(1, part, format!("第{part}话"))).collect();
        let current = parts[23].clone();
        let groups = vec![
            ("白箱".into(), parts.clone()),
            ("其他合集".into(), vec![episode(2, 1, "第一集")]),
        ];
        Picker::new(Catalog::new(parts, groups, (&current.bvid, current.cid)).unwrap())
    }

    #[test]
    fn opens_on_parts_and_accumulates_with_one_identity_across_groups() {
        let mut picker = grouped_picker();
        let available = picker.catalog().entries().map(|(id, _)| id).collect();
        let current = picker.catalog().selected;
        assert!(picker.in_parts());
        assert_eq!(picker.visible()[23], current);
        assert_eq!(picker.selected(), &BTreeSet::from([current]));

        assert!(picker.show_group(0));
        assert_eq!(picker.visible().len(), 38);
        assert!(!picker.check(current, true, false, &available));
        assert!(picker.show_group(1));
        let other = picker.visible()[0];
        assert!(picker.check(other, true, false, &available));
        assert_eq!(picker.selected(), &BTreeSet::from([current, other]));
        assert!(picker.show_parts());
        assert_eq!(picker.group(), Some(1));
        assert_eq!(picker.selected(), &BTreeSet::from([current, other]));
    }

    #[test]
    fn range_and_select_all_follow_the_filtered_visible_order() {
        let mut picker = grouped_picker();
        let mut available: BTreeSet<_> = picker.catalog().entries().map(|(id, _)| id).collect();
        let current = picker.catalog().selected;
        assert!(picker.show_group(1));
        assert!(!picker.needs_search());
        let other = picker.visible()[0];
        assert!(picker.check_visible(&available));
        assert!(picker.show_parts());
        assert!(picker.needs_search());
        assert!(picker.filter("P12"));
        assert_eq!(picker.visible().len(), 1);
        assert_eq!(picker.catalog().episode(picker.visible()[0]).unwrap().part.get(), 12);
        assert!(picker.filter("第1"));
        let visible = picker.visible().to_vec();
        let omitted = visible[1];
        available.remove(&omitted);
        assert!(picker.check(visible[0], true, false, &available));
        assert!(picker.check(visible[3], true, true, &available));
        assert_eq!(
            picker.selected(),
            &BTreeSet::from([current, other, visible[0], visible[2], visible[3]])
        );
        assert!(picker.check_visible(&available));
        let expected = visible
            .into_iter()
            .filter(|&id| id != omitted)
            .chain([current, other])
            .collect();
        assert_eq!(picker.selected(), &expected);
    }

    #[test]
    fn opens_on_the_smallest_group_containing_the_playing_episode() {
        let current = episode(1, 1, "第十集");
        let picker = Picker::new(
            Catalog::new(
                vec![current.clone(), episode(1, 2, "下一集")],
                vec![
                    ("季度".into(), vec![episode(2, 1, "全集"), current.clone()]),
                    ("分区".into(), vec![current.clone()]),
                ],
                (&current.bvid, current.cid),
            )
            .unwrap(),
        );
        assert!(!picker.in_parts());
        assert!(picker.has_parts());
        assert_eq!(picker.group(), Some(1));
        assert_eq!(picker.visible(), &[picker.catalog().selected]);
    }
}
