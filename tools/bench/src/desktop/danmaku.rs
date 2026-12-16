use super::{Macos, Session, Targets, sample, wait_for_window_matching, perf};
use crate::{
    adapters::TargetName,
    benchmark::Usage,
    metrics::median,
    online::Video,
    platform::{EnvironmentProbe, macos::observation::wait_until},
};
use anyhow::{Context, Result, ensure};
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const VIDEO: &str = "BV1yt4y1Q7SS";
const START: u64 = 56;
const SECONDS: u64 = 15;
const PREROLL: u64 = 26;
const RESOLUTION: (u32, u32) = (1920, 816);

#[derive(Args)]
pub struct Options {
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..=100))]
    runs: u32,
    #[arg(long, default_value = "outputs/bench/danmaku")]
    out: PathBuf,
}

fn settings(enabled: bool) -> Value {
    json!({
        "auto_check_updates": false,
        "watch_sync_enabled": false,
        "media": {
            "volume": {"level": 0, "limit": 100},
            "video_quality": {"fixed": "P1080"},
            "codecs": ["Avc", "Hevc", "Av1"]
        },
        "danmaku": {
            "enabled": enabled,
            "area": 100, "opacity": 100, "font_size": 21, "line_height": 10,
            "massive": true, "fixed_to_scroll": true, "fixed_speed": true,
            "scroll_duration": 200, "fixed_duration": 200,
            "merge": false, "cloud_level": 0, "blocked": [], "rules": [],
            "avoid_subjects": true
        }
    })
}

#[derive(Serialize, Deserialize)]
struct Frame {
    position: f64,
    enabled: bool,
    resolution: (u32, u32),
    codec: String,
    cues: usize,
    fps: Option<f64>,
    window: (f32, f32),
}

impl Frame {
    fn verify(&self, enabled: bool) -> Result<()> {
        ensure!(
            self.resolution == RESOLUTION && self.codec == "h264",
            "要求 1080P H.264，实际 {:?} {}",
            self.resolution,
            self.codec
        );
        ensure!(self.enabled == enabled, "弹幕开关与预设不符");
        ensure!(
            if enabled {
                self.cues > 0 && self.fps.is_some_and(|n| n > 0.)
            } else {
                self.fps.is_none()
            },
            "弹幕重绘状态与预设不符，弹幕数 {}，帧率 {:?}",
            self.cues,
            self.fps
        );
        Ok(())
    }
}

#[derive(Serialize)]
struct Reading {
    round: u32,
    enabled: bool,
    before: Frame,
    after: Frame,
    usage: Usage,
}

fn latest(path: &Path) -> Result<Option<Frame>> {
    let data = fs::read_to_string(path)?;
    data.split_inclusive('\n')
        .rev()
        .filter(|line| line.ends_with('\n'))
        .find_map(|line| line.strip_prefix("danmaku "))
        .map(serde_json::from_str)
        .transpose()
        .context("读取播放状态")
}

fn measure(
    session: &mut Session,
    home: &Path,
    video: &Video,
    round: u32,
    enabled: bool,
) -> Result<Reading> {
    let config = home.join("Library/Application Support/giligili");
    fs::create_dir_all(&config)?;
    fs::write(config.join("settings.json"), serde_json::to_vec(&settings(enabled))?)?;
    let path = home.join("events");
    let start = Instant::now();
    let child = Command::new(&session.target.executable)
        .env("HOME", home)
        .env("GILIGILI_PERF_WORKER", "1")
        .env("GILIGILI_PERF_DANMAKU", format!("{}?t={}", video.web_url(), START - PREROLL))
        .stdin(Stdio::null())
        .stdout(fs::File::create(&path)?)
        .stderr(Stdio::null())
        .spawn()?;
    let pid = child.id() as i32;
    session.launcher = Some(child);
    let root = wait_for_window_matching(session, start, |members| {
        perf::check_background(pid)?;
        Macos.has_perf_window(members)
    })?;
    ensure!(pid == root.pid, "测试实例不匹配");
    let before = loop {
        perf::check_background(pid)?;
        if let Some(frame) = latest(&path)?
            && frame.position >= START as f64
        {
            break frame;
        }
        ensure!(start.elapsed() < Duration::from_secs(PREROLL + 30), "等待播放超时");
        wait_until(Instant::now() + Duration::from_millis(50))?;
    };
    before.verify(enabled)?;
    ensure!(before.position < START as f64 + 0.6, "错过采样起点 {}", before.position);
    let usage = sample(session, root, SECONDS, |_| {
        perf::check_background(pid)?;
        ensure!(Macos.has_perf_window(&[root])?, "后台窗口不可见");
        latest(&path)?.context("未读取到播放状态")?.verify(enabled)
    })?;
    perf::check_background(pid)?;
    let after = latest(&path)?.context("未读取到结束进度")?;
    after.verify(enabled)?;
    ensure!(
        before.window == after.window && (after.position - before.position - SECONDS as f64).abs() < 1.,
        "采样进度或窗口异常 {}–{}",
        before.position,
        after.position
    );
    Ok(Reading { round, enabled, before, after, usage })
}

pub fn run(options: Options) -> Result<()> {
    let video = Video::from_bvid(VIDEO)?;
    let (worker, _) = perf::build_worker()?;
    let apps = Targets {
        targets: vec![TargetName::Giligili],
        target_override: vec![(TargetName::Giligili, worker)],
        runs: 1,
    };
    let mut readings = Vec::new();
    let version = env!("CARGO_PKG_VERSION");
    fs::create_dir_all(&options.out)?;
    for round in 1..=options.runs {
        for enabled in [round % 2 == 0, round % 2 == 1] {
            let home = tempfile::tempdir()?;
            let state = if enabled { "开" } else { "关" };
            eprintln!(
                "{VIDEO} 第 {round}/{} 轮 · 弹幕{state} · 1080P · {START}–{} s",
                options.runs,
                START + SECONDS
            );
            apps.run(None, |session| {
                let reading = measure(session, home.path(), &video, round, enabled)?;
                let label = format!("弹幕{state}    {}", reading.usage);
                readings.push(reading);
                Ok(label)
            })?;
        }
    }
    let summary = |enabled| -> Result<Usage> {
        let rows = readings.iter().filter(|r| r.enabled == enabled);
        Ok(Usage {
            cpu: median(rows.clone().map(|r| r.usage.cpu)).context("缺少 CPU 采样")?,
            memory_mb: median(rows.map(|r| r.usage.memory_mb)).context("缺少内存采样")?,
        })
    };
    let off = summary(false)?;
    let on = summary(true)?;
    let cpu = on.cpu - off.cpu;
    let memory = on.memory_mb - off.memory_mb;
    let path = options.out.join("result.json");
    let result = json!({
        "video": VIDEO, "quality": "1080P", "codec": "H.264", "version": version,
        "environment": Macos.snapshot(), "profile": "release passive worker",
        "start_s": START, "seconds": SECONDS, "settings": settings(true), "readings": readings,
        "median": {"off": off, "on": on},
        "delta": {"cpu_percentage_points": cpu, "memory_mb": memory}
    });
    fs::write(&path, serde_json::to_vec_pretty(&result)?)?;
    println!(
        "关闭 {off}\n开启 {on}\n变化 CPU {cpu:+.2} 个百分点，内存 {memory:+.2} MB\n{}",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_conditions_share_the_same_profile() {
        let mut on = settings(true);
        on["danmaku"]["enabled"] = json!(false);
        assert_eq!(on, settings(false));
    }

    #[test]
    fn requires_matching_stream_and_actual_overlay_activity() -> Result<()> {
        let mut frame = Frame {
            position: 56.,
            enabled: true,
            resolution: RESOLUTION,
            codec: "h264".into(),
            cues: 200,
            fps: None,
            window: (1120., 821.),
        };
        assert!(frame.verify(true).is_err());
        frame.fps = Some(60.);
        frame.verify(true)?;
        frame.enabled = false;
        assert!(frame.verify(false).is_err());
        frame.fps = None;
        frame.verify(false)?;
        frame.resolution = (1280, 544);
        assert!(frame.verify(false).is_err());
        Ok(())
    }
}
