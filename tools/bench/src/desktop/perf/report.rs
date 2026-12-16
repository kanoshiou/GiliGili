use super::{Record, Report};
use crate::metrics::median;
use anyhow::{Context, Result};
use std::{
    path::Path,
    io::{self, IsTerminal},
};

pub(super) fn save(path: &Path, report: &Report) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("缺少报告目录")?)?;
    serde_json::to_writer_pretty(&mut file, report)?;
    file.persist(path)?;
    Ok(())
}

pub(super) fn show(name: &str, record: &Record, prior: Option<&Record>) -> Result<()> {
    println!(
        "\n{name:<22} {:>12} {:>12} {:>12} {:>12}",
        "Baseline", "Current", "Worst", "Change"
    );
    let comparable = prior.filter(|old| old.conditions == record.conditions);
    if let Some(old) = comparable {
        println!("基线 v{} · {}", old.version, old.time);
    } else if prior.is_some() {
        println!("测试环境或采样条件不同，跳过对比");
    }
    for key in record.rounds.first().context("缺少采样")?.values.keys() {
        let values =
            |r: &Record| median(r.rounds.iter().filter_map(|round| round.values.get(key).copied()));
        let now = values(record).context("无有效结果")?;
        let worst = record.rounds.iter().map(|round| round.values[key]).fold(0., f64::max);
        let mut change = String::from("—");
        let mut base = String::from("—");
        if let Some(old) = comparable.and_then(values) {
            base = format!("{old:.2}");
            let delta = now - old;
            let pct = if old > 0. {
                delta / old * 100.
            } else {
                delta.signum() * 100.
            };
            change = if key == "CPU %" && old < 1. {
                format!("{:+.2} pp", if delta.abs() < 0.005 { 0. } else { delta })
            } else if old == 0. || key.starts_with("Delays") {
                format!("{delta:+.2}")
            } else {
                format!("{:+.1}%", if pct.abs() < 0.05 { 0. } else { pct })
            };
            let color = if delta.abs() < 0.1 || pct.abs() < 5. {
                0
            } else if delta < 0. {
                32
            } else if pct < 15. {
                33
            } else {
                31
            };
            if color != 0 && io::stdout().is_terminal() {
                change = format!("\x1b[{color}m{change:>12}\x1b[0m");
            }
        }
        println!("{key:<22} {base:>12} {now:>12.2} {worst:>12.2} {change:>12}");
    }
    Ok(())
}
