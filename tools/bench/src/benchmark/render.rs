use super::{Benchmark, CLIENTS, Client, HOME_SETTLE_SECS, PlaybackTiming, Usage, median};
use crate::{
    adapters::{TargetName, presets::TargetAdapter},
    platform::macos::{
        Macos,
        commands::{bounded, status_detail},
    },
};
use anyhow::{Context, Result, ensure};
use std::{fmt::Write, fs, path::Path, process::Command, time::Duration};

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('|', "&#124;")
        .replace(['\n', '\r'], " ")
}

fn middle(values: &[f64]) -> Result<f64> {
    median(values.iter().copied()).context("缺少启动耗时")
}

fn usage(samples: &[Usage]) -> Result<Usage> {
    Ok(Usage {
        memory_mb: median(samples.iter().map(|s| s.memory_mb)).context("缺少内存采样")?,
        cpu: median(samples.iter().map(|s| s.cpu)).context("缺少 CPU 采样")?,
    })
}

struct Summary<'a> {
    client: &'a Client,
    name: &'static str,
    color: &'static str,
    home: Usage,
    daily: Usage,
    four_k: Usage,
    cold: f64,
    tab: Option<f64>,
}

pub(super) fn report(data: &Benchmark) -> Result<(String, String)> {
    let mut clients = Vec::new();
    for (name, label, color) in CLIENTS {
        let client = data.clients.iter().find(|c| c.name == name).context("缺少客户端数据")?;
        clients.push(Summary {
            client,
            name: label,
            color,
            home: usage(&client.home)?,
            daily: usage(&client.daily)?,
            four_k: usage(&client.four_k)?,
            cold: middle(&client.cold_s)?,
            tab: (!client.tab_s.is_empty()).then(|| middle(&client.tab_s)).transpose()?,
        });
    }
    let runs = clients[0].client.cold_s.len();
    let count = match runs {
        1 => "单轮实测".to_string(),
        3 => "各项取三轮中位数".to_string(),
        _ => format!("各项取 {runs} 轮中位数"),
    };
    let giligili = clients
        .iter()
        .find(|c| c.client.name == TargetName::Giligili)
        .context("缺少 GiliGili 数据")?;
    let version = format!(" · GiliGili {}", giligili.client.version);
    let environment = data.environment.strip_suffix(&version).unwrap_or(&data.environment);
    let env = format!("{}{} · {count}", escape(environment), escape(&version));
    let video = format!(
        "1080p 播放 {}，4K 播放 {}。四端统一使用 {}编码。",
        data.daily,
        data.four_k,
        escape(&data.codec)
    );
    let mut md = format!(
        "# Benchmark\n\n{} · {env}\n\n![Benchmark](screenshot/benchmark.png)\n\n## 测试结果\n\n| 指标 |",
        escape(&data.date)
    );
    for c in &clients {
        write!(md, " {} |", c.name)?;
    }
    md.push_str("\n|:--|--:|--:|--:|--:|\n| 版本 |");
    for c in &clients {
        write!(md, " {} |", escape(&c.client.version))?;
    }
    md.push('\n');
    let mut html = format!(
        "<!doctype html><meta charset=utf-8><style>{}</style><h1>Benchmark</h1><main>",
        include_str!("chart.css")
    );
    let mut panel =
        |title: &str, floor: f64, value: fn(&Summary) -> Option<f64>, startup: bool| -> Result<()> {
            let peak = clients
                .iter()
                .filter_map(value)
                .chain(clients.iter().filter_map(|c| c.tab.filter(|_| startup)))
                .fold(0., f64::max);
            let scale = peak.max(floor);
            let class = if startup { "startup" } else { "" };
            write!(md, "| {title} |")?;
            write!(html, "<section class='{class}'><h2>{title}</h2>")?;
            for c in &clients {
                let Some(v) = value(c) else {
                    md.push_str(" — |");
                    continue;
                };
                let tab = c.tab.filter(|_| startup);
                let label = match tab {
                    Some(t) => format!("{t:.3}/{v:.3}"),
                    None if startup => format!("{v:.3}"),
                    None => format!("{v:.2}"),
                };
                write!(md, " {label} |")?;
                let track = if tab.is_some() { "track paired" } else { "track" };
                write!(
                    html,
                    "<div class='row' style='--color:{}'><span>{}</span><div class='{track}'>",
                    c.color, c.name
                )?;
                for n in tab.into_iter().chain([v]) {
                    write!(html, "<i style='width:{:.4}%'></i>", n / scale * 100.)?;
                }
                write!(html, "</div><strong>{label}</strong></div>")?;
            }
            md.push('\n');
            html.push_str("</section>");
            Ok(())
        };
    let cpu = clients
        .iter()
        .flat_map(|c| [c.daily.cpu, c.four_k.cpu])
        .fold(90., f64::max);
    let mb = clients
        .iter()
        .flat_map(|c| [c.daily.memory_mb, c.four_k.memory_mb])
        .fold(1100., f64::max);
    panel("1080p 在线播放 · CPU（%）", cpu, |c| Some(c.daily.cpu), false)?;
    panel("1080p 在线播放 · 内存（MB）", mb, |c| Some(c.daily.memory_mb), false)?;
    panel("4K 在线播放 · CPU（%）", cpu, |c| Some(c.four_k.cpu), false)?;
    panel("4K 在线播放 · 内存（MB）", mb, |c| Some(c.four_k.memory_mb), false)?;
    panel("首页静置 · CPU（%）", 10., |c| Some(c.home.cpu), false)?;
    panel("首页静置 · 内存（MB）", 600., |c| Some(c.home.memory_mb), false)?;
    panel("启动耗时（s）", 1., |c| Some(c.cold), true)?;
    if clients.iter().any(|c| c.client.package_mb.is_some()) {
        panel("安装包（MB）", 200., |c| c.client.package_mb, false)?;
    }
    let verified = clients.iter().all(|c| c.client.danmaku_off_verified);
    if verified {
        html.push_str("<div class='playback-frame'><span>关闭弹幕</span></div>");
    }
    html.push_str("</main>");
    let mut dm_note = String::new();
    if let Some(dm) = &giligili.client.danmaku {
        let off = usage(&dm.off)?;
        let on = usage(&dm.on)?;
        let count = median(dm.counts.iter().map(|&n| n as f64)).context("缺少弹幕计数")?;
        html.push_str("<main class='danmaku'>");
        for (title, a, b, floor) in [
            ("CPU（%）", off.cpu, on.cpu, 60.),
            ("内存（MB）", off.memory_mb, on.memory_mb, 360.),
        ] {
            let scale = a.max(b).max(floor);
            write!(html, "<section><h2>{title}</h2>")?;
            for (label, color, value) in [("关闭弹幕", "#B3DEFF", a), ("开启弹幕", giligili.color, b)]
            {
                let width = value / scale * 100.;
                write!(
                    html,
                    "<div class='row' style='--color:{color}'><span>{label}</span><div class='track'><i style='width:{width:.4}%'></i></div><strong>{value:.2}</strong></div>"
                )?;
            }
            html.push_str("</section>");
        }
        write!(
            html,
            "<div class='playback-frame'><span>GiliGili · 1080p 高密度弹幕 · {} 秒 {count} 条</span></div></main>",
            dm.seconds
        )?;
        write!(
            dm_note,
            "<p><b>弹幕测试</b><span>{} · {}–{} 秒 · {}</span></p>",
            escape(&dm.video),
            dm.start_s,
            dm.start_s + dm.seconds,
            escape(&dm.conditions)
        )?;
    }
    let chrome = clients
        .iter()
        .find(|c| c.tab.is_some())
        .context("缺少 Chrome 启动耗时")?;
    let extensions = data
        .chrome_extensions
        .map_or_else(|| "扩展已禁用".into(), |n| format!("第三方扩展为 {n}"));
    let note = format!(
        "使用已登录的独立配置，{extensions}。新开标签页用时 {:.3} 秒，冷启动用时 {:.3} 秒。",
        chrome.tab.context("缺少新标签页耗时")?,
        chrome.cold
    );
    let home = PlaybackTiming { warmup: HOME_SETTLE_SECS, seconds: data.seconds };
    let timing = |c: &Client| c.playback_timing.unwrap_or(home);
    let first = timing(&data.clients[0]);
    let mixed = data.clients.iter().any(|c| timing(c) != first);
    let mut conditions = format!("首页每轮预热 {} 秒，采样 {} 秒。", home.warmup, home.seconds);
    let warning = if mixed {
        "各端播放计时不同，结果仅供参考。"
    } else {
        ""
    };
    if mixed {
        for c in &data.clients {
            let t = timing(c);
            write!(conditions, "{} 播放预热 {} 秒，采样 {} 秒。", c.name, t.warmup, t.seconds)?;
        }
    } else if first == home {
        conditions = format!("首页与播放场景每轮预热 {} 秒，采样 {} 秒。", home.warmup, home.seconds);
    } else {
        write!(conditions, "播放每轮预热 {} 秒，采样 {} 秒。", first.warmup, first.seconds)?;
    }
    write!(
        html,
        "<aside><p><b>测试环境</b><span>{env}</span></p><p><b>在线播放</b><span>{video}{warning}</span></p>{dm_note}<p><b>Chrome</b><span>{note}</span></p></aside>"
    )?;
    let danmaku = if verified { "四端均关闭弹幕。" } else { "" };
    writeln!(
        md,
        "\n## 测试条件\n\n- {video}{danmaku}\n- {conditions}{warning}CPU 以单核满载为 100%，内存统计进程树的物理占用。\n- Chrome {note}"
    )?;
    Ok((md, html))
}

pub(super) fn screenshot(dir: &Path, html: &str) -> Result<()> {
    let chrome = TargetName::Chrome.resolve(&Macos, None)?;
    let dir = dir.canonicalize()?;
    let page = dir.join("chart.html");
    let png = dir.join("benchmark.png");
    fs::write(&page, html)?;
    let url = url::Url::from_file_path(page).map_err(|_| anyhow::anyhow!("无效的图表路径"))?;
    let output = bounded(
        Command::new(chrome.executable)
            .args([
                "--headless",
                "--no-first-run",
                "--disable-background-networking",
                "--disable-extensions",
                "--disable-sync",
                "--force-device-scale-factor=2",
                if html.contains("<main class='danmaku'>") {
                    "--window-size=1160,1138"
                } else {
                    "--window-size=1160,970"
                },
            ])
            .arg(format!("--user-data-dir={}", dir.join("profile").display()))
            .arg(format!("--screenshot={}", png.display()))
            .arg(url.as_str()),
        Duration::from_secs(30),
    )?;
    ensure!(
        output.status.success() && png.is_file(),
        "导出 PNG 失败，{}",
        status_detail(&output)
    );
    Ok(())
}
