use ui_core::network::{Priority, ReadExecutor};
use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    time::Duration,
};

use app_core::{
    RequestError,
    messages::{ConversationId, InboxEntry, MessagesClient, NoticeKind, SessionGroup, UnreadCounts},
};
use gpui_kit::{Context, Task};
use platform::notification;

use super::MessagesView;

const POLL_INTERVAL: Duration = Duration::from_secs(60);
const PREVIEW_LIMIT: usize = 160;

#[derive(Default)]
struct Updates {
    private: UnreadSource<(ConversationId, u64)>,
    notices: HashMap<NoticeKind, UnreadSource<(u64, u64)>>,
}

struct UnreadSource<K> {
    count: Option<u64>,
    seen: HashSet<K>,
}

impl<K> Default for UnreadSource<K> {
    fn default() -> Self {
        Self { count: None, seen: HashSet::new() }
    }
}

impl<K: Eq + Hash> UnreadSource<K> {
    fn update(
        &mut self,
        count: u64,
        read: impl FnOnce() -> Result<Vec<(K, Option<String>)>, RequestError>,
    ) -> Option<String> {
        if count == 0 || self.count.is_some_and(|previous| count <= previous) {
            self.count = Some(count);
            return None;
        }
        let items = read().ok()?;
        let had_baseline = self.count.replace(count).is_some();
        let mut latest = None;
        for (key, preview) in items {
            if self.seen.insert(key) && had_baseline && latest.is_none() {
                latest = preview;
            }
        }
        latest
    }
}

struct Preview {
    category: &'static str,
    content: String,
}

impl Updates {
    fn read(&mut self, client: &MessagesClient, counts: UnreadCounts) -> Vec<Preview> {
        let mut previews = Vec::new();
        if let Some(content) = self.private.update(counts.conversations, || {
            let mut conversations: Vec<_> = client
                .inbox(SessionGroup::MAIN, None)?
                .entries
                .into_iter()
                .filter_map(|entry| match entry {
                    InboxEntry::Conversation(conversation) => Some(conversation),
                    _ => None,
                })
                .collect();
            conversations.sort_by_key(|conversation| std::cmp::Reverse(conversation.timestamp));
            Ok(conversations
                .into_iter()
                .map(|conversation| {
                    let preview =
                        (conversation.unread > 0 && !conversation.muted).then_some(conversation.preview);
                    ((conversation.id, conversation.timestamp), preview)
                })
                .collect())
        }) {
            previews.push(Preview { category: "新私信", content });
        }
        for kind in NoticeKind::ALL {
            let source = self.notices.entry(kind).or_default();
            if let Some(content) = source.update(counts.for_notice(kind), || {
                Ok(client
                    .notifications(kind, None)?
                    .items
                    .into_iter()
                    .filter_map(|notice| {
                        let id = notice.id()?;
                        let preview = (!notice.muted).then(|| {
                            if notice.content.trim().is_empty() {
                                notice.title
                            } else {
                                notice.content
                            }
                        });
                        Some(((id, notice.likes), preview))
                    })
                    .collect())
            }) {
                previews.push(Preview { category: kind.label(), content });
            }
        }
        previews
    }
}

impl Preview {
    fn body(self, include_content: bool) -> String {
        if !include_content {
            return String::new();
        }
        let content = self.content.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut chars = content.chars().filter(|character| !character.is_control());
        let mut body: String = chars.by_ref().take(PREVIEW_LIMIT).collect();
        if chars.next().is_some() {
            body.push('…');
        }
        body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    }
}

pub(super) fn poll(client: MessagesClient, cx: &mut Context<MessagesView>) -> Task<()> {
    cx.spawn(async move |view, cx| {
        let mut updates = Updates::default();
        loop {
            let request = client.clone();
            let counts = cx
                .background_executor()
                .spawn_read(Priority::Background, async move { request.unread() })
                .await;
            if let Ok(counts) = counts {
                if view.update(cx, |view, cx| view.set_unread(counts, cx)).is_err() {
                    break;
                }
                let request = client.clone();
                let (state, previews) = cx
                    .background_executor()
                    .spawn_read(Priority::Background, async move {
                        let previews = updates.read(&request, counts);
                        (updates, previews)
                    })
                    .await;
                updates = state;
                for preview in previews {
                    let Ok(include_content) = view.update(cx, |view, _| view.prefs.notification_preview)
                    else {
                        return;
                    };
                    notification::show(preview.category, &preview.body(include_content)).await;
                }
            }
            cx.background_executor().timer(POLL_INTERVAL).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_new_unread_subjects_once_after_the_account_baseline() {
        let mut source = UnreadSource::default();
        let message = |id| (id, Some(format!("消息 {id}")));
        assert_eq!(source.update(1, || Ok(vec![message(1)])), None);
        assert_eq!(source.update(2, || Ok(vec![message(2), message(1)])), Some("消息 2".into()));
        assert_eq!(source.update(2, || unreachable!()), None);
        assert_eq!(source.update(0, || unreachable!()), None);
        assert_eq!(source.update(1, || Ok(vec![message(2)])), None);
    }

    #[test]
    fn excludes_private_content_from_hidden_previews() {
        let message = || Preview {
            category: "新私信", content: "消息 <文字>".into()
        };
        assert!(message().body(false).is_empty());
        assert_eq!(message().body(true), "消息 &lt;文字&gt;");
    }
}
