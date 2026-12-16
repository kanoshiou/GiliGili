mod render;

use crate::{adapters::TargetName, metrics::median, online::Video};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

pub const CLIENTS: [(TargetName, &str, &str); 4] = [
    (TargetName::Giligili, "GiliGili", "#5AB8FF"),
    (TargetName::Bilibili, "哔哩哔哩官方", "#FB5D8D"),
    (TargetName::Piliplus, "PiliPlus", "#5AB77E"),
    (TargetName::Chrome, "Chrome 网页端", "#EA4335"),
];

pub const HOME_SETTLE_SECS: u64 = 15;
pub const HOME_SAMPLE_SECS: u64 = 30;
pub const PLAY_SETTLE_SECS: u64 = 5;
pub const PLAY_SAMPLE_SECS: u64 = 15;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlaybackTiming {
    pub warmup: u64,
    pub seconds: u64,
}

#[derive(Serialize, Deserialize)]
pub struct Benchmark {
    pub environment: String,
    pub date: String,
    pub daily: String,
    pub four_k: String,
    pub codec: String,
    pub chrome_extensions: Option<u32>,
    pub seconds: u64,
    pub clients: Vec<Client>,
}

#[derive(Serialize, Deserialize)]
pub struct Client {
    pub name: TargetName,
    pub version: String,
    pub package_mb: Option<f64>,
    pub cold_s: Vec<f64>,
    #[serde(default)]
    pub tab_s: Vec<f64>,
    pub home: Vec<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback_timing: Option<PlaybackTiming>,
    #[serde(default)]
    pub danmaku_off_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub danmaku: Option<DanmakuComparison>,
    pub daily: Vec<Usage>,
    pub four_k: Vec<Usage>,
}

#[derive(Serialize, Deserialize)]
pub struct DanmakuComparison {
    video: String,
    start_s: u64,
    seconds: u64,
    conditions: String,
    counts: Vec<usize>,
    off: Vec<Usage>,
    on: Vec<Usage>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Usage {
    pub cpu: f64,
    pub memory_mb: f64,
}

impl std::fmt::Display for Usage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.2} MB    CPU {:.2}%", self.memory_mb, self.cpu)
    }
}

impl Client {
    fn validate(&self, rounds: usize) -> Result<()> {
        if let Some(timing) = self.playback_timing {
            ensure!(timing.seconds > 0, "播放采样时长应大于零");
        }
        let web = self.name == TargetName::Chrome;
        ensure!(!web || self.package_mb.is_none(), "网页端不应包含安装包体积");
        ensure!(self.tab_s.len() == if web { rounds } else { 0 }, "新标签页轮数有误");
        ensure!(self.cold_s.len() == rounds, "冷启动轮数有误");
        let mut groups = vec![&self.home, &self.daily, &self.four_k];
        if let Some(dm) = &self.danmaku {
            Video::from_bvid(&dm.video)?;
            ensure!(
                self.name == TargetName::Giligili
                    && dm.seconds > 0
                    && dm.start_s.checked_add(dm.seconds).is_some()
                    && dm.counts.len() == rounds
                    && !dm.counts.contains(&0),
                "弹幕对照数据有误"
            );
            groups.extend([&dm.off, &dm.on]);
        }
        for samples in groups {
            ensure!(samples.len() == rounds, "资源采样轮数有误");
            ensure!(
                samples.iter().all(|s| s.cpu.is_finite()
                    && s.cpu >= 0.
                    && s.memory_mb.is_finite()
                    && s.memory_mb > 0.),
                "资源采样值有误"
            );
        }
        ensure!(
            self.cold_s
                .iter()
                .chain(&self.tab_s)
                .chain(&self.package_mb)
                .all(|n| n.is_finite() && *n > 0.),
            "启动时间或安装包体积有误"
        );
        Ok(())
    }
}

impl Benchmark {
    pub fn published() -> Result<Self> {
        Ok(serde_json::from_str(include_str!("../../benchmark.json"))?)
    }

    pub fn read(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).with_context(|| format!("读取 {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("解析 {}", path.display()))
    }

    pub fn reuse_comparisons(&mut self, baseline: Self, runs: usize) -> Result<()> {
        baseline.validate().context("基准数据不完整")?;
        ensure!(
            self.daily == baseline.daily
                && self.four_k == baseline.four_k
                && self.codec == baseline.codec
                && self.seconds == baseline.seconds
                && runs == baseline.clients[0].cold_s.len(),
            "片源、编码、采样时长或轮数与基准不一致，请指定匹配的 --baseline 或使用 --all"
        );
        ensure!(
            baseline.environment == self.environment
                || baseline.environment.starts_with(&format!("{} · ", self.environment)),
            "测试环境与基准不一致，请指定匹配的 --baseline 或使用 --all"
        );
        let start = baseline.date.split(" 至 ").next().unwrap_or_default();
        if start != self.date {
            self.date = format!("{start} 至 {}", self.date);
        }
        self.chrome_extensions = baseline.chrome_extensions;
        self.clients
            .extend(baseline.clients.into_iter().filter(|c| c.name != TargetName::Giligili));
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        Video::from_bvid(&self.daily)?;
        Video::from_bvid(&self.four_k)?;
        ensure!(
            !self.codec.trim().is_empty() && !self.environment.trim().is_empty(),
            "缺少编码或环境信息"
        );
        ensure!(self.seconds > 0, "采样时长应大于零");
        let runs = self.clients.first().context("缺少测试数据")?.cold_s.len();
        ensure!(runs > 0 && self.clients.len() == CLIENTS.len(), "需要四端的完整测试数据");
        for (target, _, _) in CLIENTS {
            let client = self
                .clients
                .iter()
                .find(|c| c.name == target)
                .with_context(|| format!("缺少 {target}"))?;
            client.validate(runs).with_context(|| format!("{target} 数据无效"))?;
        }
        Ok(())
    }

    pub fn write(&self, out: &Path) -> Result<()> {
        self.validate()?;
        fs::create_dir_all(out)?;
        let temp = tempfile::tempdir_in(out)?;
        let (markdown, html) = render::report(self)?;
        let png = Path::new("screenshot/benchmark.png");
        fs::create_dir_all(out.join("screenshot"))?;
        render::screenshot(temp.path(), &html)?;
        fs::write(temp.path().join("BENCHMARK.md"), markdown)?;
        fs::rename(temp.path().join("benchmark.png"), out.join(png))?;
        fs::rename(temp.path().join("BENCHMARK.md"), out.join("BENCHMARK.md"))?;
        println!("{}\n{}", out.join("BENCHMARK.md").display(), out.join(png).display());
        Ok(())
    }
}

pub fn export(input: &Path, out: &Path) -> Result<()> {
    Benchmark::read(input)?.write(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_keeps_only_the_other_three_clients_and_their_browser_metadata() -> Result<()> {
        let mut baseline = Benchmark::published()?;
        baseline.date = "2026-12-12 至 2026-12-13".into();
        let mut current = Benchmark::published()?;
        current.date = "2026-12-14".into();
        current.chrome_extensions = None;
        current.clients.retain(|c| c.name == TargetName::Giligili);
        current.clients[0].version = "new".into();
        current.clients[0].package_mb = None;
        let rounds = current.clients[0].cold_s.len();
        let extensions = baseline.chrome_extensions;
        let expected = serde_json::to_value(&baseline.clients[1..])?;
        baseline.clients.reverse();
        current.reuse_comparisons(baseline, rounds)?;
        current.validate()?;
        assert_eq!(current.date, "2026-12-12 至 2026-12-14");
        assert_eq!(current.chrome_extensions, extensions);
        assert_eq!(current.clients[0].version, "new");
        assert!(current.clients[0].package_mb.is_none());
        current.clients[1..].reverse();
        assert_eq!(serde_json::to_value(&current.clients[1..])?, expected);
        Ok(())
    }

    #[test]
    fn incompatible_comparisons_are_rejected_before_sampling() -> Result<()> {
        let mut current = Benchmark::published()?;
        let runs = current.clients[0].cold_s.len();
        current.clients.retain(|c| c.name == TargetName::Giligili);
        assert!(current.reuse_comparisons(Benchmark::published()?, runs + 1).is_err());
        let mut baseline = Benchmark::published()?;
        baseline.seconds += 1;
        assert!(current.reuse_comparisons(baseline, runs).is_err());
        let mut baseline = Benchmark::published()?;
        baseline.environment = "other".into();
        assert!(current.reuse_comparisons(baseline, runs).is_err());
        assert_eq!(current.clients.len(), 1);
        Ok(())
    }

    #[test]
    fn playback_timing_preserves_historical_samples() -> Result<()> {
        let mut data = Benchmark::published()?;
        let timing = PlaybackTiming {
            warmup: PLAY_SETTLE_SECS,
            seconds: PLAY_SAMPLE_SECS,
        };
        for c in &mut data.clients {
            c.playback_timing = None;
        }
        data.clients[0].playback_timing = Some(timing);
        let (md, html) = render::report(&data)?;
        assert!(md.contains("首页每轮预热 15 秒，采样 30 秒"));
        assert_eq!(md.matches("播放预热 5 秒，采样 15 秒").count(), 1);
        assert_eq!(md.matches("播放预热 15 秒，采样 30 秒").count(), 3);
        assert!(html.contains("各端播放计时不同"));
        for client in &mut data.clients {
            client.playback_timing = Some(timing);
        }
        let (md, html) = render::report(&data)?;
        assert!(md.contains("播放每轮预热 5 秒，采样 15 秒"));
        assert!(!html.contains("各端播放计时不同"));
        Ok(())
    }

    #[test]
    fn summary_uses_measured_medians_and_matches_the_published_report() -> Result<()> {
        let mut data = Benchmark::published()?;
        data.clients.reverse();
        data.validate()?;
        let (md, html) = render::report(&data)?;
        assert_eq!(md, include_str!("../../../../docs/BENCHMARK.md"));
        assert_eq!(html.matches("<section").count(), 10);
        assert!(html.contains("780 条") && html.contains("<strong>48.89</strong>"));
        assert!(!html.contains("<table"));
        assert!(html.contains("安装包（MB）"));
        for value in [&data.codec, &data.daily, &data.four_k] {
            assert!(html.contains(value) && md.contains(value));
        }
        Ok(())
    }

    #[test]
    fn only_verified_comparisons_label_playback_as_danmaku_off() -> Result<()> {
        let mut data = Benchmark::published()?;
        for client in &mut data.clients {
            client.danmaku_off_verified = true;
        }
        let (md, html) = render::report(&data)?;
        assert!(md.contains("关闭弹幕") && html.contains(">关闭弹幕<"));
        let mut legacy = serde_json::to_value(data)?;
        legacy["clients"][1]
            .as_object_mut()
            .context("缺少客户端")?
            .remove("danmaku_off_verified");
        let (md, html) = render::report(&serde_json::from_value(legacy)?)?;
        assert!(!md.contains("关闭弹幕") && !html.contains("<span>关闭弹幕</span></div>"));
        Ok(())
    }

    #[test]
    fn old_reports_omit_the_danmaku_comparison() -> Result<()> {
        let mut data = Benchmark::published()?;
        data.clients[0].danmaku = None;
        let (_, html) = render::report(&data)?;
        assert_eq!(html.matches("<section").count(), 8);
        assert!(!html.contains("弹幕测试"));
        Ok(())
    }

    #[test]
    fn changing_samples_updates_both_formats() -> Result<()> {
        let mut data = Benchmark::published()?;
        for (sample, value) in data.clients[0].daily.iter_mut().zip([191., 150., 1.]) {
            sample.cpu = value;
        }
        data.clients[0].package_mb = Some(123.45);
        let (md, html) = render::report(&data)?;
        assert!(md.contains("| 安装包（MB） | 123.45 |") && html.contains("<strong>123.45</strong>"));
        for c in &mut data.clients {
            c.package_mb = None;
        }
        data.environment = "<script>alert(42)</script>".into();
        let (md, html) = render::report(&data)?;
        assert!(md.contains("| 150.00 |") && html.contains("<strong>150.00</strong>"));
        assert!(!html.contains("安装包"));
        assert!(!html.contains("<script>") && !md.contains("安装包"));
        Ok(())
    }

    #[test]
    fn incomplete_or_invalid_samples_are_rejected() -> Result<()> {
        let mut missing = Benchmark::published()?;
        missing.clients[0].home.pop();
        assert!(missing.validate().is_err());
        let mut duplicate = Benchmark::published()?;
        duplicate.clients[0].name = TargetName::Chrome;
        assert!(duplicate.validate().is_err());
        let mut package = Benchmark::published()?;
        package.clients[0].package_mb = Some(0.);
        assert!(package.validate().is_err());
        let mut invalid = Benchmark::published()?;
        invalid.clients[0].daily[0].cpu = -1.;
        assert!(invalid.validate().is_err());
        Ok(())
    }
}
