use super::{
    ax::{App, Node, point, sleep, wait},
    player::{labeled_size, rows, seconds, size},
    vision,
};
use anyhow::{Context, Result, bail, ensure};
use objc2_core_foundation::CGRect;

fn focus(app: &App) {
    app.focus();
    if !app.root.enabled("AXEnhancedUserInterface") {
        app.root.enable("AXEnhancedUserInterface");
    }
}

fn visible(app: &App) -> Vec<Node> {
    let Some(window) = app.window() else {
        return Vec::new();
    };
    let Some(bounds) = window.bounds() else {
        return Vec::new();
    };
    window
        .walk()
        .filter(|node| {
            node.bounds().is_some_and(|rect| {
                rect.size.width > 1.
                    && rect.size.height > 1.
                    && rect.origin.x < bounds.max().x
                    && bounds.origin.x < rect.max().x
                    && rect.origin.y < bounds.max().y
                    && bounds.origin.y < rect.max().y
            })
        })
        .collect()
}

pub fn open(app: &App, url: &str) -> Result<()> {
    focus(app);
    let editor = || visible(app).into_iter().find(|n| n.role("AXTextField"));
    if editor().is_none() {
        let search = wait(|| {
            visible(app)
                .into_iter()
                .filter(|n| n.named("搜索"))
                .max_by_key(|n| n.role("AXButton"))
        })
        .context("PiliPlus search control is not visible; use --guided")?;
        app.click(&search);
    }
    let field = wait(editor).context("PiliPlus search field did not open; use --guided")?;
    if !field.enabled("AXFocused") {
        app.click(&field);
        field.enable("AXFocused");
    }
    app.replace_text(url);
    wait(|| (editor()?.text("AXValue")? == url).then_some(()))
        .context("PiliPlus rejected the video URL; use --guided")?;
    app.enter();
    Ok(())
}

fn reveal(app: &App, warp: bool) -> Option<CGRect> {
    let rect = app.window()?.bounds()?;
    for (x, y) in [(0.31, 0.28), (0.36, 0.31)] {
        app.hover(point(rect, x, y), warp);
        sleep(50);
    }
    Some(rect)
}

pub fn start(app: &App) -> bool {
    focus(app);
    let Some(bounds) = app.window().and_then(|w| w.bounds()) else {
        return false;
    };
    let nodes = visible(app);
    if let Some(button) = nodes
        .iter()
        .find(|n| n.role("AXButton") && ["播放", "立即播放", "继续播放"].iter().any(|s| n.named(s)))
    {
        return app.click(button);
    }
    let Some(cover) = nodes.iter().find(|n| {
        n.role("AXImage")
            && n.named("播放")
            && n.bounds().is_some_and(|rect| {
                let corner = point(bounds, 0.2, 0.2);
                rect.origin.x < corner.x
                    && rect.origin.y < corner.y
                    && rect.size.width >= bounds.size.width * 0.5
                    && rect.size.height >= bounds.size.height * 0.3
            })
    }) else {
        return false;
    };
    if !cover.action("AXPress") {
        app.click_at(point(bounds, 0.33, 0.29))
    }
    true
}

fn clock(labels: impl Iterator<Item = String>) -> Option<f64> {
    let (mut now, mut end) = (None, None);
    for label in labels {
        for line in label.lines().map(str::trim) {
            if let Some(value) = line.strip_prefix("position:") {
                now = seconds(value)
            }
            if let Some(value) = line.strip_prefix("duration:") {
                end = seconds(value)
            }
        }
    }
    let end = end?;
    now.filter(|n| end > 0. && *n <= end)
}

pub fn position(app: &App) -> Option<f64> {
    focus(app);
    reveal(app, true)?;
    sleep(180);
    visible(app).iter().find_map(|node| clock(node.labels()))
}

#[derive(Clone, Copy)]
enum Control {
    Settings,
    Danmaku,
}

fn header_button(app: &App, bounds: CGRect, control: Control) -> Option<Node> {
    let nodes = visible(app);
    if let Some(node) = nodes.iter().find(|n| match control {
        Control::Settings => n.named("更多设置"),
        Control::Danmaku => n.named("开启弹幕") || n.named("关闭弹幕"),
    }) {
        return Some(node.clone());
    }
    let mut header: Vec<_> = nodes
        .into_iter()
        .filter(|n| n.role("AXButton"))
        .filter_map(|node| {
            let rect = node.bounds()?;
            ((39.0..=45.0).contains(&rect.size.width)
                && (31.0..=37.0).contains(&rect.size.height)
                && rect.mid().y < bounds.origin.y + 100.)
                .then_some((node, rect))
        })
        .collect();
    let leading = header
        .iter()
        .map(|(_, r)| *r)
        .min_by(|a, b| a.origin.x.total_cmp(&b.origin.x))?;
    if leading.origin.x >= bounds.origin.x + 60. {
        return None;
    }
    header.retain(|(_, r)| (r.mid().y - leading.mid().y).abs() <= 6.);
    if header.len() < 4 {
        return None;
    }
    header.sort_by(|a, b| b.1.origin.x.total_cmp(&a.1.origin.x));
    let offset = match control {
        Control::Settings => 0,
        Control::Danmaku => 3,
    };
    header.into_iter().nth(offset).map(|(node, _)| node)
}

fn reveal_button(app: &App, control: Control) -> Option<Node> {
    (0..4).find_map(|attempt| {
        let bounds = reveal(app, attempt > 0)?;
        sleep(350);
        header_button(app, bounds, control)
    })
}

fn danmaku_button(app: &App, id: u32) -> Result<(Node, bool)> {
    let button = reveal_button(app, Control::Danmaku).context("找不到 PiliPlus 弹幕开关")?;
    let bounds = app
        .window()
        .and_then(|w| w.bounds())
        .context("无法定位 PiliPlus 窗口")?;
    let center = button.bounds().context("无法定位 PiliPlus 弹幕开关")?.mid();
    app.hover(center, true);
    sleep(800);
    let state = vision::rows(app.pid, id, false).into_iter().find_map(|(rect, label)| {
        let x = bounds.origin.x + rect.mid().x * bounds.size.width;
        let y = bounds.origin.y + (1. - rect.mid().y) * bounds.size.height;
        if (x - center.x).abs() > 30. || !(0.0..80.).contains(&(y - center.y)) {
            return None;
        }
        match label.trim() {
            "开启弹幕" => Some(false),
            "关闭弹幕" => Some(true),
            _ => None,
        }
    });
    Ok((button, state.context("无法确认 PiliPlus 弹幕开关提示")?))
}

pub fn danmaku(app: &App, id: u32, enabled: Option<bool>) -> Result<bool> {
    focus(app);
    let (button, current) = danmaku_button(app, id)?;
    if enabled.is_some_and(|wanted| wanted != current) {
        ensure!(app.click(&button), "无法切换 PiliPlus 弹幕");
        sleep(300);
        return danmaku_button(app, id).map(|(_, state)| state);
    }
    Ok(current)
}

fn details(app: &App) -> Result<Vec<Node>> {
    for _ in 0..5 {
        let window = app.window().context("PiliPlus player missing")?;
        let bounds = window.bounds().context("PiliPlus window bounds missing")?;
        if let Some(info) = window.walk().find(|n| n.role("AXButton") && n.named("播放信息")) {
            if info.bounds().is_some_and(|r| r.size.height > 1.) {
                app.click(&info);
            } else {
                info.action("AXPress");
            }
            sleep(420);
            let nodes = visible(app);
            if nodes.iter().any(|n| n.named("Resolution") || n.named("确定")) {
                return Ok(nodes);
            }
        }
        let pane = visible(app).into_iter().find(|n| {
            n.bounds()
                .is_some_and(|r| r.origin.x >= bounds.mid().x && r.size.height > bounds.size.height / 2.)
                && (n.role("AXScrollArea") || n.role("AXList"))
        });
        if !pane.is_some_and(|n| n.action("AXScrollDownByPage")) {
            app.scroll(point(bounds, 0.81, 0.5))
        }
        sleep(240);
    }
    bail!("PiliPlus playback information is not accessible")
}

pub fn dimensions(app: &App, id: u32, require_avc: bool) -> Result<(u32, u32)> {
    focus(app);
    let button = reveal_button(app, Control::Settings)
        .context("PiliPlus player settings button is not visible")?;
    ensure!(app.click(&button), "cannot click PiliPlus settings");
    sleep(420);
    wait(|| {
        visible(app)
            .iter()
            .any(|n| {
                n.labels().any(|s| {
                    s.lines().any(|line| {
                        matches!(
                            line.trim(),
                            "选择画质" | "播放顺序" | "加载字幕" | "CDN 设置" | "播放信息"
                        )
                    })
                })
            })
            .then_some(())
    })
    .context("PiliPlus settings did not open")?;
    if require_avc && !visible(app).iter().any(|n| n.named("当前解码格式 AVC")) {
        app.escape();
        bail!("请在 PiliPlus 选择对应画质和 AVC 解码格式");
    }
    let nodes = details(app).inspect_err(|_| app.escape())?;
    let resolution = nodes
        .iter()
        .find(|n| n.named("Resolution"))
        .and_then(|n| n.labels().find_map(|s| size(&s)))
        .or_else(|| labeled_size(&rows(nodes.iter().cloned(), 100.), "Resolution"))
        .or_else(|| labeled_size(&vision::rows(app.pid, id, false), "Resolution"));
    if !nodes.iter().find(|n| n.named("确定")).is_some_and(|n| app.click(n)) {
        app.escape();
        bail!("PiliPlus playback information could not be dismissed")
    }
    sleep(420);
    if visible(app).iter().any(|n| n.named("播放信息") || n.named("播放顺序")) {
        app.escape();
        sleep(450);
    }
    resolution.ok_or_else(vision::missing_dimensions)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_matching_position_and_duration() {
        let read = |label: &str| clock(std::iter::once(label.to_owned()));
        assert_eq!(read("position: 1:01\nduration: 2:00"), Some(61.));
        assert_eq!(read("position: 1:01\nduration: 1:00"), None);
        assert_eq!(read("position: 1:01"), None);
    }
}
