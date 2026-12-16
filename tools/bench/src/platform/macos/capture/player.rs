use super::{
    ax::{App, Node, wait, point, sleep},
    vision::{self, Rows},
};
use anyhow::{Context, Result, ensure};
use objc2_core_foundation::{CFString, CGRect};
use regex::Regex;
use std::sync::LazyLock;

pub fn open(app: &App, bvid: &str, title: &str) -> Result<()> {
    app.focus();
    let field = wait(|| {
        let window = app.window()?;
        let bounds = window.bounds()?;
        let fields: Vec<_> = window
            .walk()
            .filter(|node| node.role("AXTextField") || node.role("AXComboBox"))
            .collect();
        fields
            .iter()
            .find(|node| {
                node.labels()
                    .any(|s| s.contains("搜索") || s.to_ascii_lowercase().contains("search"))
            })
            .or_else(|| {
                fields
                    .iter()
                    .find(|node| node.bounds().is_some_and(|r| r.origin.y < bounds.origin.y + 135.))
            })
            .cloned()
    })
    .context("Bilibili search field is not accessible")?;
    if let Some(rect) = field.bounds() {
        app.click_at(rect.mid())
    }
    sleep(200);
    field.enable("AXFocused");
    let editor = app.root.child("AXFocusedUIElement").unwrap_or_else(|| field.clone());
    editor.set("AXValue", &CFString::from_str(bvid));
    let accepted = || {
        let matches = |node: &Node| node.text("AXValue").as_deref() == Some(bvid);
        matches(&field)
            || matches(&editor)
            || app
                .window()
                .is_some_and(|w| w.walk().any(|n| n.role("AXTextField") && matches(&n)))
    };
    if !accepted() {
        app.replace_text(bvid)
    }
    wait(|| accepted().then_some(())).context("Bilibili search rejected BV")?;
    sleep(200);
    app.enter();
    let result = wait(|| {
        let mut by_title = None;
        for node in app.root.children("AXWindows").iter().flat_map(Node::walk) {
            if node.path().is_some_and(|s| s.split('/').any(|part| part == bvid))
                && node.bounds().is_some_and(|r| r.size.width > 0.)
            {
                return Some(node);
            }
            if by_title.is_none()
                && node.labels().any(|s| s == title)
                && node.bounds().is_some_and(|r| r.size.width > 0.)
            {
                by_title = Some(node)
            }
        }
        by_title
    })
    .context("Bilibili search did not expose the exact video result")?;
    ensure!(app.click(&result), "could not select video");
    Ok(())
}

pub fn seconds(text: &str) -> Option<f64> {
    let mut total = 0;
    let mut count = 0;
    for part in text.trim().split(':') {
        if count == 3 || !(1..=3).contains(&part.len()) || !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let n = part.parse::<u32>().ok()?;
        if count > 0 && (part.len() != 2 || n >= 60) {
            return None;
        }
        total = total * 60 + n;
        count += 1;
    }
    (count >= 2).then_some(total as f64)
}

fn clock(rows: Rows, visual: bool) -> Option<f64> {
    static PAIR: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?:^|[^0-9:])([0-9]{1,3}(?::[0-9]{2}){1,2})\s*/\s*([0-9]{1,3}(?::[0-9]{2}){1,2})(?:$|[^0-9:])").ok()
    });
    let mut single = Vec::new();
    for (rect, text) in rows {
        if !visual && text.chars().count() >= 28 {
            continue;
        }
        if !visual
            && let Some((left, right)) = text.split_once('/')
            && let (Some(now), Some(end)) = (seconds(left), seconds(right))
            && end > 0.
            && now <= end
        {
            return Some(now);
        }
        if visual
            && let Some(pair) = PAIR.as_ref()?.captures(&text)
            && let (Some(now), Some(end)) = (seconds(&pair[1]), seconds(&pair[2]))
            && end > 0.
            && now <= end
        {
            return Some(now);
        }
        if let Some(value) = seconds(&text) {
            single.push((rect, value))
        }
    }
    let (dy, left, right) = if visual {
        (0.008, -0.004, 0.035)
    } else {
        (6., -3., 40.)
    };
    single.iter().find_map(|(rect, now)| {
        if visual && rect.origin.x >= 0.45 {
            return None;
        }
        single
            .iter()
            .any(|(next, end)| {
                (rect.mid().y - next.mid().y).abs() <= dy
                    && (left..=right).contains(&(next.origin.x - rect.max().x))
                    && *end > 0.
                    && now <= end
            })
            .then_some(*now)
    })
}

pub fn visual_position(pid: i32, id: u32) -> Option<f64> {
    clock(vision::rows(pid, id, true), true)
}

pub fn rows(nodes: impl Iterator<Item = Node>, height: f64) -> Rows {
    let mut result = Vec::new();
    for node in nodes {
        if let Some(rect) = node.bounds().filter(|r| !r.is_empty() && r.size.height < height) {
            result.extend(node.labels().map(|s| (rect, s)));
        }
    }
    result
}

pub fn position(app: &App, duration: Option<f64>) -> Option<f64> {
    let window = app.window()?;
    let bounds = window.bounds()?;
    if let Some(duration) = duration {
        app.hover(point(bounds, 0.35, 0.42), false);
        sleep(220);
        if let Some(fraction) = window
            .walk()
            .find(|n| n.role("AXSlider") && n.named("播放进度"))
            .and_then(|n| n.fraction())
        {
            return Some(fraction * duration);
        }
    }
    app.hover(point(bounds, 0.32, 0.4), false);
    sleep(40);
    app.hover(point(bounds, 0.35, 0.42), false);
    sleep(200);
    clock(rows(window.walk(), f64::INFINITY), false)
}

pub fn danmaku(app: &App, enabled: Option<bool>) -> Result<bool> {
    if enabled.is_some() {
        app.focus();
    }
    let window = app.window().context("找不到 GiliGili 播放窗口")?;
    let bounds = window.bounds().context("无法定位 GiliGili 播放器")?;
    app.hover(point(bounds, 0.32, 0.40), false);
    sleep(50);
    app.hover(point(bounds, 0.35, 0.42), false);
    let button = || {
        window.walk().find_map(|node| {
            if node.named("关闭弹幕") {
                Some((node, true))
            } else if node.named("开启弹幕") {
                Some((node, false))
            } else {
                None
            }
        })
    };
    let (toggle, current) = wait(button).context("找不到 GiliGili 弹幕开关")?;
    if enabled.is_some_and(|wanted| wanted != current) {
        ensure!(app.click(&toggle), "无法切换 GiliGili 弹幕");
        return wait(|| button().map(|(_, state)| state).filter(|s| *s != current))
            .context("GiliGili 弹幕开关未响应");
    }
    Ok(current)
}

pub fn moving(app: &App, id: u32) -> bool {
    let Some(window) = app.window() else { return false };
    let Some(rect) = window.bounds() else { return false };
    app.hover(point(rect, 0.38, 0.4), false);
    sleep(240);
    let nodes: Vec<_> = window.walk().collect();
    ["暂停", "播放进度"]
        .iter()
        .all(|name| nodes.iter().any(|n| n.named(name)))
        && vision::moving(app.pid, id)
}

pub fn start(app: &App, giligili: bool) -> bool {
    app.focus();
    let Some(window) = app.window() else { return false };
    let mut blocked = false;
    for node in window.walk() {
        if node.role("AXButton")
            && node.labels().any(|s| {
                matches!(s.as_str(), "播放" | "播放视频" | "Play" | "Play video")
                    || s.starts_with("继续播放")
            })
        {
            return app.click(&node);
        }
        blocked |= node
            .labels()
            .any(|s| matches!(s.as_str(), "暂停" | "无法播放" | "需要登录" | "游客不可播放"));
    }
    if giligili
        && !blocked
        && let Some(rect) = window.bounds()
    {
        app.click_at(point(rect, 0.43, 0.43));
        return true;
    }
    false
}

pub fn size(text: &str) -> Option<(u32, u32)> {
    static SIZE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?:^|[^0-9])([0-9]{3,4})\s*[×xX]\s*([0-9]{3,4})(?:$|[^0-9])").ok()
    });
    let matched = SIZE.as_ref()?.captures(text)?;
    let w = matched[1].parse().ok()?;
    let h = matched[2].parse().ok()?;
    ((256..=8192).contains(&w) && (144..=8192).contains(&h)).then_some((w, h))
}

pub fn labeled_size(rows: &[(CGRect, String)], label: &str) -> Option<(u32, u32)> {
    for (rect, text) in rows.iter().filter(|(_, text)| text.contains(label)) {
        if let Some(dim) = size(text) {
            return Some(dim);
        }
        for (next, value) in rows {
            let dx = next.origin.x - rect.max().x;
            if (next.mid().y - rect.mid().y).abs() <= next.size.height.max(rect.size.height) * 0.55
                && dx >= -rect.size.height * 0.3
                && dx < rect.size.height * 12.
                && let Some(dim) = size(value)
            {
                return Some(dim);
            }
        }
    }
    None
}

fn video_stream(rows: &Rows, require_avc: bool) -> Option<(u32, u32)> {
    let dimensions = labeled_size(rows, "视频流")?;
    if !require_avc {
        return Some(dimensions);
    }
    let avc = rows.iter().any(|(rect, text)| {
        let text = text.to_ascii_uppercase();
        (text.contains("H.264") || text.contains("H264") || text.contains("AVC"))
            && rows.iter().any(|(label, key)| {
                key.contains("视频流")
                    && (label.mid().y - rect.mid().y).abs()
                        <= label.size.height.max(rect.size.height) * 0.55
            })
    });
    avc.then_some(dimensions)
}

pub fn dimensions(app: &App, id: u32, require_avc: bool) -> Result<(u32, u32)> {
    app.focus();
    let rect = app.window().and_then(|w| w.bounds()).context("player window missing")?;
    app.hover(point(rect, 0.36, 0.39), false);
    sleep(180);
    app.toggle_info();
    let mut result = None;
    let start = std::time::Instant::now();
    for attempt in 0..6 {
        sleep(150);
        if let Some(w) = app.window() {
            result = video_stream(&rows(w.walk(), 60.), require_avc)
        }
        if result.is_none() && attempt >= 2 {
            result = video_stream(&vision::rows(app.pid, id, false), require_avc)
        }
        if result.is_some() || start.elapsed().as_secs() >= 4 {
            break;
        }
    }
    app.toggle_info();
    if require_avc {
        ensure!(
            result.is_some(),
            "请确认 GiliGili 视频流为 H.264（AVC），并启用播放统计读取权限"
        );
    }
    result.ok_or_else(vision::missing_dimensions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::{CGPoint, CGSize};

    fn label(x: f64, y: f64, text: &str) -> (CGRect, String) {
        (CGRect::new(CGPoint::new(x, y), CGSize::new(40., 16.)), text.to_owned())
    }

    #[test]
    fn rejects_invalid_clocks_and_unrelated_text() {
        assert_eq!(seconds("1:02:03"), Some(3723.));
        for text in ["0:60", "1:2", "34", "00::00", "01:03:20:02"] {
            assert_eq!(seconds(text), None)
        }
        for text in ["99:00 / 00:03", "00:00 / 00:00", "11:22 / 123:456", "1234:11 / 04:44"] {
            assert_eq!(clock(vec![label(0., 0., text)], true), None);
        }
        assert_eq!(clock(vec![label(0., 0., "time 01:23 / 04:56")], true), Some(83.));
        assert_eq!(clock(vec![label(0., 0., "time 01:23 / 04:56")], false), None);
    }

    #[test]
    fn matches_time_and_duration_only_on_the_same_row() {
        let pair = |y| vec![label(0., 0., "0:15"), label(50., y, "1:30")];
        assert_eq!(clock(pair(1.), false), Some(15.));
        assert_eq!(clock(pair(32.), false), None);
    }

    #[test]
    fn avc_must_be_on_the_video_stream_row() {
        let mut rows = vec![
            label(0., 0., "视频流"),
            label(54., 0., "1920×1080 HEVC"),
            label(54., 25., "AVC"),
        ];
        assert_eq!(video_stream(&rows, true), None);
        assert_eq!(video_stream(&rows, false), Some((1920, 1080)));
        rows[1] = label(54., 0., "1920×1080 H.264 (AVC)");
        assert_eq!(video_stream(&rows, true), Some((1920, 1080)));
    }

    #[test]
    fn dimensions_require_a_stream_label_and_plausible_pixel_counts() {
        let rows = [
            label(0., 0., "视频流"),
            label(54., 24., "720x480"),
            label(54., 1., "3840 × 2160"),
        ];
        assert_eq!(labeled_size(&rows, "视频流"), Some((3840, 2160)));
        assert_eq!(labeled_size(&rows, "Resolution"), None);
        assert_eq!(size("Resolution 1080X1920"), Some((1080, 1920)));
        for text in ["01920x1080", "1920x10800", "8193x1080", "128x128", "1080p"] {
            assert_eq!(size(text), None);
        }
    }
}
