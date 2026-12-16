use super::{home, playback, startup, Load, Macos, Playback, Targets};
use crate::{
    adapters::{TargetName, presets::resolve_targets},
    benchmark::{
        Benchmark, CLIENTS, Client, HOME_SAMPLE_SECS, PLAY_SAMPLE_SECS, PLAY_SETTLE_SECS, PlaybackTiming,
    },
    install,
    online::Video,
    path_override,
    platform::EnvironmentProbe,
};
use anyhow::{Context, Result, ensure};
use clap::Args;
use std::{
    fs,
    io::{self, IsTerminal},
    path::PathBuf,
    process::Command,
};

#[derive(Args)]
pub struct Options {
    #[arg(long, help = "重新测试全部四端，不复用已有数据")]
    all: bool,
    #[arg(
        long,
        conflicts_with = "all",
        help = "从指定的四端 JSON 复用其余三端，默认使用仓库基准数据"
    )]
    baseline: Option<PathBuf>,
    #[arg(long, value_name = "NAME=PATH", value_parser = path_override, help = "指定被测应用路径，例如 giligili=build/GiliGili.app")]
    target_override: Vec<(TargetName, PathBuf)>,
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..=1000))]
    runs: u32,
    #[arg(long, help = format!("覆盖首页和播放采样时长（默认首页 {HOME_SAMPLE_SECS} 秒，播放 {PLAY_SAMPLE_SECS} 秒）"), value_parser = clap::value_parser!(u64).range(1..=600))]
    seconds: Option<u64>,
    #[arg(long, default_value = "BV1GJ411x7h7", help = "1080p 片源 BV 号")]
    daily: String,
    #[arg(long, default_value = "BV1R1e4zKEh1", help = "4K 片源 BV 号")]
    four_k: String,
    #[arg(long, help = "手动选择画质和 H.264 编码后确认播放")]
    guided: bool,
    #[arg(long, value_name="NAME=PATH", value_parser=path_override, help="可重复指定各桌面端安装包")]
    package: Vec<(TargetName, PathBuf)>,
    #[arg(
        long,
        default_value = "outputs/bench",
        help = "保存逐轮数据、Markdown 报告和 PNG 截图"
    )]
    out: PathBuf,
}

impl Options {
    fn targets(&self) -> Vec<TargetName> {
        if self.all {
            CLIENTS.iter().map(|c| c.0).collect()
        } else {
            vec![TargetName::Giligili]
        }
    }
}

pub fn run(options: Options) -> Result<()> {
    ensure!(!options.guided || io::stdin().is_terminal(), "手动播放测试需要交互式终端");
    let daily = Video::from_bvid(&options.daily)?;
    let four_k = Video::from_bvid(&options.four_k)?;
    let apps = Targets {
        targets: options.targets(),
        target_override: options.target_override,
        runs: options.runs,
    };
    let home_seconds = options.seconds.unwrap_or(HOME_SAMPLE_SECS);
    let play_seconds = options.seconds.unwrap_or(PLAY_SAMPLE_SECS);
    let mut clients = Vec::new();
    for target in resolve_targets(&Macos, &apps.targets, &apps.target_override)? {
        clients.push(Client {
            name: target.name,
            version: target.version.unwrap_or_else(|| "—".into()),
            package_mb: None,
            cold_s: Vec::new(),
            tab_s: Vec::new(),
            home: Vec::new(),
            playback_timing: Some(PlaybackTiming { warmup: PLAY_SETTLE_SECS, seconds: play_seconds }),
            danmaku_off_verified: false,
            danmaku: None,
            daily: Vec::new(),
            four_k: Vec::new(),
        });
    }
    for (name, path) in options.package {
        let c = client(&mut clients, name)?;
        ensure!(
            name != TargetName::Chrome && c.package_mb.is_none(),
            "安装包参数有误或重复 {name}"
        );
        c.package_mb = Some(install::package_mb(&path)?);
    }
    let env = Macos.snapshot();
    let mut meta = Vec::new();
    if let Some(chip) = env.chip {
        meta.push(chip);
    }
    if let Some(bytes) = env.memory_bytes {
        meta.push(format!("{} GB", bytes >> 30));
    }
    meta.push(format!("macOS {}", env.os_version.unwrap_or_default()));
    let date = Command::new("/bin/date").arg("+%F").output()?;
    ensure!(date.status.success(), "读取测试日期失败");
    let mut result = Benchmark {
        environment: meta.join(" · "),
        date: String::from_utf8(date.stdout)?.trim().to_owned(),
        daily: options.daily,
        four_k: options.four_k,
        codec: "H.264（AVC）".into(),
        chrome_extensions: None,
        seconds: home_seconds,
        clients,
    };
    if !options.all {
        let baseline = match options.baseline {
            Some(path) => Benchmark::read(&path)?,
            None => Benchmark::published()?,
        };
        result.reuse_comparisons(baseline, options.runs as usize)?;
    }
    fs::create_dir_all(&options.out)?;
    apps.run(None, |session| {
        let c = client(&mut result.clients, session.target.name)?;
        let (cold, tab) = startup(session)?;
        c.cold_s.push(cold);
        c.tab_s.extend(tab);
        Ok(format!("冷启动 {cold:.3} s"))
    })?;
    apps.run(None, |session| {
        let stats = home(session, home_seconds)?;
        client(&mut result.clients, session.target.name)?.home.push(stats);
        Ok(format!("首页 {stats}"))
    })?;
    for (load, video) in [(Load::Daily, daily), (Load::FourK, four_k)] {
        let play = Playback {
            video,
            load,
            guided: options.guided,
            require_avc: true,
        };
        apps.run(Some(&play), |session| {
            let stats = playback(session, &play, play_seconds)?;
            let c = client(&mut result.clients, session.target.name)?;
            if load == Load::Daily {
                c.daily.push(stats)
            } else {
                c.four_k.push(stats)
            }
            Ok(format!("{} {stats}", load.label()))
        })?;
    }
    for name in apps.targets {
        client(&mut result.clients, name)?.danmaku_off_verified = true;
    }
    result.validate()?;
    let path = options.out.join("benchmark.json");
    fs::write(&path, serde_json::to_vec_pretty(&result)?)?;
    println!("{}", path.display());
    result.write(&options.out)
}

fn client(clients: &mut [Client], name: TargetName) -> Result<&mut Client> {
    clients.iter_mut().find(|c| c.name == name).context("未识别的测试对象")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Commands, desktop::Scenario};
    use clap::Parser;

    #[test]
    fn run_only_selects_other_clients_with_all() -> Result<()> {
        for (args, expected) in [
            (vec!["bench", "run"], vec![TargetName::Giligili]),
            (vec!["bench", "run", "--all"], CLIENTS.iter().map(|c| c.0).collect()),
        ] {
            let Commands::Desktop(Scenario::Run(options)) = Cli::try_parse_from(args)?.command else {
                anyhow::bail!("expected run");
            };
            assert_eq!(options.targets(), expected);
        }
        assert!(Cli::try_parse_from(["bench", "run", "--all", "--baseline", "data.json"]).is_err());
        Ok(())
    }
}
