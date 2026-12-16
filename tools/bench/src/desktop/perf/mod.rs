mod media;
mod report;

use super::{
    Macos, Session, check_interrupted, sample_raw, wait_for_window_matching, wait_until,
    PLAY_SAMPLE_SECS, PLAY_SETTLE_SECS,
};
use crate::{
    adapters::TargetName,
    install, metrics,
    platform::{AppController, EnvironmentProbe, WindowObserver, macos},
};
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand, ValueEnum};
use serde::{Serialize, Deserialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Options {
    #[command(subcommand)]
    action: Option<Action>,
    #[arg(long, value_enum, help = "只运行一个场景，默认运行全部")]
    only: Option<Scene>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=100), help="覆盖每项测试轮数")]
    runs: Option<u32>,
}

#[derive(Subcommand)]
enum Action {
    #[command(about = "用最近一次成功采样更新对应项目的本地基线")]
    Baseline,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Scene {
    Package,
    Startup,
    Idle,
    #[value(name = "1080p")]
    Hd,
    #[value(name = "4k")]
    Uhd,
    Opening,
}

#[derive(Default, Serialize, Deserialize)]
struct Round {
    values: BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    samples: Vec<metrics::Sample>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    delays_us: Vec<u64>,
}

impl Round {
    fn add(&mut self, key: &str, value: f64) {
        self.values.insert(key.into(), value);
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    version: String,
    commit: String,
    time: String,
    conditions: Value,
    rounds: Vec<Round>,
}

type Report = BTreeMap<String, Record>;

fn read(cmd: &mut Command) -> Result<String> {
    let output = cmd.output()?;
    ensure!(
        output.status.success(),
        "{cmd:?} 执行失败，{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().into())
}

fn build(args: &[&str], name: &str) -> Result<(PathBuf, PathBuf)> {
    let mut cmd = Command::new(env!("CARGO"));
    cmd.args(["build", "-p", "giligili", "--message-format=json-render-diagnostics"])
        .args(args);
    let output = cmd.stderr(std::process::Stdio::inherit()).output()?;
    ensure!(output.status.success(), "构建 {name} 失败");
    let mut dirs = BTreeMap::new();
    for line in std::str::from_utf8(&output.stdout)?.lines() {
        let msg: Value = serde_json::from_str(line)?;
        if let Some(dir) = msg["out_dir"].as_str() {
            dirs.insert(msg["package_id"].to_string(), PathBuf::from(dir));
        }
        if msg["target"]["name"] == name
            && let Some(bin) = msg["executable"].as_str()
        {
            return Ok((
                bin.into(),
                dirs.remove(&msg["package_id"].to_string()).context("缺少构建资源")?,
            ));
        }
    }
    anyhow::bail!("未找到 {name}")
}

pub(super) fn build_worker() -> Result<(PathBuf, PathBuf)> {
    build(
        &["--release", "--features", "memory-soak", "--example", "perf-worker"],
        "perf-worker",
    )
}

fn package(bin: &Path, resources: &Path) -> Result<Round> {
    let temp = tempfile::tempdir()?;
    let dmg = temp.path().join("GiliGili.dmg");
    eprintln!("构建本地 DMG…");
    read(
        Command::new(env!("CARGO"))
            .args(["xtask", "bundle", "macos"])
            .arg(bin)
            .arg(&dmg)
            .arg(resources),
    )
    .context("DMG 打包失败")?;
    let mut round = Round::default();
    round.add("Installer MB", install::package_mb(&dmg)?);
    Ok(round)
}

pub(super) fn check_background(pid: i32) -> Result<()> {
    ensure!(
        !objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .is_some_and(|app| app.isActive()),
        "测试进程意外成为前台应用，已停止采样"
    );
    Ok(())
}

fn check_desktop() -> Result<()> {
    let session = read(Command::new("/usr/sbin/ioreg").args(["-n", "Root", "-d1"]))?;
    ensure!(
        !session.contains(r#""CGSSessionScreenIsLocked"=Yes"#),
        "屏幕已锁定，请在桌面可见时运行体检"
    );
    Ok(())
}

pub fn run(options: Options) -> Result<()> {
    let dir = Path::new("outputs/perf");
    let history = dir.join("history");
    fs::create_dir_all(&history)?;
    let latest = dir.join("latest.json");
    let baseline = dir.join("baseline.json");
    let mut prior: Report = if baseline.try_exists()? {
        serde_json::from_slice(&fs::read(&baseline)?)?
    } else {
        Report::new()
    };
    if options.action.is_some() {
        let current: Report =
            serde_json::from_slice(&fs::read(latest).context("请先运行 cargo xtask perf")?)?;
        let names = current.keys().cloned().collect::<Vec<_>>().join(", ");
        prior.extend(current);
        report::save(&baseline, &prior)?;
        println!("已更新 {} · {names}", baseline.display());
        return Ok(());
    }
    if options.only != Some(Scene::Package) {
        check_desktop()?;
        Macos.verify_window_session()?;
    }
    let mut commit = read(Command::new("git").args(["rev-parse", "HEAD"]))?;
    if !read(Command::new("git").args(["status", "--porcelain"]))?.is_empty() {
        commit.push_str("-dirty");
    }
    let time = read(Command::new("/bin/date").arg("+%Y-%m-%d-%H%M%S"))?;
    let env = Macos.snapshot();
    let mut current = Report::new();
    let dist = matches!(options.only, None | Some(Scene::Package | Scene::Startup))
        .then(|| build(&["--profile", "dist", "--bin", "giligili"], "giligili"))
        .transpose()?;
    let worker = (!matches!(options.only, Some(Scene::Package | Scene::Startup)))
        .then(build_worker)
        .transpose()?;
    let started = Instant::now();
    let mut sources = BTreeMap::new();
    macos::install_interrupt_handler()?;
    println!(
        "GiliGili {} · {} · {}",
        env!("CARGO_PKG_VERSION"),
        env.chip.as_deref().unwrap_or("macOS"),
        time
    );
    for &scene in Scene::value_variants() {
        if options.only.is_some_and(|only| only != scene) {
            continue;
        }
        let name = scene.to_possible_value().context("无效场景")?.get_name().to_owned();
        let mut record = Record {
            version: env!("CARGO_PKG_VERSION").into(),
            commit: commit.clone(),
            time: time.clone(),
            conditions: json!({"environment":env,"profile":"release","fixture":1}),
            rounds: Vec::new(),
        };
        if scene == Scene::Package {
            record.conditions = json!({"profile":"dist","arch":std::env::consts::ARCH});
            let (bin, resources) = dist.as_ref().context("缺少发版产物")?;
            record.rounds.push(package(bin, resources)?);
        } else {
            let (binary, _) = if scene == Scene::Startup {
                record.conditions = json!({"environment":env,"profile":"dist"});
                dist.as_ref()
            } else {
                worker.as_ref()
            }
            .context("缺少测试程序")?;
            record.conditions["window"] = json!("passive-floating");
            let target = Macos.inspect_target(TargetName::Giligili, binary, None)?;
            let size = match scene {
                Scene::Hd | Scene::Opening => Some("1920x1080"),
                Scene::Uhd => Some("3840x2160"),
                _ => None,
            };
            let mut url = None;
            if let Some(size) = size {
                if !sources.contains_key(size) {
                    sources.insert(size, media::serve(dir, size)?);
                }
                url = sources.get(size).map(String::as_str);
                let hash = read(
                    Command::new("/usr/bin/shasum")
                        .args(["-a", "256"])
                        .arg(dir.join(format!("{size}.mp4"))),
                )?;
                record.conditions["sha256"] = json!(hash.split_whitespace().next());
                record.conditions["video"] = json!(format!("{size} 30fps AVC"));
            }
            let count = options.runs.unwrap_or(match scene {
                Scene::Startup => 5,
                Scene::Opening => 10,
                _ => 3,
            });
            for n in 1..=count {
                check_interrupted()?;
                check_desktop()?;
                eprintln!("{name} · {n}/{count}");
                let mut session = Macos.session(&target, None);
                let home = tempfile::tempdir()?;
                let result =
                    measure(&mut session, home.path(), scene, url, size, &mut record.conditions);
                if let Some(mut child) = session.launcher.take() {
                    let _ = child.kill();
                    child.wait()?;
                }
                check_desktop()?;
                record.rounds.push(result.with_context(|| format!("{name} 第 {n} 轮"))?);
            }
        }
        report::show(&name, &record, prior.get(&name))?;
        current.insert(name, record);
    }
    let file = history.join(format!("{time}-{}.json", metrics::unix_micros() % 1_000_000));
    report::save(&file, &current)?;
    report::save(&latest, &current)?;
    println!("完成 · {:.1}s · {}", started.elapsed().as_secs_f64(), file.display());
    Ok(())
}

fn measure(
    session: &mut Session,
    home: &Path,
    scene: Scene,
    url: Option<&str>,
    size: Option<&str>,
    conditions: &mut Value,
) -> Result<Round> {
    let log = home.join("events");
    let trace = home.join("trace");
    use crate::platform::ProcessTreeSampler;
    ensure!(session.observe()?.members.is_empty(), "请先退出同一构建的运行实例");
    let mut cmd = Command::new(&session.target.executable);
    cmd.env("HOME", home)
        .env("GILIGILI_PERF_WORKER", "1")
        .env_remove("GILIGILI_PERF_VIDEO")
        .env("GILIGILI_TRACE_STARTUP", "1")
        .env("no_proxy", "127.0.0.1")
        .env("NO_PROXY", "127.0.0.1")
        .stdout(fs::File::create(&log)?)
        .stderr(fs::File::create(&trace)?);
    if let Some(url) = url {
        cmd.env("GILIGILI_PERF_VIDEO", url);
    }
    let start = Instant::now();
    session.launcher = Some(cmd.spawn()?);
    let root = wait_for_window_matching(session, start, |members| Macos.has_perf_window(members))?;
    let visible_ms = start.elapsed().as_secs_f64() * 1000.;
    let check_focus = || check_background(root.pid);
    check_focus()?;
    let mut round = Round::default();
    ensure!(
        Some(root.pid as u32) == session.launcher.as_ref().map(|child| child.id()),
        "另一个测试窗口正在运行"
    );
    if scene == Scene::Startup {
        round.add("Window ms", visible_ms);
        return Ok(round);
    }
    let events = loop {
        let events = fs::read_to_string(&log)?;
        if events.lines().any(|line| {
            if url.is_some() {
                line.starts_with("playing ")
            } else {
                line == "home"
            }
        }) {
            break events;
        }
        ensure!(
            session
                .launcher
                .as_mut()
                .context("测试进程未启动")?
                .try_wait()?
                .is_none(),
            "测试窗口提前退出"
        );
        if url.is_some()
            && fs::read_to_string(&trace)?.lines().any(|line| {
                line.starts_with("giligili.startup ") && line.contains(" stage=PlaybackFailed ")
            })
        {
            anyhow::bail!("本地视频起播失败");
        }
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "等待首页或播放超时，请确保后台测试窗口没有被完全遮挡"
        );
        wait_until(Instant::now() + Duration::from_millis(50))?;
    };
    check_focus()?;
    if let Some(size) = size {
        let (_, stream) = progress(&events)?;
        ensure!(
            stream.starts_with(&format!("{size} h264 ")),
            "播放分辨率或编码不匹配，{stream}"
        );
        ensure!(conditions.get("stream").is_none_or(|v| v == stream), "播放解码条件发生变化");
        conditions["stream"] = json!(stream);
    }
    if scene == Scene::Opening {
        return opening(&events, &fs::read_to_string(trace)?);
    }
    let (warmup, seconds) = if scene == Scene::Idle {
        (10, 20)
    } else {
        (PLAY_SETTLE_SECS, PLAY_SAMPLE_SECS)
    };
    conditions["warmup_s"] = json!(warmup);
    conditions["sample_s"] = json!(seconds);
    wait_until(Instant::now() + Duration::from_secs(warmup))?;
    let before = fs::read_to_string(&log)?;
    let (usage, samples) = sample_raw(session, root, seconds, |_| {
        ensure!(Macos.has_perf_window(&[root])?, "采样期间主窗口不可见");
        check_focus()
    })?;
    if url.is_some() {
        let (position, stream) = progress(&before)?;
        let after = fs::read_to_string(log)?;
        let (end, last) = progress(&after)?;
        ensure!(
            conditions["stream"] == stream
                && last == stream
                && (end - position - seconds as f64).abs() <= 1.0,
            "采样期间播放中断或解码条件改变"
        );
    }
    round.add("CPU %", usage.cpu);
    round.add("Memory MB", usage.memory_mb);
    round.samples = samples;
    Ok(round)
}

fn progress(events: &str) -> Result<(f64, &str)> {
    let (position, stream) = events
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("playing "))
        .and_then(|s| s.split_once(' '))
        .context("缺少播放进度")?;
    Ok((position.parse()?, stream))
}

fn opening(events: &str, trace: &str) -> Result<Round> {
    let (paint, delays) = events
        .lines()
        .find_map(|line| line.strip_prefix("opening "))
        .and_then(|s| s.split_once(' '))
        .context("缺少详情页绘制时间")?;
    let mut round = Round {
        delays_us: serde_json::from_str(delays)?,
        ..Default::default()
    };
    let mut received = None;
    let mut frame = None;
    for line in trace.lines() {
        let Some(line) = line.strip_prefix("giligili.startup attempt=") else {
            continue;
        };
        let Some((id, rest)) = line.split_once(" stage=") else {
            continue;
        };
        let Some((stage, us)) = rest.split_once(" elapsed_us=") else {
            continue;
        };
        match stage {
            "MediaReceived" => received = Some((id, us.parse::<u64>()?)),
            "FirstFramePaintPass" => {
                if let Some((attempt, begin)) = received
                    && attempt == id
                {
                    frame = us.parse::<u64>()?.checked_sub(begin);
                    break;
                }
            }
            _ => {}
        }
    }
    round.add("Detail paint ms", paint.parse::<u64>()? as f64 / 1000.);
    round.add(
        "Media to frame ms",
        frame.context("缺少同一次播放的首帧绘制记录")? as f64 / 1000.,
    );
    round.add(
        "Max UI delay ms",
        *round.delays_us.iter().max().context("缺少首秒采样")? as f64 / 1000.,
    );
    round.add(
        "Delays >50ms",
        round.delays_us.iter().filter(|&&us| us > 50_000).count() as f64,
    );
    Ok(round)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_matches_the_same_playback_attempt_and_counts_long_delays() -> Result<()> {
        let events = "home\nopening 18750 [1200,50000,51000]";
        let trace = "giligili.startup attempt=1 stage=MediaReceived elapsed_us=10000\n\
                     giligili.startup attempt=2 stage=FirstFramePaintPass elapsed_us=12000";
        assert!(opening(events, trace).is_err());
        let trace =
            format!("{trace}\ngiligili.startup attempt=1 stage=FirstFramePaintPass elapsed_us=75000");
        let round = opening(events, &trace)?;
        assert_eq!(round.values["Detail paint ms"], 18.75);
        assert_eq!(round.values["Media to frame ms"], 65.);
        assert_eq!(round.values["Max UI delay ms"], 51.);
        assert_eq!(round.values["Delays >50ms"], 1.);
        Ok(())
    }
}
