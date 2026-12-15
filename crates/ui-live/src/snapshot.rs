use std::{num::NonZeroU64, sync::Arc};

use app_core::{live_events::LiveDanmaku, streams::LiveRoomInfo};
use ui_core::preferences::media::PlaybackLayout;

use super::{LiveView, anchor::Profile};

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum LiveVisit {
    Open(NonZeroU64),
    Restore { room: NonZeroU64, theater: bool },
}

impl LiveVisit {
    pub(super) fn presentation(self, layout: PlaybackLayout) -> (NonZeroU64, bool) {
        match self {
            Self::Open(room) => (room, layout == PlaybackLayout::Theater),
            Self::Restore { room, theater } => (room, theater),
        }
    }
}

pub struct LiveSnapshot {
    pub(super) room: NonZeroU64,
    pub(super) info: Arc<LiveRoomInfo>,
    pub(super) anchor: Option<Profile>,
    pub(super) chat_rows: Vec<LiveDanmaku>,
}

impl LiveSnapshot {
    pub fn estimated_bytes(&self) -> usize {
        let info = &self.info;
        size_of::<Self>()
            + size_of::<LiveRoomInfo>()
            + info.title.capacity()
            + string_bytes(info.area_name.as_ref())
            + string_bytes(info.cover.as_ref())
            + self.anchor.as_ref().map_or(0, |profile| {
                profile.name.capacity()
                    + string_bytes(profile.avatar.as_ref())
                    + profile.description.capacity()
            })
            + self.chat_rows.capacity() * size_of::<LiveDanmaku>()
            + self.chat_rows.iter().map(message_bytes).sum::<usize>()
    }
}

impl LiveView {
    pub fn visit(&self) -> LiveVisit {
        LiveVisit::Restore { room: self.room, theater: self.theater }
    }

    pub fn snapshot(&self) -> Option<LiveSnapshot> {
        Some(LiveSnapshot {
            room: self.room,
            info: self.info.clone()?,
            anchor: self.anchor.as_ref().and_then(|anchor| anchor.profile.clone()),
            chat_rows: self.messages.retained_chat(self.chat.shields()),
        })
    }
}

fn string_bytes(value: Option<&String>) -> usize {
    value.map_or(0, String::capacity)
}

fn message_bytes(message: &LiveDanmaku) -> usize {
    message.text.capacity()
        + message.sender.as_ref().map_or(0, |sender| sender.name.capacity())
        + message.medal.as_ref().map_or(0, |medal| medal.name.capacity())
        + message.image.as_ref().map_or(0, |url| url.as_str().len())
        + message.emotes.capacity() * size_of::<(String, url::Url)>()
        + message
            .emotes
            .iter()
            .map(|(text, url)| text.capacity() + url.as_str().len())
            .sum::<usize>()
        + string_bytes(message.id.as_ref())
        + message.reply_to.as_ref().map_or(0, |sender| sender.name.capacity())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_room_keeps_its_layout_even_if_the_default_changed() {
        let room = NonZeroU64::MIN;
        for (layout, theater) in [(PlaybackLayout::Standard, false), (PlaybackLayout::Theater, true)] {
            assert_eq!(LiveVisit::Open(room).presentation(layout), (room, theater));
            let visit = LiveVisit::Restore { room, theater: !theater };
            assert_eq!(visit.presentation(layout), (room, !theater));
        }
    }
}
