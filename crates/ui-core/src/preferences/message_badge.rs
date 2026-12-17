use app_core::messages::{NoticeKind, UnreadCounts};

use super::MessagePrefs;

#[derive(Clone, Copy)]
pub enum BadgeSource {
    Private,
    Notice(NoticeKind),
}

impl BadgeSource {
    pub const ALL: [Self; 5] = [
        Self::Private,
        Self::Notice(NoticeKind::Reply),
        Self::Notice(NoticeKind::Mention),
        Self::Notice(NoticeKind::Like),
        Self::Notice(NoticeKind::System),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Private => "私信",
            Self::Notice(kind) => kind.label(),
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Private => "私信",
            Self::Notice(NoticeKind::Reply) => "回复",
            Self::Notice(NoticeKind::Mention) => "@我",
            Self::Notice(NoticeKind::Like) => "点赞",
            Self::Notice(NoticeKind::System) => "通知",
        }
    }

    pub fn flag(self, prefs: &mut MessagePrefs) -> &mut bool {
        match self {
            Self::Private => &mut prefs.private,
            Self::Notice(NoticeKind::Reply) => &mut prefs.reply,
            Self::Notice(NoticeKind::Mention) => &mut prefs.mention,
            Self::Notice(NoticeKind::Like) => &mut prefs.like,
            Self::Notice(NoticeKind::System) => &mut prefs.system,
        }
    }

    pub fn shown_count(self, counts: &UnreadCounts, mut prefs: MessagePrefs) -> u64 {
        if !*self.flag(&mut prefs) {
            return 0;
        }
        match self {
            Self::Private => counts.conversations,
            Self::Notice(kind) => counts.for_notice(kind),
        }
    }
}

pub fn shown_count(counts: &UnreadCounts, prefs: MessagePrefs) -> u64 {
    BadgeSource::ALL
        .into_iter()
        .map(|source| source.shown_count(counts, prefs))
        .fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_choices_apply_to_tabs_and_total() {
        let likes = BadgeSource::Notice(NoticeKind::Like);
        let counts = UnreadCounts {
            conversations: 3,
            reply: 2,
            like: 5,
            ..Default::default()
        };
        let mut prefs = MessagePrefs::default();
        assert_eq!(likes.shown_count(&counts, prefs), 5);
        assert_eq!(shown_count(&counts, prefs), 10);
        prefs.like = false;
        prefs.private = false;
        assert_eq!(likes.shown_count(&counts, prefs), 0);
        assert_eq!(BadgeSource::Private.shown_count(&counts, prefs), 0);
        assert_eq!(shown_count(&counts, prefs), 2);
    }
}
