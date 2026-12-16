mod danmaku;
pub mod perf;
mod suite;

use crate::{
    benchmark::{Usage, HOME_SETTLE_SECS, HOME_SAMPLE_SECS, PLAY_SETTLE_SECS, PLAY_SAMPLE_SECS},
    adapters::{TargetName, chrome, presets::resolve_targets},
    metrics::{self, Phase, ProcessIdentity},
    online::{
        self,
        playback::{Playback, Load},
    },
    path_override,
    platform::{
        AppController, ProcessTreeSampler, WindowObserver,
        macos::{
            self, Macos,
            native::host_clock_ns,
            observation::{check_interrupted, confirm, take_sample, wait_until},
        },
    },
};
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use std::{
    io::{self, IsTerminal},
    path::PathBuf,
    time::{Duration, Instant},
};

type Session = <Macos as AppController>::Session;
const POLL_MS: u64 = 10;
const TIMEOUT_SECS: u64 = 45;
const SAMPLE_MS: u64 = 200;

#[derive(Subcommand)]
pub enum Scenario {
    #[command(about = "默认只测 GiliGili，复用其余三端数据并导出四端报告与截图")]
    Run(suite::Options),
    #[command(about = "GiliGili 1080P 高密度弹幕开关对照测试")]
    Danmaku(danmaku::Options),
    #[command(about = "应用主窗口可见耗时。Chrome 分别测浏览器未启动和已启动时打开首页的耗时")]
    ColdStart(Targets),
    #[command(about = "首页静置或轻度浏览的稳态内存和 CPU")]
    Home(Observation),
    #[command(name = "online-1080p", about = "1080p 在线播放的稳态内存和 CPU")]
    Daily(VideoArgs),
    #[command(about = "4K 或密集弹幕下的稳态内存和 CPU")]
    Stress {
        #[command(flatten)]
        video: VideoArgs,
        #[arg(long, help = "改测密集弹幕片段，由操作者确认弹幕已开启且密集")]
        dense_danmaku: bool,
    },
}

#[derive(Args)]
pub struct Targets {
    #[arg(
        long,
        value_enum,
        value_delimiter = ',',
        default_value = "giligili",
        help = "Chrome 复用 outputs/bench/chrome-test-profile 的登录状态"
    )]
    targets: Vec<TargetName>,
    #[arg(long, value_name = "NAME=PATH", value_parser = path_override)]
    target_override: Vec<(TargetName, PathBuf)>,
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=1000))]
    runs: u32,
}

#[derive(Args)]
pub struct Observation {
    #[command(flatten)]
    apps: Targets,
    #[arg(long, default_value_t = HOME_SAMPLE_SECS, value_parser = clap::value_parser!(u64).range(1..=600), help = "稳态采样时长")]
    seconds: u64,
}

#[derive(Args)]
pub struct VideoArgs {
    #[command(flatten)]
    apps: Targets,
    #[arg(long, default_value_t = PLAY_SAMPLE_SECS, value_parser = clap::value_parser!(u64).range(1..=600), help = "播放采样时长")]
    seconds: u64,
    #[arg(long)]
    bvid: String,
    #[arg(long, help = "手动选择画质后确认播放")]
    guided: bool,
}

pub fn run(scenario: Scenario) -> Result<()> {
    macos::install_interrupt_handler()?;
    Macos.verify_window_session()?;
    match scenario {
        Scenario::Run(options) => suite::run(options),
        Scenario::Danmaku(options) => danmaku::run(options),
        Scenario::ColdStart(apps) => apps.run(None, |session| {
            let (cold, tab) = startup(session)?;
            Ok(match tab {
                Some(tab) => {
                    format!("浏览器未启动 · 首页 {cold:.3} s\n浏览器已启动 · 新标签页 {tab:.3} s")
                }
                None => format!("冷启动 {cold:.3} s"),
            })
        }),
        Scenario::Home(obs) => obs
            .apps
            .run(None, |session| Ok(format!("首页 {}", home(session, obs.seconds)?))),
        Scenario::Daily(video) => video.run(Load::Daily),
        Scenario::Stress { video, dense_danmaku } => {
            video.run(if dense_danmaku { Load::Dense } else { Load::FourK })
        }
    }
}

impl Targets {
    fn run(
        &self,
        playback: Option<&Playback>,
        mut measure: impl FnMut(&mut Session) -> Result<String>,
    ) -> Result<()> {
        let targets = resolve_targets(&Macos, &self.targets, &self.target_override)?;
        let chrome_profile =
            if let Some(target) = targets.iter().find(|target| target.name == TargetName::Chrome) {
                chrome::verify_login_browser(target)?;
                Some(chrome::Profile::benchmark_profile()?)
            } else {
                None
            };
        for round in 1..=self.runs {
            for target in &targets {
                check_interrupted()?;
                let mut session = Macos.session(
                    target,
                    chrome_profile
                        .as_ref()
                        .filter(|_| target.name == TargetName::Chrome)
                        .map(|profile| {
                            let url = playback
                                .map_or_else(|| chrome::HOME_PAGE.into(), |play| play.video.web_url());
                            chrome::Launch::new(profile, url)
                        }),
                );
                ensure!(session.observe()?.members.is_empty(), "请先退出正在运行的 {}", target.name);
                let result =
                    measure(&mut session).with_context(|| format!("{} 第 {round} 轮", target.name));
                if session.launcher.is_some() {
                    Macos.ensure_stopped(&mut session)?;
                }
                for line in result?.lines() {
                    println!("{} · {round}/{}    {line}", target.name, self.runs);
                }
            }
        }
        Ok(())
    }
}

impl VideoArgs {
    fn run(self, load: Load) -> Result<()> {
        let Self { apps, seconds, .. } = self;
        online::validate_options(&apps.targets)?;
        let guided = self.guided || load == Load::Dense;
        ensure!(!guided || io::stdin().is_terminal(), "手动播放测试需要交互式终端");
        let play = Playback {
            video: online::Video::from_bvid(&self.bvid)?,
            load,
            guided,
            require_avc: false,
        };

        apps.run(Some(&play), |session| {
            let stats = playback(session, &play, seconds)?;
            Ok(format!("{}    {stats}", load.label()))
        })
    }
}

fn startup(session: &mut Session) -> Result<(f64, Option<f64>)> {
    let started = Macos.launch(session)?;
    wait_for_window(session, started)?;
    if let Some(browser) = session.devtools.as_mut() {
        let (cold, tab) = browser.home_timings(started)?;
        Ok((cold, Some(tab)))
    } else {
        Ok((started.elapsed().as_secs_f64(), None))
    }
}

fn home(session: &mut Session, seconds: u64) -> Result<Usage> {
    let started = Macos.launch(session)?;
    let root = ready(session, started)?;
    settle(HOME_SETTLE_SECS, seconds)?;
    sample(session, root, seconds, |_| Ok(()))
}

fn playback(session: &mut Session, play: &Playback, seconds: u64) -> Result<Usage> {
    eprintln!("{} · {} · {}", session.target.name, play.video.bvid(), play.load.label());
    let started = match session.target.name {
        TargetName::Giligili => Macos.launch_giligili_link(session, &play.video.native_url())?,
        TargetName::Bilibili => Macos.launch_bilibili_player(session)?,
        _ => Macos.launch(session)?,
    };
    let root = ready(session, started)?;
    let player = play.prepare(session, root.pid)?;
    player.measure(session, |session| {
        settle(PLAY_SETTLE_SECS, seconds)?;
        let before = match player.progress(session) {
            Err(error) if play.require_avc && io::stdin().is_terminal() => {
                check_interrupted()?;
                eprintln!(
                    "{error:#}。请在 {} 选择 {} 和 H.264（AVC），播放后按回车重试本轮。",
                    session.target.name,
                    play.load.label()
                );
                confirm()?;
                settle(PLAY_SETTLE_SECS, seconds)?;
                player.progress(session)?
            }
            result => result?,
        };
        let stats = sample(session, root, seconds, |session| player.check(session))?;
        before.verify(player.progress(session)?)?;
        Ok(stats)
    })
}

fn ready(session: &mut Session, started: Instant) -> Result<ProcessIdentity> {
    let root = wait_for_window(session, started)?;
    if let Some((launch, browser)) = session.chrome_launch.as_ref().zip(session.devtools.as_mut()) {
        launch.verify_login(browser)?;
    }
    Ok(root)
}

fn wait_for_window(session: &mut Session, started: Instant) -> Result<ProcessIdentity> {
    wait_for_window_matching(session, started, |members| Macos.has_main_window(members))
}

fn wait_for_window_matching(
    session: &mut Session,
    started: Instant,
    matches: impl Fn(&[ProcessIdentity]) -> Result<bool>,
) -> Result<ProcessIdentity> {
    loop {
        check_interrupted()?;
        let tree = session.observe()?;
        if let Some(root) = tree.roots.first()
            && matches(&tree.members)?
        {
            return Ok(*root);
        }
        ensure!(started.elapsed() < Duration::from_secs(TIMEOUT_SECS), "等待主窗口超时");
        wait_until(Instant::now() + Duration::from_millis(POLL_MS))?;
    }
}

fn settle(warmup: u64, seconds: u64) -> Result<()> {
    eprintln!("等待 {warmup} 秒后采样 {seconds} 秒…");
    wait_until(Instant::now() + Duration::from_secs(warmup))
}

fn sample(
    session: &mut Session,
    root: ProcessIdentity,
    seconds: u64,
    check: impl FnMut(&mut Session) -> Result<()>,
) -> Result<Usage> {
    sample_raw(session, root, seconds, check).map(|(usage, _)| usage)
}

fn sample_raw(
    session: &mut Session,
    root: ProcessIdentity,
    seconds: u64,
    mut check: impl FnMut(&mut Session) -> Result<()>,
) -> Result<(Usage, Vec<metrics::Sample>)> {
    let mut next_check = Instant::now() + Duration::from_secs(1);
    let mut samples = Vec::new();
    let start = host_clock_ns();
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        let next = Instant::now() + Duration::from_millis(SAMPLE_MS);
        let tree = take_sample(session, &mut samples, start, Phase::Steady)?;
        ensure!(tree.roots.contains(&root), "采样进程已改变");
        if Instant::now() >= next_check {
            check(session)?;
            next_check += Duration::from_secs(1);
        }
        wait_until(next.min(end))?;
    }
    let memory = memory_mb(&samples).context("缺少完整的进程树内存样本")?;
    let cpu = metrics::median(samples.iter().filter_map(|sample| sample.cpu_percent))
        .context("缺少 CPU 样本")?;
    Ok((Usage { memory_mb: memory, cpu }, samples))
}

fn memory_mb(samples: &[metrics::Sample]) -> Option<f64> {
    metrics::median(
        samples
            .iter()
            .filter_map(|sample| sample.tree_footprint_bytes.map(metrics::megabytes)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_memory_uses_decimal_mb_and_excludes_missing_readings() {
        let sample = |bytes| {
            let mut sample = metrics::sample(Duration::ZERO, 0, Phase::Steady, Vec::new(), None);
            sample.tree_footprint_bytes = bytes;
            sample
        };
        let samples = [
            sample(Some(100_000_000)),
            sample(None),
            sample(Some(300_000_000)),
            sample(Some(110_000_000)),
        ];
        assert_eq!(memory_mb(&samples), Some(110.0));
        assert_eq!(memory_mb(&[sample(None)]), None);
    }
}
