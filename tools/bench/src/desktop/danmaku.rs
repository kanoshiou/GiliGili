use super::{Macos, Session, Targets, sample, wait_for_window_matching, perf};
use crate::{
    adapters::{TargetName, presets::TargetAdapter},
    benchmark::Usage,
    metrics::median,
    online::Video,
    platform::{WindowObserver, EnvironmentProbe, macos::observation::wait_until},
};
use anyhow::{Context, Result, ensure};
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const VIDEO: &str = "BV1yt4y1Q7SS";
const START: u64 = 56;
const SECONDS: u64 = 15;
const PREROLL: u64 = 26;
const RESOLUTION: (u32, u32) = (1920, 816);

#[derive(Args)]
pub struct Options {
    #[arg(long, help = "前台播放，切换至其他应用时停止测试")]
    foreground: bool,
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
    interval_cues: usize,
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
                self.interval_cues > 0
                    && self.interval_cues <= self.cues
                    && self.fps.is_some_and(|n| n > 0.)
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
    foreground: bool,
) -> Result<Reading> {
    let config = home.join("Library/Application Support/giligili");
    fs::create_dir_all(&config)?;
    fs::write(config.join("settings.json"), serde_json::to_vec(&settings(enabled))?)?;
    let path = home.join("events");
    let start = Instant::now();
    fs::File::create(&path)?;
    let accounts = std::env::home_dir()
        .context("无法定位用户目录")?
        .join("Library/Application Support/giligili");
    let mut open = Command::new("/usr/bin/open");
    if !foreground {
        open.arg("-g");
    }
    let mode = if foreground { "foreground" } else { "1" };
    session.launcher = Some(
        open.args(["-n", "--env"])
            .arg(format!("GILIGILI_PERF_WORKER={mode}"))
            .arg("--env")
            .arg(format!("HOME={}", home.display()))
            .arg("--env")
            .arg(format!("GILIGILI_PERF_DANMAKU={}?t={}", video.web_url(), START - PREROLL))
            .arg("--env")
            .arg(format!("GILIGILI_PERF_ACCOUNTS={}", accounts.display()))
            .arg("--env")
            .arg(format!("GILIGILI_PERF_INTERVAL={START}-{}", START + SECONDS))
            .arg("--stdout")
            .arg(&path)
            .arg(&session.target.path)
            .spawn()?,
    );
    let root = wait_for_window_matching(session, start, |members| {
        ensure!(
            !fs::read_to_string(&path)?.contains("account-error"),
            "请确认已选择播放账号且登录有效"
        );
        if foreground {
            return Macos.has_main_window(members);
        }
        for member in members {
            perf::check_background(member.pid)?;
        }
        Macos.has_perf_window(members)
    })?;
    let pid = root.pid;
    let check_focus = || -> Result<()> {
        if !foreground {
            return perf::check_background(pid);
        }
        ensure!(
            objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
                .is_some_and(|app| app.isActive()),
            "测试窗口已离开前台，停止采样"
        );
        Ok(())
    };
    let before = loop {
        check_focus()?;
        if let Some(frame) = latest(&path)?
            && frame.position >= START as f64
        {
            break frame;
        }
        ensure!(start.elapsed() < Duration::from_secs(PREROLL + 30), "等待播放超时");
        wait_until(Instant::now() + Duration::from_millis(50))?;
    };
    ensure!(
        fs::read_to_string(&path)?
            .lines()
            .any(|line| line == "account-verified"),
        "未验证播放账号"
    );
    before.verify(enabled)?;
    ensure!(before.position < START as f64 + 0.6, "错过采样起点 {}", before.position);
    let mut last_position = before.position;
    let usage = sample(session, root, SECONDS, |_| {
        check_focus()?;
        let frame = latest(&path)?.context("未读取到播放状态")?;
        ensure!(
            frame.position > last_position && frame.window == before.window,
            "播放中断或窗口改变"
        );
        last_position = frame.position;
        frame.verify(enabled)
    })?;
    check_focus()?;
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
    let temp = tempfile::tempdir()?;
    let bundle = temp.path().join("DanmakuBench.app");
    let contents = bundle.join("Contents");
    let installed = TargetName::Giligili.resolve(&Macos, None)?;
    let frameworks = installed.path.join("Contents/Frameworks");
    ensure!(frameworks.join("libmpv.2.dylib").is_file(), "已安装的 GiliGili 缺少 libmpv");
    fs::create_dir_all(contents.join("MacOS"))?;
    std::os::unix::fs::symlink(frameworks, contents.join("Frameworks"))?;
    fs::copy(worker, contents.join("MacOS/perf-worker"))?;
    let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>io.github.wenmou.giligili.danmaku-bench</string>
<key>CFBundleExecutable</key><string>perf-worker</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
</dict></plist>"#;
    let plist = plist.replace(
        "<key>LSUIElement</key><true/>",
        if options.foreground {
            ""
        } else {
            "<key>LSUIElement</key><true/>"
        },
    );
    fs::write(contents.join("Info.plist"), plist)?;
    let apps = Targets {
        targets: vec![TargetName::Giligili],
        target_override: vec![(TargetName::Giligili, bundle)],
        runs: 1,
    };
    let mut readings = Vec::new();
    let version = env!("CARGO_PKG_VERSION");
    fs::create_dir_all(&options.out)?;
    let mut samples = fs::File::create(options.out.join("readings.jsonl"))?;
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
                let reading = measure(session, home.path(), &video, round, enabled, options.foreground)?;
                let label = format!(
                    "弹幕{state}    {}    区间 {} 条",
                    reading.usage, reading.after.interval_cues
                );
                use std::io::Write;
                serde_json::to_writer(&mut samples, &reading)?;
                writeln!(samples)?;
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
    let count = median(
        readings
            .iter()
            .filter(|r| r.enabled)
            .map(|r| r.after.interval_cues as f64),
    )
    .context("缺少弹幕计数")?;
    println!("已验证播放账号 · {START}–{} 秒弹幕中位数 {count} 条", START + SECONDS);
    let path = options.out.join("result.json");
    let result = json!({
        "account": "verified_playback", "interval_cues_median":count, "video": VIDEO, "quality": "1080P", "codec": "H.264", "version": version,
        "environment": Macos.snapshot(), "profile": if options.foreground { "release foreground worker" } else { "release passive worker" },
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
            interval_cues: 30,
            fps: None,
            window: (1120., 821.),
        };
        assert!(frame.verify(true).is_err());
        frame.fps = Some(60.);
        frame.verify(true)?;
        frame.interval_cues = 0;
        assert!(frame.verify(true).is_err());
        frame.enabled = false;
        assert!(frame.verify(false).is_err());
        frame.fps = None;
        frame.verify(false)?;
        frame.resolution = (1280, 544);
        assert!(frame.verify(false).is_err());
        Ok(())
    }
}
