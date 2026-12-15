use std::{
    collections::HashSet,
    env, fs,
    io::{self, Write},
    num::NonZeroU64,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime},
};

use app_ui::soak::{self, Sample};
use media_core::{
    playback::{Backend, Options, Player, SubtitleFile, Updates},
    source::Source,
};
use media_mpv::MpvBackend;
use serde_json::{Value, json};
use storage::{backup, cache::PersistentCache, offline};

const WORKER: &str = "GILIGILI_SOAK_WORKER";
const MIB: u64 = 1024 * 1024;
const MAX_GROWTH: u64 = 32 * MIB;
const MAX_RETAINED: u64 = 96 * MIB;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if !cfg!(target_os = "linux") {
        return Err("内存测试需要 Linux 的 /proc 文件系统".into());
    }
    if let Some(path) = env::var_os(WORKER) {
        return worker(path.into());
    }
    let root = tempfile::tempdir()?;
    let output = env::current_dir()?.join("outputs/memory-soak");
    fs::create_dir_all(&output)?;
    let file = output.join(format!(
        "{}.jsonl",
        SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_millis()
    ));
    println!("采样记录 {}", file.display());
    let duration = (soak::VIDEOS * 3).to_string();
    let status = Command::new("ffmpeg")
        .current_dir(root.path())
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=24",
            "-t",
            &duration,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "72",
            "-f",
            "segment",
            "-segment_time",
            "3",
            "-reset_timestamps",
            "1",
            "-segment_start_number",
            "1",
            "%d.mp4",
        ])
        .status()?;
    if !status.success() {
        return Err("生成测试视频失败".into());
    }
    let mut child = Command::new(env::current_exe()?);
    if let (Some(runtime), Some(display)) =
        (env::var_os("XDG_RUNTIME_DIR"), env::var_os("WAYLAND_DISPLAY"))
    {
        child.env("WAYLAND_DISPLAY", Path::new(&runtime).join(display));
    }
    if env::var_os("XAUTHORITY").is_none()
        && let Some(home) = env::var_os("HOME")
    {
        child.env("XAUTHORITY", Path::new(&home).join(".Xauthority"));
    }
    let mut process = child
        .current_dir(root.path())
        .env(WORKER, &file)
        .env("HOME", root.path())
        .env("XDG_RUNTIME_DIR", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("XDG_CACHE_HOME", root.path().join("cache"))
        .env("XDG_DATA_HOME", root.path().join("data"))
        .env("XDG_STATE_HOME", root.path().join("state"))
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = process.try_wait()? {
            if !status.success() {
                return Err(format!("测试进程退出 {status}").into());
            }
            break;
        }
        if start.elapsed() > Duration::from_secs(1200) {
            process.kill()?;
            process.wait()?;
            return Err("内存测试超时".into());
        }
        thread::sleep(Duration::from_millis(250));
    }
    check(&file)
}

struct Clips(MpvBackend, PathBuf);

impl Clips {
    fn local(&self, media: Source) -> io::Result<Source> {
        let Source::Online(media) = media else {
            return Err(io::Error::other("未收到测试视频流"));
        };
        let cid = media
            .candidates
            .first()
            .and_then(|item| item.url.strip_prefix("https://media.invalid/"))
            .and_then(|path| path.strip_suffix(".mp4"))
            .and_then(|id| id.parse::<NonZeroU64>().ok())
            .ok_or_else(|| io::Error::other("测试媒体地址无效"))?;
        let path = self.1.join(format!("{cid}.mp4"));
        Ok(Source::File(path))
    }
}

impl Backend for Clips {
    fn warm_up(&self) -> io::Result<()> {
        self.0.warm_up()
    }

    fn start(
        &self,
        media: Source,
        title: String,
        options: Options,
        agent: &'static str,
    ) -> io::Result<(Box<dyn Player>, Updates)> {
        self.0.start(self.local(media)?, title, options, agent)
    }

    fn start_preview(
        &self,
        media: Source,
        title: String,
        options: Options,
        agent: &'static str,
    ) -> io::Result<(Box<dyn Player>, Updates)> {
        self.0.start_preview(self.local(media)?, title, options, agent)
    }

    fn prepare_vtt(&self, text: &str) -> io::Result<SubtitleFile> {
        self.0.prepare_vtt(text)
    }

    fn wait_for_stopped_players(&self) {
        self.0.wait_for_stopped_players();
    }
}

fn worker(file: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "linux")]
    memory_allocator::initialize_linux();
    let (tx, rx) = mpsc::channel();
    let output = fs::File::create_new(file)?;
    let monitor = thread::spawn(move || {
        if let Err(error) = record(rx, output) {
            eprintln!("采样失败，{error}");
            std::process::exit(1);
        }
    });
    soak::run(
        backup::LocalFiles,
        Clips(MpvBackend::default(), env::current_dir()?),
        |prefs| {
            let cache = PersistentCache::open_or_memory(prefs.cache_max_bytes);
            Ok(app_core::Application::new(
                adapter::memory_soak(prefs, cache)?,
                storage::Repositories,
                backup::WebDav,
                offline::LocalFiles,
            )
            .with_snapshots(storage::snapshots::PageSnapshots::open_or_memory()))
        },
        move |sample| {
            let _ = tx.send(sample);
        },
    );
    monitor.join().map_err(|_| "采样线程异常退出")?;
    Ok(())
}

fn drm_bytes() -> Option<u64> {
    let mut clients = HashSet::new();
    let mut total = None;
    for entry in fs::read_dir("/proc/self/fdinfo").ok()?.flatten() {
        let Ok(info) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let field = |name| info.lines().find_map(|line| line.strip_prefix(name)).map(str::trim);
        let Some(id) = field("drm-client-id:") else {
            continue;
        };
        if !clients.insert((field("drm-pdev:").unwrap_or_default().to_owned(), id.to_owned())) {
            continue;
        }
        for line in info.lines().filter(|line| line.starts_with("drm-resident-")) {
            let mut fields = line.split_ascii_whitespace().skip(1);
            let value = fields.next()?.parse::<u64>().ok()?;
            if value == 0 {
                total.get_or_insert(0);
                continue;
            }
            let unit = match fields.next()? {
                "KiB" => 1024,
                "MiB" => MIB,
                "B" => 1,
                "GiB" => 1024 * MIB,
                _ => return None,
            };
            *total.get_or_insert(0) += value * unit;
        }
    }
    total
}

fn record(rx: mpsc::Receiver<Sample>, mut output: fs::File) -> io::Result<()> {
    let start = Instant::now();
    let mut last = start;
    let mut latest = None;
    loop {
        let checkpoint = match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(sample) => {
                last = Instant::now();
                latest = Some(sample);
                true
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => false,
        };
        if last.elapsed() > Duration::from_secs(60) {
            return Err(io::Error::other("一分钟没有收到界面进度"));
        }
        let Some(sample) = &latest else { continue };
        let status = fs::read_to_string("/proc/self/status")?;
        let field = |name| -> io::Result<u64> {
            status
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .and_then(|value| value.split_whitespace().next()?.parse().ok())
                .ok_or_else(|| io::Error::other(format!("缺少 {name} 采样")))
        };
        let rss = field("VmRSS:")? * 1024;
        let player_threads = fs::read_dir("/proc/self/task")?
            .flatten()
            .filter_map(|entry| fs::read_to_string(entry.path().join("comm")).ok())
            .filter(|name| name.trim() == "giligili-player")
            .count();
        let mut row = json!({
            "ms": start.elapsed().as_millis(), "phase": sample.phase, "completed": sample.completed,
            "checkpoint": checkpoint, "rss": rss, "peak_rss": field("VmHWM:")? * 1024,
            "anonymous": field("RssAnon:")? * 1024, "swap": field("VmSwap:")? * 1024, "drm_resident": drm_bytes(),
            "threads": field("Threads:")?, "player_threads": player_threads, "suspended": sample.suspended,
            "decoded": sample.decoded_bytes, "cache": sample.cache_bytes,
            "snapshots": sample.snapshots, "snapshot_bytes": sample.snapshot_bytes,
            "alive_views": sample.alive_views, "subscription_groups": sample.subscription_groups,
        });
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            let heap = unsafe { libc::mallinfo2() };
            row["heap_used"] = json!(heap.uordblks + heap.hblkhd);
            row["heap_free"] = json!(heap.fordblks);
        }
        writeln!(output, "{row}")?;
        if checkpoint && (sample.phase == "covers" || sample.completed.is_multiple_of(10)) {
            println!(
                "{} {}   RSS {:.1} MiB   视图 {}   播放线程 {player_threads}",
                sample.phase,
                sample.completed,
                rss as f64 / MIB as f64,
                sample.alive_views
            );
        }
    }
}

fn check(file: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let rows = fs::read_to_string(file)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let mut passed = true;
    let mib = |value: u64| value as f64 / MIB as f64;
    let private = |row: &Value| Some(row["anonymous"].as_u64()? + row["swap"].as_u64()?);
    let released = |row: &Value| {
        row["alive_views"] == 0
            && row["subscription_groups"] == 0
            && row["suspended"] == false
            && row["player_threads"] == 0
    };
    let mut checkpoints = rows.iter().filter(|row| row["checkpoint"] == true);
    let initial = checkpoints
        .next()
        .filter(|s| s["phase"] == "home")
        .ok_or("缺少首页采样")?;
    for (phase, total) in [
        ("videos", soak::VIDEOS),
        ("after_videos", soak::RETURN_SECS),
        ("covers", soak::COVERS),
        ("pages", soak::PAGES),
        ("idle", soak::IDLE_SECS),
    ] {
        let samples: Vec<_> = checkpoints
            .clone()
            .filter(|row| row["phase"] == phase && row["completed"] != 0)
            .collect();
        if samples.last().is_none_or(|s| s["completed"] != total) || samples.len() < 10 {
            return Err(format!("{phase} 未完成").into());
        }
        if phase == "after_videos" || phase == "idle" {
            let last = samples.last().ok_or("缺少离页采样")?;
            if !released(last) {
                eprintln!("{phase} 离页后仍有视图、订阅或播放线程存活");
                passed = false;
            }
        }
        let len = samples.len();
        let width = len / 5;
        let median = |metric: fn(&Value) -> Option<u64>, start: usize| {
            let mut values = samples[start..start + width]
                .iter()
                .map(|s| metric(s))
                .collect::<Option<Vec<_>>>()?;
            values.sort_unstable();
            Some((values[(width - 1) / 2] + values[width / 2]) / 2)
        };
        for (name, metric) in [
            ("RSS", (|s: &Value| s["rss"].as_u64()) as fn(&Value) -> Option<u64>),
            ("匿名驻留与交换", private),
            ("DRM 驻留", |s| s["drm_resident"].as_u64()),
        ] {
            let (Some(middle), Some(end)) = (median(metric, len * 2 / 5), median(metric, len - width))
            else {
                if name == "DRM 驻留" {
                    println!("{phase} 无法读取完整 DRM 数据");
                    continue;
                }
                return Err(format!("{phase} 缺少 {name} 采样").into());
            };
            println!(
                "{phase} {name} 中段 {:.1} MiB，末段 {:.1} MiB，变化 {:+.1} MiB",
                mib(middle),
                mib(end),
                mib(end) - mib(middle)
            );
            passed &= end <= middle + MAX_GROWTH;
        }
    }
    let final_row = checkpoints.last().ok_or("缺少结束采样")?;
    let peak = rows
        .iter()
        .filter_map(|s| s["peak_rss"].as_u64())
        .max()
        .ok_or("缺少峰值")?;
    let start = initial["rss"].as_u64().ok_or("缺少初始 RSS")?;
    let end = final_row["rss"].as_u64().ok_or("缺少最终 RSS")?;
    println!(
        "首页 RSS 初始 {:.1} MiB，峰值 {:.1} MiB，最终 {:.1} MiB",
        mib(start),
        mib(peak),
        mib(end)
    );
    if !passed
        || end > start + MAX_RETAINED
        || private(final_row).ok_or("缺少最终匿名内存")?
            > private(initial).ok_or("缺少初始匿名内存")? + MAX_RETAINED
    {
        return Err("内存增长超出预算或离页资源未释放".into());
    }
    Ok(())
}
