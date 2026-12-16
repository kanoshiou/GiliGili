mod ax;
mod player;
mod piliplus;
mod vision;

use super::{commands::bounded, windows::visible_windows};
use crate::{adapters::TargetName, local::WindowBounds};
use anyhow::{Context, Result, ensure};
use ax::{App, wait, sleep};
use objc2_core_foundation::{CGRect, CGPoint, CGSize};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{process::Command, time::Duration};

#[derive(Serialize, Deserialize)]
enum Request {
    Resize(WindowBounds),
    OpenBvid {
        bvid: String,
        title: String,
    },
    OpenPiliPlus(String),
    Position {
        window: u32,
        piliplus: bool,
        duration: Option<f64>,
    },
    Danmaku {
        window: u32,
        target: TargetName,
        enabled: Option<bool>,
    },
    Motion(u32),
    Play(TargetName),
    Dimensions {
        require_avc: bool,
        window: u32,
        piliplus: bool,
    },
}

impl Request {
    fn call<T: DeserializeOwned>(&self, pid: i32) -> Result<T> {
        let timeout = match self {
            Self::OpenBvid { .. } => 25,
            _ => 12,
        };
        let output = bounded(
            Command::new(std::env::current_exe()?)
                .arg("window-probe")
                .arg(pid.to_string())
                .arg(serde_json::to_string(self)?),
            Duration::from_secs(timeout),
        )?;
        ensure!(
            output.status.success(),
            "window probe: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        serde_json::from_slice(&output.stdout).context("invalid window probe response")
    }
}

pub fn run(pid: i32, request: &str) -> Result<()> {
    let operation = serde_json::from_str::<Request>(request)?;
    let mtm = objc2::MainThreadMarker::new().context("window probe requires main thread")?;
    let _app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    let app = App::new(pid)?;
    let response = match operation {
        Request::Resize(bounds) => serde_json::to_value(resize(&app, bounds)?)?,
        Request::OpenBvid { bvid, title } => {
            player::open(&app, &bvid, &title)?;
            serde_json::Value::Null
        }
        Request::OpenPiliPlus(url) => {
            piliplus::open(&app, &url)?;
            serde_json::Value::Null
        }
        Request::Position { window, piliplus, duration } => {
            let position = if piliplus {
                piliplus::position(&app)
            } else {
                player::position(&app, duration)
            };
            serde_json::to_value(position.or_else(|| player::visual_position(pid, window)))?
        }
        Request::Danmaku { window, target, enabled } => match target {
            TargetName::Piliplus => piliplus::danmaku(&app, window, enabled)?,
            TargetName::Giligili => player::danmaku(&app, enabled)?,
            _ => anyhow::bail!("不支持的弹幕控制目标 {target}"),
        }
        .into(),
        Request::Motion(window) => player::moving(&app, window).into(),
        Request::Play(target) => match target {
            TargetName::Piliplus => piliplus::start(&app),
            _ => player::start(&app, target == TargetName::Giligili),
        }
        .into(),
        Request::Dimensions { window, piliplus, require_avc } => {
            let size = if piliplus {
                piliplus::dimensions(&app, window, require_avc)?
            } else {
                player::dimensions(&app, window, require_avc)?
            };
            serde_json::to_value(size)?
        }
    };
    serde_json::to_writer(std::io::stdout(), &response)?;
    Ok(())
}

pub fn align(pid: i32, requested: WindowBounds) -> Result<u32> {
    for _ in 0..3 {
        let (window, actual): (u32, WindowBounds) = Request::Resize(requested).call(pid)?;
        if actual.width_pt == requested.width_pt && actual.height_pt == requested.height_pt {
            return Ok(window);
        }
        sleep(250)
    }
    anyhow::bail!("window did not match requested dimensions")
}

pub fn open_bvid(pid: i32, bvid: &str, title: &str) -> Result<()> {
    Request::OpenBvid { bvid: bvid.into(), title: title.into() }.call(pid)
}

pub fn open_piliplus(pid: i32, url: String) -> Result<()> {
    Request::OpenPiliPlus(url).call(pid)
}

pub fn position(
    pid: i32,
    window: u32,
    target: TargetName,
    duration: Option<f64>,
) -> Result<Option<f64>> {
    Request::Position {
        window,
        piliplus: target == TargetName::Piliplus,
        duration,
    }
    .call(pid)
}

pub fn danmaku(pid: i32, window: u32, target: TargetName, enabled: Option<bool>) -> Result<bool> {
    Request::Danmaku { window, target, enabled }.call(pid)
}

pub fn moving(pid: i32, window: u32) -> Result<bool> {
    Request::Motion(window).call(pid)
}

pub fn start_playback(pid: i32, target: TargetName) -> Result<bool> {
    Request::Play(target).call(pid)
}

pub fn dimensions(pid: i32, window: u32, target: TargetName, require_avc: bool) -> Result<(u32, u32)> {
    Request::Dimensions {
        window,
        require_avc,
        piliplus: target == TargetName::Piliplus,
    }
    .call(pid)
}

fn near(a: CGRect, b: CGRect) -> bool {
    [
        (a.origin.x, b.origin.x),
        (a.origin.y, b.origin.y),
        (a.size.width, b.size.width),
        (a.size.height, b.size.height),
    ]
    .into_iter()
    .all(|(x, y)| (x - y).abs() <= 1.)
}

fn resize(app: &App, bounds: WindowBounds) -> Result<(u32, WindowBounds)> {
    let window = wait(|| {
        app.root.child("AXMainWindow").or_else(|| {
            app.root
                .children("AXWindows")
                .into_iter()
                .find(|w| w.text("AXSubrole").as_deref() == Some("AXStandardWindow"))
        })
    })
    .context("no AX main window")?;
    let candidates = || visible_windows(|pid| pid == app.pid).ok();
    let id = wait(|| {
        let list = candidates()?;
        if let [(_, id, _)] = list.as_slice() {
            return Some(*id);
        }
        let rect = window.bounds()?;
        list.into_iter().find(|(_, _, r)| near(*r, rect)).map(|(_, id, _)| id)
    })
    .context("cannot match main window to CGWindowList")?;
    let settle = |matches: &dyn Fn(CGRect) -> bool| {
        let mut previous = None;
        let mut stable = 0;
        wait(|| {
            let (_, _, rect) = candidates()?.into_iter().find(|(_, n, _)| *n == id)?;
            stable = if previous == Some(rect) { stable + 1 } else { 0 };
            previous = Some(rect);
            (matches(rect) || stable >= 8).then_some(rect)
        })
        .context("window geometry did not settle")
    };
    let size = CGSize::new(bounds.width_pt, bounds.height_pt);
    let origin = CGPoint::new(bounds.x_pt, bounds.y_pt);
    window.resize(size)?;
    settle(&|r| r.size == size)?;
    window.reposition(origin)?;
    let actual = settle(&|r| r.origin == origin)?;
    Ok((
        id,
        WindowBounds {
            x_pt: actual.origin.x,
            y_pt: actual.origin.y,
            width_pt: actual.size.width,
            height_pt: actual.size.height,
        },
    ))
}
