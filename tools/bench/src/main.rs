mod adapters;
#[cfg(target_os = "macos")]
mod benchmark;
mod danmaku_mask;
mod fixtures;
mod local;
mod metrics;
mod online;
mod platform;
mod report;
mod scenarios;
mod viewport;

#[cfg(target_os = "macos")]
mod desktop;
mod install;
mod diagnostics;

#[cfg(target_os = "macos")]
use adapters::TargetName;
use anyhow::Result;
use clap::{Parser, Subcommand};
#[cfg(target_os = "macos")]
use clap::ValueEnum;
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "桌面客户端性能测试")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    #[cfg(target_os = "macos")]
    #[command(hide = true)]
    DisplayProbe,
    #[cfg(target_os = "macos")]
    #[command(hide = true)]
    WindowProbe { pid: i32, request: String },
    #[command(about = "安装包体积（MB）")]
    Install { package: PathBuf },
    #[cfg(target_os = "macos")]
    #[command(flatten)]
    Desktop(desktop::Scenario),
    #[cfg(target_os = "macos")]
    #[command(about = "本地发版体检与基线对比")]
    Perf(desktop::perf::Options),
    #[cfg(target_os = "macos")]
    #[command(about = "从四端测试 JSON 导出 Markdown 和 PNG")]
    Export {
        input: PathBuf,
        #[arg(long, default_value = "outputs/bench")]
        out: PathBuf,
    },
    #[command(about = "环境检查和历史报告")]
    Diagnostics(Box<diagnostics::Cli>),
}

#[cfg(target_os = "macos")]
fn path_override(value: &str) -> Result<(TargetName, PathBuf), String> {
    let (name, path) = value.split_once('=').ok_or("expected NAME=PATH")?;
    if path.trim().is_empty() {
        return Err("override path cannot be empty".into());
    }
    Ok((TargetName::from_str(name, false)?, PathBuf::from(path)))
}

fn main() -> Result<()> {
    match Cli::parse().command {
        #[cfg(target_os = "macos")]
        Commands::WindowProbe { pid, request } => platform::macos::capture::run(pid, &request),
        #[cfg(target_os = "macos")]
        Commands::DisplayProbe => platform::macos::native::displays::run(),
        Commands::Install { package } => install::run(&package),
        #[cfg(target_os = "macos")]
        Commands::Desktop(scenario) => desktop::run(scenario),
        #[cfg(target_os = "macos")]
        Commands::Perf(options) => desktop::perf::run(options),
        #[cfg(target_os = "macos")]
        Commands::Export { input, out } => benchmark::export(&input, &out),
        Commands::Diagnostics(cli) => diagnostics::execute(*cli),
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_only_exposes_environment_checks_and_saved_results() {
        use clap::CommandFactory;
        let command = Cli::command();
        let names: Vec<_> = command
            .find_subcommand("diagnostics")
            .into_iter()
            .flat_map(|diagnostics| diagnostics.get_subcommands())
            .map(|cmd| cmd.get_name())
            .collect();
        assert_eq!(names, ["doctor", "displays", "compare", "report"]);
    }

    #[test]
    fn scenarios_expose_only_their_own_controls() {
        for args in [
            vec!["run"],
            vec!["run", "--runs", "3", "--package", "giligili=GiliGili.dmg", "--guided"],
            vec!["export", "benchmark.json", "--out", "outputs/bench"],
            vec!["install", "release.dmg"],
            vec!["cold-start", "--targets", "giligili,chrome"],
            vec!["home", "--seconds", "30"],
            vec!["online-1080p", "--bvid", "BV1GJ411x7h7"],
            vec!["stress", "--bvid", "BV1GJ411x7h7", "--dense-danmaku"],
            vec!["diagnostics", "doctor"],
            vec!["diagnostics", "displays"],
            vec!["diagnostics", "report", "result.json"],
            vec!["diagnostics", "compare", "baseline.json", "current.json"],
        ] {
            assert!(
                Cli::try_parse_from(std::iter::once("bench").chain(args.iter().copied())).is_ok(),
                "{args:?}"
            );
        }
        for args in [
            vec!["run", "--runs", "0"],
            vec!["run", "--package", "unknown=a.dmg"],
            vec!["cold-start", "--warmup-runs", "1"],
            vec!["home", "--seconds", "0"],
            vec!["online-1080p"],
            vec!["online-1080p", "--bvid", "BV1GJ411x7h7", "--dense-danmaku"],
            vec!["stress", "--bvid", "BV1GJ411x7h7", "--xctrace", "metal"],
            vec!["recovery"],
        ] {
            assert!(
                Cli::try_parse_from(std::iter::once("bench").chain(args.iter().copied())).is_err(),
                "{args:?}"
            );
        }
    }
}
