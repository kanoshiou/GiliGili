use super::*;

#[test]
fn endpoints_only_publish_http_origin_and_path() {
    let endpoint =
        cdn_endpoint("https://name:password@first.example:8443/a;b?signature=SECRET#private").unwrap();
    assert_eq!(endpoint.host, "first.example");
    assert_eq!(endpoint.url, "https://first.example:8443/a;b");

    let endpoint = cdn_endpoint("http://[::1]:8443/audio.m4a?token=secret").unwrap();
    assert_eq!(endpoint.host, "[::1]");
    assert_eq!(endpoint.url, "http://[::1]:8443/audio.m4a");

    for source in [
        "/Users/example/video.mp4",
        "C:\\Downloads\\video.mp4",
        "file:///video.mp4",
        "ftp://first.example/video",
        "//first.example/video",
        "https:first.example/video",
        "https:///first.example/video",
        "https://first.example/video\r\nCookie: secret",
    ] {
        assert!(cdn_endpoint(source).is_none(), "{source}");
    }
}

#[test]
fn segmented_playback_only_reports_the_first_segments_endpoint() {
    let first = "https://first.example/片段;a?signature=first";
    let second = "https://second.example/video?signature=second";
    let edl = format!("edl://%{}%{first};%{}%{second}", first.len(), second.len());
    let endpoint = cdn_endpoint(&edl).unwrap();
    assert_eq!(endpoint.host, "first.example");
    assert_eq!(endpoint.url, "https://first.example/%E7%89%87%E6%AE%B5;a");

    let edl = format!("edl://{second},0,10;{first}");
    assert_eq!(cdn_endpoint(&edl).unwrap().url, "https://second.example/video");
    assert!(cdn_endpoint("edl://%999%https://first.example").is_none());
    assert!(cdn_endpoint(&format!("edl:///local/path;{second}")).is_none());
}

#[test]
fn diagnostics_distinguish_component_depth_from_average_pixel_storage() {
    for (format, depth) in [
        ("yuv420p", Some(8)),
        ("yuv422p10be", Some(10)),
        ("yuv420p10", Some(10)),
        ("p010", Some(10)),
        ("p012le", Some(12)),
        ("yuv444p16", Some(16)),
        ("videotoolbox", None),
        ("d3d11", None),
        ("yuv420pf", None),
    ] {
        assert_eq!(pixel_depth(format), depth, "{format}");
    }
}

#[test]
fn dynamic_range_needs_reported_color_metadata() {
    assert_eq!(dynamic_range(Some("bt.2020"), None, Some(10), true), None);
    assert_eq!(
        dynamic_range(Some("bt.2020"), Some("pq"), Some(10), true),
        Some(DynamicRange::Hdr10)
    );
    assert_eq!(
        dynamic_range(Some("bt.2020"), Some("pq"), Some(10), false),
        Some(DynamicRange::Pq)
    );
    assert_eq!(dynamic_range(None, Some("hlg"), None, false), Some(DynamicRange::Hlg));
    assert_eq!(dynamic_range(None, Some("bt.1886"), None, false), Some(DynamicRange::Sdr));
}

#[test]
fn profiling_separates_submission_from_delivery_and_resets_between_streams() {
    let mut measurements = Measurements::default();
    let start = Instant::now();
    measurements.render.sample(start, true);
    for i in 1..=20 {
        measurements.render_call(Duration::from_millis(21 - i));
        measurements.delivered(start + Duration::from_millis(i * 50));
    }
    let second = start + STATS_INTERVAL;
    assert_eq!(measurements.render.sample(second, true), Some(20.));
    assert_eq!(
        measurements.render.calls.summary,
        Some(FrameTimings {
            samples: 20,
            p50: Duration::from_millis(10),
            p95: Duration::from_millis(19),
        })
    );
    assert_eq!(measurements.render.intervals.summary.map(|s| s.samples), Some(19));
    measurements.delivered(second + Duration::from_millis(50));
    measurements.render.sample(second + STATS_INTERVAL, true);
    assert_eq!(measurements.render.calls.summary, None);
    assert_eq!(
        measurements.render.intervals.summary.map(|s| s.p95),
        Some(Duration::from_millis(50))
    );
    measurements.reset_timings();
    assert_eq!(measurements.render.fps, Some(1.));
    assert_eq!(measurements.render.intervals.summary, None);
    measurements.render.sample(second + STATS_INTERVAL, true);
    measurements.delivered(second + STATS_INTERVAL);
    measurements.render.sample(second + STATS_INTERVAL * 2, true);
    assert_eq!(measurements.render.intervals.summary, None);
}

#[test]
fn delivery_rate_measures_wall_time_and_restarts_after_pause_or_seek() {
    let start = Instant::now();
    let mut measurements = Measurements::default();
    measurements.frame();
    assert_eq!(measurements.render.sample(start, true), None);
    for _ in 0..30 {
        measurements.frame();
    }
    assert_eq!(measurements.render.sample(start + Duration::from_millis(500), true), None);
    assert_eq!(
        measurements.render.sample(start + Duration::from_millis(1500), true),
        Some(20.)
    );

    let paused = start + Duration::from_secs(2);
    assert_eq!(measurements.render.sample(paused, false), None);
    measurements.frame();

    let resumed = paused + Duration::from_secs(4);
    assert_eq!(measurements.render.sample(resumed, true), None);
    measurements.frame();

    measurements.reset_render();
    let seeked = resumed + Duration::from_secs(3);
    assert_eq!(measurements.render.sample(seeked, true), None);
    for _ in 0..24 {
        measurements.frame();
    }
    assert_eq!(measurements.render.sample(seeked + Duration::from_secs(1), true), Some(24.));
}
