use std::time::{Duration, Instant};

use media_core::playback::{
    Command, Phase, Status,
    stream::{PositionSample, Retry, StreamError, StreamEvent, StreamState},
};

#[test]
fn split_audio_start_waits_for_progress_before_animating_danmaku() {
    let mut stream = StreamState::new(true, true);
    stream.observe(StreamEvent::Loaded);
    stream.observe(StreamEvent::Restarted);
    assert_eq!(stream.prepare(Duration::ZERO, true, || true), Ok(true));
    let mut status = Status { speed: 1., ..Status::default() };
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let sample = |position| PositionSample {
        position: Some(position),
        seeking: Some(false),
        ..PositionSample::default()
    };

    for ms in [0, 100, 200] {
        stream.update_status(&mut status, sample(12.), at(ms));
        assert!(stream.waiting_for_progress());
        assert!(status.phase == Phase::Playing);
        assert_eq!(status.confirmed_position, Some(Duration::from_secs(12)));
        assert_eq!(status.danmaku_clock.position(at(ms + 90)), Some((12., false)));
    }
    stream.update_status(&mut status, sample(12.08), at(350));
    assert!(!stream.waiting_for_progress());
    assert_eq!(status.danmaku_clock.position(at(350)), Some((12.08, true)));
    assert_eq!(status.danmaku_clock.position(at(400)), Some((12.08 + 0.05, true)));
}

#[test]
fn starts_after_file_restart_and_first_frame_even_at_deadline() {
    let mut stream = StreamState::new(true, false);
    let before_deadline = Duration::from_secs(11);
    let deadline = Duration::from_secs(12);

    assert!(stream.waiting_for_restart());
    assert_eq!(stream.prepare(before_deadline, true, || false), Ok(false));
    stream.observe(StreamEvent::Loaded);
    assert!(stream.loaded());
    assert!(stream.waiting_for_restart());
    assert!(stream.waiting_for_playback());
    assert!(stream.waiting_for_restart());
    assert_eq!(stream.prepare(before_deadline, true, || false), Ok(false));

    stream.observe(StreamEvent::Restarted);
    assert!(!stream.waiting_for_restart());
    assert_eq!(stream.prepare(before_deadline, false, || false), Ok(false));
    assert!(!stream.should_report(true));
    assert_eq!(stream.prepare(deadline, false, || false), Err(StreamError::Timeout));
    assert_eq!(stream.prepare(deadline, true, || false), Ok(true));
    assert!(stream.should_report(true));
    assert!(!stream.should_report(false));
    stream.observe(StreamEvent::Seeking);
    assert!(!stream.waiting_for_restart());
}

#[test]
fn selects_fallback_based_on_which_stage_failed() {
    let mut stream = StreamState::new(false, true);
    assert_eq!(stream.end(true), Ok(()));
    assert_eq!(stream.retry(), Retry::NextCandidate);
    stream.observe(StreamEvent::OpenFailed);
    assert_eq!(stream.retry(), Retry::NextUrl);

    let mut stream = StreamState::new(false, true);
    stream.observe(StreamEvent::Loaded);
    stream.observe(StreamEvent::OpenFailed);
    stream.observe(StreamEvent::Restarted);
    assert_eq!(stream.end(true), Err(StreamError::Interrupted));
    assert_eq!(
        stream.prepare(Duration::ZERO, false, || false),
        Err(StreamError::MissingAudio)
    );
    assert_eq!(stream.retry(), Retry::NextCandidate);
    assert_eq!(stream.prepare(Duration::ZERO, false, || true), Ok(true));
    assert_eq!(stream.end(false), Err(StreamError::Interrupted));
    assert_eq!(stream.retry(), Retry::Stop);
}

#[test]
fn end_overrides_pause_and_uses_duration_as_final_position() {
    let mut stream = StreamState::new(false, true);
    stream.observe(StreamEvent::Loaded);
    stream.observe(StreamEvent::Restarted);
    assert_eq!(stream.prepare(Duration::ZERO, false, || true), Ok(true));

    let mut status = Status::default();
    for (ended, paused, buffering, expected) in [
        (false, false, false, Phase::Playing),
        (false, false, true, Phase::Buffering),
        (false, true, true, Phase::Paused),
        (true, true, true, Phase::Ended),
    ] {
        stream.update_status(
            &mut status,
            PositionSample {
                ended,
                paused,
                buffering,
                seeking: Some(false),
                position: Some(1.25),
                duration: 2.5,
            },
            Instant::now(),
        );
        assert!(status.phase == expected);
    }
    assert_eq!(status.confirmed_position, Some(Duration::from_millis(2500)));
}

#[test]
fn acknowledges_seek_and_replay_only_after_position_is_confirmed() {
    let mut stream = StreamState::new(false, true);
    stream.observe(StreamEvent::Loaded);
    stream.observe(StreamEvent::Restarted);
    assert_eq!(stream.prepare(Duration::ZERO, false, || true), Ok(true));
    let mut status = Status { speed: 1., ..Status::default() };
    let now = Instant::now();
    let at = |position, seeking| PositionSample {
        position: Some(position),
        seeking,
        ..PositionSample::default()
    };

    stream.update_status(&mut status, at(29.5, Some(false)), now);
    assert_eq!(
        status.danmaku_clock.position(now + Duration::from_millis(10)),
        Some((29.51, true))
    );

    stream.command(&Command::SeekTo { position: 30., revision: 7 });
    stream.update_status(&mut status, at(29.5, Some(false)), now);
    assert_eq!(status.seek_revision, 0);
    assert_eq!(status.confirmed_position, None);
    assert_eq!(status.danmaku_clock.position(now), None);

    stream.observe(StreamEvent::Seeking);
    stream.update_status(&mut status, at(30., Some(false)), now);
    assert_eq!(status.confirmed_position, None);
    stream.observe(StreamEvent::Restarted);
    assert!(stream.should_report(false));
    stream.update_status(&mut status, at(30.2505, Some(false)), now);
    assert_eq!(status.seek_revision, 7);
    assert_eq!(status.confirmed_position, Some(Duration::from_millis(30250)));
    assert_eq!(status.danmaku_clock.position(now), Some((30.2505, true)));

    stream.begin_poll();
    stream.command(&Command::Replay { revision: 8 });
    stream.update_status(&mut status, at(0., None), now);
    assert_eq!(status.seek_revision, 7);
    assert_eq!(status.confirmed_position, None);
    stream.update_status(&mut status, at(0., Some(false)), now);
    assert_eq!(status.seek_revision, 8);
    assert_eq!(status.confirmed_position, Some(Duration::ZERO));
}
