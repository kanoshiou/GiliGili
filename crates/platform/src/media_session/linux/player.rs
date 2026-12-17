use std::time::Duration;

use mpris_server::{
    LoopStatus, Metadata, PlaybackStatus, PlayerInterface, RootInterface, Time, TrackId,
    zbus::{self, fdo},
};

use super::super::{Command, Playback, Snapshot, Source};
use crate::{APP_NAME, desktop_id};

const NORMAL_RATE: f64 = 1.0;

pub(super) struct Player<S>(pub(super) S);

impl<S: Source> Player<S> {
    fn dispatch(&self, command: Command) -> fdo::Result<()> {
        self.0.dispatch(command, |_| true);
        Ok(())
    }
}

impl<S: Source> RootInterface for Player<S> {
    async fn raise(&self) -> fdo::Result<()> {
        Ok(())
    }

    async fn quit(&self) -> fdo::Result<()> {
        Ok(())
    }

    async fn can_quit(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn set_fullscreen(&self, _: bool) -> zbus::Result<()> {
        Ok(())
    }

    async fn can_set_fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn can_raise(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn has_track_list(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn identity(&self) -> fdo::Result<String> {
        Ok(APP_NAME.to_owned())
    }

    async fn desktop_entry(&self) -> fdo::Result<String> {
        Ok(desktop_id())
    }

    async fn supported_uri_schemes(&self) -> fdo::Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn supported_mime_types(&self) -> fdo::Result<Vec<String>> {
        Ok(Vec::new())
    }
}

impl<S: Source> PlayerInterface for Player<S> {
    async fn next(&self) -> fdo::Result<()> {
        self.dispatch(Command::Next)
    }

    async fn previous(&self) -> fdo::Result<()> {
        self.dispatch(Command::Previous)
    }

    async fn pause(&self) -> fdo::Result<()> {
        self.dispatch(Command::Pause)
    }

    async fn play_pause(&self) -> fdo::Result<()> {
        self.dispatch(Command::Toggle)
    }

    async fn stop(&self) -> fdo::Result<()> {
        Ok(())
    }

    async fn play(&self) -> fdo::Result<()> {
        self.dispatch(Command::Play)
    }

    async fn seek(&self, offset: Time) -> fdo::Result<()> {
        self.dispatch(Command::SeekBy(seconds(offset)))
    }

    async fn set_position(&self, track: TrackId, position: Time) -> fdo::Result<()> {
        if !position.is_negative() {
            self.0.dispatch(Command::SeekTo(seconds(position)), |id| {
                track_id(id).is_ok_and(|id| id == track)
            });
        }
        Ok(())
    }

    async fn open_uri(&self, _: String) -> fdo::Result<()> {
        Ok(())
    }

    async fn playback_status(&self) -> fdo::Result<PlaybackStatus> {
        Ok(self
            .0
            .snapshot()
            .as_ref()
            .map_or(PlaybackStatus::Stopped, playback_status))
    }

    async fn loop_status(&self) -> fdo::Result<LoopStatus> {
        Ok(LoopStatus::None)
    }

    async fn set_loop_status(&self, _: LoopStatus) -> zbus::Result<()> {
        Ok(())
    }

    async fn rate(&self) -> fdo::Result<f64> {
        Ok(self.0.snapshot().map_or(NORMAL_RATE, |snapshot| snapshot.speed))
    }

    async fn set_rate(&self, _: f64) -> zbus::Result<()> {
        Ok(())
    }

    async fn shuffle(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn set_shuffle(&self, _: bool) -> zbus::Result<()> {
        Ok(())
    }

    async fn metadata(&self) -> fdo::Result<Metadata> {
        match self.0.snapshot() {
            Some(snapshot) => metadata(&snapshot).map_err(fdo::Error::ZBus),
            None => Ok(Metadata::new()),
        }
    }

    async fn volume(&self) -> fdo::Result<f64> {
        Ok(1.0)
    }

    async fn set_volume(&self, _: f64) -> zbus::Result<()> {
        Ok(())
    }

    async fn position(&self) -> fdo::Result<Time> {
        Ok(self.0.snapshot().map_or(Time::ZERO, |snapshot| time(snapshot.position)))
    }

    async fn minimum_rate(&self) -> fdo::Result<f64> {
        Ok(self.0.snapshot().as_ref().map_or(NORMAL_RATE, minimum_rate))
    }

    async fn maximum_rate(&self) -> fdo::Result<f64> {
        Ok(self.0.snapshot().as_ref().map_or(NORMAL_RATE, maximum_rate))
    }

    async fn can_go_next(&self) -> fdo::Result<bool> {
        Ok(self.0.snapshot().is_some_and(|snapshot| snapshot.can_next))
    }

    async fn can_go_previous(&self) -> fdo::Result<bool> {
        Ok(self.0.snapshot().is_some_and(|snapshot| snapshot.can_previous))
    }

    async fn can_play(&self) -> fdo::Result<bool> {
        Ok(self.0.snapshot().is_some_and(|snapshot| snapshot.controllable))
    }

    async fn can_pause(&self) -> fdo::Result<bool> {
        Ok(self.0.snapshot().as_ref().is_some_and(Snapshot::can_pause))
    }

    async fn can_seek(&self) -> fdo::Result<bool> {
        Ok(self.0.snapshot().as_ref().is_some_and(Snapshot::can_seek))
    }

    async fn can_control(&self) -> fdo::Result<bool> {
        Ok(true)
    }
}

pub(super) fn metadata(snapshot: &Snapshot) -> zbus::Result<Metadata> {
    let mut metadata = Metadata::builder()
        .trackid(track_id(snapshot.id)?)
        .title(snapshot.metadata.title.as_ref());
    if let Some(artist) = &snapshot.metadata.artist {
        metadata = metadata.artist([artist.as_ref()]);
    }
    if let Some(cover_url) = &snapshot.metadata.cover_url {
        metadata = metadata.art_url(cover_url.as_ref());
    }
    if let Some(duration) = snapshot.duration {
        metadata = metadata.length(time(duration));
    }
    Ok(metadata.build())
}

pub(super) fn playback_status(snapshot: &Snapshot) -> PlaybackStatus {
    match snapshot.playback {
        Playback::Playing => PlaybackStatus::Playing,
        Playback::Paused => PlaybackStatus::Paused,
        Playback::Ended => PlaybackStatus::Stopped,
    }
}

pub(super) fn minimum_rate(snapshot: &Snapshot) -> f64 {
    snapshot.speed.min(NORMAL_RATE)
}

pub(super) fn maximum_rate(snapshot: &Snapshot) -> f64 {
    snapshot.speed.max(NORMAL_RATE)
}

pub(super) fn time(duration: Duration) -> Time {
    Time::from_micros(i64::try_from(duration.as_micros()).unwrap_or(i64::MAX))
}

fn track_id(id: u64) -> zbus::Result<TrackId> {
    TrackId::try_from(format!("/org/mpris/MediaPlayer2/Track/{id}"))
}

fn seconds(time: Time) -> f64 {
    time.as_micros() as f64 / 1_000_000.
}
