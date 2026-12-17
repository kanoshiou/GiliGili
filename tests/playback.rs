use std::{
    env,
    error::Error,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use app_ui::playback_test::{self, Input, Sample, Step};
use serde_json::json;
use storage::{backup, cache::Cache, offline};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return Err("隐藏窗口播放测试目前仅支持 macOS 和 Linux".into());
    }
    if let Some(input) = env::var_os("GILIGILI_PLAYBACK_WORKER") {
        let input = if env::var_os("GILIGILI_PLAYBACK_CONTROLS").is_some() {
            Input::Controls(input.into())
        } else if let Some(bvid) = input.to_str().and_then(app_core::links::Bvid::parse) {
            Input::Online(bvid)
        } else {
            Input::File(input.into())
        };
        return worker(input);
    }
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.first().is_some_and(|arg| arg == "--controls") {
        if args.len() > 2 {
            return Err("用法：--controls [本地视频路径]".into());
        }
        return run(args.get(1).map_or("local", String::as_str), true);
    }
    let inputs = if args.is_empty() {
        vec!["local".into(), "BV1GJ411x7h7".into()]
    } else {
        args
    };
    let mut failed = Vec::new();
    for input in inputs {
        if let Err(error) = run(&input, false) {
            eprintln!("{input} 测试失败，{error}");
            failed.push(input);
        }
    }
    if !failed.is_empty() {
        return Err(failed.join(", ").into());
    }
    Ok(())
}

fn run(input: &str, controls: bool) -> Result<()> {
    let root = tempfile::tempdir()?;
    let source = if input == "local" {
        let file = root.path().join(if controls { "controls.mp4" } else { "1080p60.mp4" });
        let status = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                if controls {
                    "testsrc2=size=320x180:rate=30"
                } else {
                    "testsrc2=size=1920x1080:rate=60"
                },
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-t",
                if controls { "5" } else { "15" },
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "120",
                "-c:a",
                "aac",
            ])
            .arg(&file)
            .status()?;
        if !status.success() {
            return Err("生成测试视频失败".into());
        }
        file
    } else if !controls && app_core::links::Bvid::parse(input).is_some() {
        input.into()
    } else {
        Path::new(input).canonicalize()?
    };
    eprintln!("播放测试 {input}");
    let mut command = Command::new(env::current_exe()?);
    if controls {
        command.env("GILIGILI_PLAYBACK_CONTROLS", "1");
    }
    for key in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"] {
        command.env_remove(key);
    }
    let mut child = command
        .env("HOME", root.path())
        .env("GILIGILI_PLAYBACK_WORKER", source)
        .current_dir(root.path())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(if controls { 25 } else { 135 });
    loop {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(());
            }
            return Err(status.to_string().into());
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Err("测试进程超时".into());
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn worker(input: Input) -> Result<()> {
    let source = match &input {
        Input::File(path) | Input::Controls(path) => {
            path.file_name().unwrap_or_default().to_string_lossy().into_owned()
        }
        Input::Online(id) => id.to_string(),
    };
    playback_test::run(
        backup::LocalFiles,
        media_mpv::MpvBackend::default(),
        |prefs| {
            let cache = Cache::open_or_memory(prefs.cache_max_bytes);
            Ok(app_core::Application::new(
                adapter::connect(prefs, cache)?,
                storage::Repositories,
                backup::WebDav,
                offline::LocalFiles,
            )
            .with_snapshots(storage::snapshots::PageSnapshots::open_or_memory()))
        },
        input,
        move |sample| assess(&source, sample),
    );
    Ok(())
}

fn assess(source: &str, sample: Sample) -> bool {
    let first = sample.frames[0];
    let end = first + sample.window();
    let longest = sample
        .frames
        .windows(2)
        .take_while(|w| w[0] < end)
        .map(|w| w[1].min(end) - w[0])
        .max()
        .unwrap_or_default();
    let mut av = sample.av_offsets_ms;
    av.sort_by(f64::total_cmp);
    let p95 = (av.len() >= 10).then(|| av[(av.len() * 95).div_ceil(100) - 1]);
    let mut failures = Vec::new();
    if longest > Duration::from_millis(100) {
        failures.push("交帧间隔超过 100ms".to_owned());
    }
    match p95 {
        None => failures.push("音画样本不足".to_owned()),
        Some(value) if value > 50. => failures.push("音画偏差 P95 超过 50ms".to_owned()),
        _ => {}
    }
    match sample.position {
        None => failures.push("未确认播放位置".to_owned()),
        Some(pos) if (pos - sample.target).abs() > 0.25 => {
            failures.push(format!("播放位置误差超过 250ms，目标 {:.2}s，实际 {pos:.2}s", sample.target))
        }
        _ => {}
    }
    if matches!(sample.step, Step::Forward | Step::Backward) && first > Duration::from_millis(500) {
        failures.push("跳转后首帧距操作超过 500ms".to_owned());
    }
    println!(
        "{}",
        json!({
            "source": source,
            "step": format!("{:?}", sample.step),
            "first_frame_ms": (first.as_secs_f64() * 1000.).round(),
            "max_gap_ms": (longest.as_secs_f64() * 1000.).round(),
            "av_abs_p95_ms": p95.map(f64::round),
            "failures": failures,
        })
    );
    failures.is_empty()
}
