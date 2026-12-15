use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

use media_core::playback::{Buffer, HardwareDecode, OutputOptions, Start, Update};
use media_core::source::{LocalMedia, Media};

use super::*;

fn cached_player(paused: bool) -> Mpv {
    let (mpv, configured) = initialize_mpv(|init| {
        init.set_option("pause", paused)?;
        init.set_option("cache-secs", 37.0)?;
        init.set_option("demuxer-readahead-secs", 2.0)
    })
    .unwrap();
    configured.unwrap();
    mpv
}

fn cache_settings(mpv: &Mpv) -> (f64, f64, bool) {
    (
        mpv.get_property::<f64>("options/cache-secs").unwrap(),
        mpv.get_property::<f64>("options/demuxer-readahead-secs").unwrap(),
        read_flag(mpv, "pause").unwrap(),
    )
}

#[test]
fn preview_limits_read_ahead_until_playback_starts() {
    let mpv = cached_player(true);
    let mut pause = PlaybackPause::new(&mpv, true, Some(PREVIEW_READ_AHEAD));
    assert_eq!(cache_settings(&mpv), (PREVIEW_READ_AHEAD.as_secs_f64(), 2.0, true));
    pause.set_startup_hold(&mpv, true).unwrap();
    pause.resume(&mpv, false).unwrap();
    assert_eq!(cache_settings(&mpv), (PREVIEW_READ_AHEAD.as_secs_f64(), 2.0, true));
    pause.set_startup_hold(&mpv, false).unwrap();
    assert_eq!(cache_settings(&mpv), (37.0, 2.0, false));
}

#[test]
fn suspension_restores_the_configured_read_ahead_and_pause() {
    let mpv = cached_player(false);
    let mut pause = PlaybackPause::default();
    pause.suspend(&mpv).unwrap();
    pause.suspend(&mpv).unwrap();
    assert_eq!(cache_settings(&mpv), (0.0, 0.0, true));
    pause.resume(&mpv, false).unwrap();
    assert_eq!(cache_settings(&mpv), (37.0, 2.0, false));
}

#[test]
fn playing_video_reports_timing_samples_and_clears_them_when_paused() {
    let backend = MpvBackend::default();
    let video = video();
    let (player, mut updates) = start(&backend, video.path(), false);
    let measured = next_matching(&mut updates, |update| {
        update.status.as_ref().is_some_and(|status| {
            status.stats.render_call.is_some() && status.stats.delivery_interval.is_some()
        })
    });
    let timings = measured.status.unwrap().stats;
    assert!(timings.render_call.is_some_and(|t| t.samples > 0 && t.p95 >= t.p50));
    assert!(timings.delivery_interval.is_some_and(|t| t.p95 > Duration::ZERO));
    player.send(Command::SetPaused(true));
    let paused = next_matching(&mut updates, |update| {
        update
            .status
            .as_ref()
            .is_some_and(|status| status.phase == Phase::Paused)
    });
    let stats = paused.status.unwrap().stats;
    assert!(stats.render_call.is_none() && stats.delivery_interval.is_none());
    drop(player);
    backend.wait_for_stopped_players();
}

#[test]
#[ignore = "requires GPU rendering"]
fn changing_the_shader_restarts_profiling_before_the_next_sample() {
    use media_core::playback::{EnhancementState, SuperResolution};

    let backend = MpvBackend::default();
    let video = video();
    let mut options = video_options(false);
    options.output.hardware = HardwareDecode::Auto;
    let (player, mut updates) = backend
        .start(Source::File(video.path().to_owned()), String::new(), options, "GiliGili test")
        .unwrap();
    player.resize(64., 64., 1.);
    for mode in [SuperResolution::Fsr, SuperResolution::Anime4kS] {
        player.send(Command::SetSuperResolution(mode));
        let switching = next_matching(&mut updates, |update| {
            update.status.as_ref().is_some_and(|status| {
                status.super_resolution.selected == mode && status.phase == Phase::Playing
            })
        });
        let stats = switching.status.unwrap().stats;
        assert!(stats.delivery_interval.is_none() && stats.render_call.is_none());
        let measured = next_matching(&mut updates, |update| {
            update
                .status
                .as_ref()
                .is_some_and(|status| status.stats.render_call.is_some())
        });
        let status = measured.status.unwrap();
        assert_eq!(status.super_resolution.selected, mode);
        assert_eq!(status.super_resolution.state, EnhancementState::Submitted);
        assert!(status.stats.delivery_interval.is_some());
    }
    drop(player);
    backend.wait_for_stopped_players();
}

#[test]
fn hidden_video_advances_without_frames_and_repaints_a_paused_seek_on_return() {
    let backend = MpvBackend::default();
    let video = video();
    let (player, mut updates) = start(&backend, video.path(), false);
    next_matching(&mut updates, |update| update.frame.is_some());
    let gate = player.output_gate();
    gate.set_video_visible(false);
    player.send(Command::SetVolume(12));
    let hidden = next_matching(&mut updates, |update| {
        update.status.as_ref().is_some_and(|status| status.volume == Some(12))
    });
    assert!(hidden.frame.is_none());
    let start = hidden.status.unwrap().position;
    next_matching(&mut updates, |update| {
        assert!(update.frame.is_none());
        update
            .status
            .as_ref()
            .is_some_and(|status| status.phase == Phase::Playing && status.position > start)
    });
    player.send(Command::SetPaused(true));
    player.send(Command::SeekTo { position: 4., revision: 1 });
    next_matching(&mut updates, |update| {
        assert!(update.frame.is_none());
        update
            .status
            .as_ref()
            .is_some_and(|status| status.phase == Phase::Paused && status.seek_revision == 1)
    });
    gate.set_video_visible(true);
    next_matching(&mut updates, |update| update.frame.is_some());
    player.send(Command::SetPaused(false));
    next_matching(&mut updates, |update| {
        update
            .status
            .as_ref()
            .is_some_and(|status| status.phase == Phase::Playing && status.position > 4.)
    });
    drop(player);
    backend.wait_for_stopped_players();
}

#[test]
fn a_suspended_player_repaints_after_resuming_paused() {
    let backend = MpvBackend::default();
    let video = video();
    let (player, mut updates) = start(&backend, video.path(), false);
    let first = next_matching(&mut updates, |update| update.frame.is_some());
    assert!(first.status.is_some_and(|status| status.phase == Phase::Playing));

    player.send(Command::Suspend);
    player.send(Command::SetVolume(12));
    let hidden = next_matching(&mut updates, |update| {
        update.status.as_ref().is_some_and(|status| status.volume == Some(12))
    });
    assert!(hidden.frame.is_none());
    assert!(hidden.status.is_some_and(|status| status.phase == Phase::Paused));

    player.send(Command::Resume { paused: true });
    let visible = next_matching(&mut updates, |update| update.frame.is_some());
    assert!(visible.status.is_none_or(|status| status.phase == Phase::Paused));

    player.send(Command::SetPaused(false));
    next_matching(&mut updates, |update| {
        update
            .status
            .as_ref()
            .is_some_and(|status| status.phase == Phase::Playing)
    });

    drop(player);
    backend.wait_for_stopped_players();
}

#[cfg(target_os = "macos")]
#[test]
fn an_enqueued_capture_survives_session_replacement() {
    let backend = MpvBackend::default();
    let video = video();
    let (player, mut updates) = start(&backend, video.path(), true);
    let first = next_matching(&mut updates, |update| update.frame.is_some());
    let media_core::playback::Frame::Shared(frame) = first.frame.unwrap() else {
        panic!("CoreVideo shared frame unavailable");
    };

    let capture = player.capture(frame);
    let (replacement, mut updates) = start(&backend, video.path(), true);
    assert_eq!(
        complete(capture, Instant::now() + Duration::from_secs(5))
            .unwrap()
            .into_bgra()
            .dimensions(),
        (16, 16)
    );
    next_matching(&mut updates, |update| update.frame.is_some());
    assert!(!player.is_running());

    drop(replacement);
    backend.wait_for_stopped_players();
}

fn video() -> tempfile::NamedTempFile {
    let mut video = tempfile::Builder::new().suffix(".y4m").tempfile().unwrap();
    video.write_all(b"YUV4MPEG2 W16 H16 F10:1 Ip A1:1 C420jpeg\n").unwrap();
    for _ in 0..80 {
        video.write_all(b"FRAME\n").unwrap();
        video.write_all(&[128; 384]).unwrap();
    }
    video
}

#[test]
fn split_audio_recovery_keeps_the_first_frame_paused_until_audio_is_selected() {
    let backend = MpvBackend::default();
    let video = video();
    let mut audio = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
    audio
        .write_all(b"RIFF\x24\xfa\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0")
        .unwrap();
    audio
        .write_all(b"\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\0\xfa\0\0")
        .unwrap();
    audio.write_all(&[128; 64_000]).unwrap();
    let missing = audio.path().with_extension("missing").to_string_lossy().into_owned();
    let source = Source::Online(Media {
        candidates: vec![MediaCandidate {
            url: video.path().to_string_lossy().into_owned(),
            audio: Some(Arc::new(AudioCandidates {
                primary: missing.clone(),
                backups: vec![missing, audio.path().to_string_lossy().into_owned()],
            })),
        }],
        referer: "https://example.org/".into(),
    });
    let (player, mut updates) = backend
        .start(source, String::new(), video_options(true), "GiliGili test")
        .unwrap();
    let first = next_matching(&mut updates, |update| update.frame.is_some());
    let status = first.status.unwrap();
    assert!(status.phase == Phase::Paused);
    assert!(status.info.unwrap().audio.is_some());
    drop(player);
    backend.wait_for_stopped_players();
}

#[test]
fn cached_video_with_volume_gain_starts_at_the_requested_position() {
    let backend = MpvBackend::default();
    let video = video();
    let mut options = video_options(true);
    let position = Duration::from_secs(2);
    options.start.position = Some(position);
    let source = Source::Local(LocalMedia {
        tracks: LocalTracks::Video {
            parts: vec![(video.path().to_owned(), 8_000)],
            audio: None,
        },
        volume: Some(TrackVolume {
            measured_i: -15.,
            measured_tp: -1.,
            target_i: -18.,
            target_tp: -1.,
        }),
    });
    let (player, mut updates) = backend.start(source, String::new(), options, "GiliGili test").unwrap();
    let first = next_matching(&mut updates, |update| update.frame.is_some());
    let status = first.status.unwrap();
    assert!(status.phase == Phase::Paused);
    assert_eq!(status.confirmed_position, Some(position));
    drop(player);
    backend.wait_for_stopped_players();
}

#[test]
fn preview_volume_and_session_do_not_replace_regular_playback() {
    let backend = MpvBackend::default();
    let video = video();
    let (regular, mut regular_updates) = start(&backend, video.path(), true);
    next_matching(&mut regular_updates, |update| update.frame.is_some());
    let mut options = video_options(true);
    options.output.volume.level = 0;
    let (preview, mut updates) = backend
        .start_preview(Source::File(video.path().to_owned()), String::new(), options, "GiliGili test")
        .unwrap();
    preview.output_gate().set_muted(true);
    let first = next_matching(&mut updates, |update| update.frame.is_some());
    assert!(
        first
            .status
            .is_some_and(|status| status.phase == Phase::Paused && status.position == 0.)
    );
    preview.send(Command::SetPaused(false));
    next_matching(&mut updates, |update| {
        update
            .status
            .as_ref()
            .is_some_and(|status| status.phase == Phase::Playing && status.position > 0.)
    });
    assert!(regular.is_running() && !regular.output_gate().muted());
    preview.send(Command::SetVolume(28));
    preview.output_gate().set_muted(false);
    next_matching(&mut updates, |update| {
        update.status.as_ref().is_some_and(|status| status.volume == Some(28))
    });
    drop(preview);
    backend.wait_for_stopped_players();
    assert!(regular.is_running());
    regular.send(Command::SetPaused(false));
    next_matching(&mut regular_updates, |update| {
        update
            .status
            .as_ref()
            .is_some_and(|status| status.phase == Phase::Playing)
    });
    drop(regular);
    backend.wait_for_stopped_players();
}

fn video_options(paused: bool) -> Options {
    Options {
        start: Start { position: None, paused },
        mode: Mode::Video,
        video: Default::default(),
        output: OutputOptions {
            hardware: HardwareDecode::Off,
            super_resolution: Default::default(),
            hdr: Default::default(),
            buffer: Buffer::VOD,
            volume: Default::default(),
        },
        #[cfg(target_os = "macos")]
        target: Some(media_core::playback::Target::CoreVideo),
        #[cfg(not(target_os = "macos"))]
        target: None,
        startup_trace: None,
    }
}

fn start(backend: &MpvBackend, path: &Path, paused: bool) -> (Box<dyn Player>, Updates) {
    backend
        .start(
            Source::File(path.to_owned()),
            String::new(),
            video_options(paused),
            "GiliGili test",
        )
        .unwrap()
}

fn next_matching(updates: &mut Updates, matches: impl Fn(&Update) -> bool) -> Update {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let update = complete(updates.next(), deadline).expect("playback closed");
        if let Some(Phase::Failed(error)) = update.status.as_ref().map(|status| &status.phase) {
            panic!("playback failed: {error}");
        }
        if matches(&update) {
            return update;
        }
    }
}

fn complete<F: Future>(future: F, deadline: Instant) -> F::Output {
    struct Unpark(thread::Thread);

    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for playback");
        thread::park_timeout(remaining);
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires DMA-BUF and native fence support"]
fn paused_mirror_stays_shared_and_import_failure_recovers_without_playing() {
    use media_core::playback::{Frame, Target};
    let mut video = tempfile::Builder::new().suffix(".y4m").tempfile().unwrap();
    video.write_all(b"YUV4MPEG2 W64 H32 F24:1 Ip A1:1 C420jpeg\n").unwrap();
    for _ in 0..8 {
        video.write_all(b"FRAME\n").unwrap();
        for _ in 0..32 {
            video.write_all(&[32; 32]).unwrap();
            video.write_all(&[224; 32]).unwrap();
        }
        video.write_all(&[128; 1024]).unwrap();
    }
    let backend = MpvBackend::default();
    let mut options = video_options(true);
    options.target = Some(Target::DmaBuf(video_frame::linux::Target {
        render_node: "/dev/dri/renderD128".into(),
        hdr: false,
    }));
    let (player, mut updates) = backend
        .start(Source::File(video.path().into()), String::new(), options, "GiliGili test")
        .unwrap();
    player.resize(128., 64., 1.);
    let shared = |updates: &mut Updates| {
        let update = next_matching(updates, |u| u.frame.is_some());
        let Some(Frame::Shared(frame)) = update.frame else {
            panic!("expected DMA-BUF")
        };
        assert_eq!(frame.size(), [64, 32]);
        frame
    };
    let first = shared(&mut updates);
    let capture = |frame| {
        complete(player.capture(frame), Instant::now() + Duration::from_secs(5))
            .unwrap()
            .into_bgra()
    };
    let normal = capture(first);
    assert!(normal.get_pixel(8, 8)[0] < normal.get_pixel(56, 8)[0]);
    player.send(Command::SetMirror(true));
    let mirrored = shared(&mut updates);
    let image = capture(mirrored.clone());
    assert!(image.get_pixel(8, 8)[0] > image.get_pixel(56, 8)[0]);
    mirrored.reject_import(|| "test import failure".into());
    let fallback = next_matching(&mut updates, |u| matches!(u.frame, Some(Frame::Pixels(_))));
    let Some(Frame::Pixels(image)) = fallback.frame else {
        unreachable!()
    };
    let image = image.into_bgra();
    assert!(image.get_pixel(8, 8)[0] > image.get_pixel(image.width() - 8, 8)[0]);
    drop(player);
    backend.wait_for_stopped_players();
}
