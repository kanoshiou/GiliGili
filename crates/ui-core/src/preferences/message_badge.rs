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

    pub fn visible(self, prefs: &MessagePrefs) -> bool {
        !(matches!(self, Self::Notice(NoticeKind::Like)) && prefs.hide_likes)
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

    fn count(self, counts: &UnreadCounts) -> u64 {
        match self {
            Self::Private => counts.conversations,
            Self::Notice(kind) => counts.for_notice(kind),
        }
    }
}

pub fn shown_count(counts: &UnreadCounts, mut prefs: MessagePrefs) -> u64 {
    BadgeSource::ALL
        .into_iter()
        .filter_map(|source| {
            (source.visible(&prefs) && *source.flag(&mut prefs)).then(|| source.count(counts))
        })
        .fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_likes_do_not_count_or_change_the_saved_choice() {
        let likes = BadgeSource::Notice(NoticeKind::Like);
        let counts = UnreadCounts { reply: 2, like: 5, ..Default::default() };
        let mut prefs = MessagePrefs { hide_likes: true, ..Default::default() };
        assert!(!likes.visible(&prefs));
        assert_eq!(shown_count(&counts, prefs), 2);
        prefs.hide_likes = false;
        assert!(likes.visible(&prefs));
        assert_eq!(shown_count(&counts, prefs), 7);
        prefs.like = false;
        assert_eq!(shown_count(&counts, prefs), 2);
    }
}
