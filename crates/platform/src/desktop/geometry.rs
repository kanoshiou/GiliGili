use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
use gpui_kit::size;
use gpui_kit::{App, Bounds, DisplayId, Pixels, Size, Window, WindowBounds, point, px};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

const MAIN_WINDOW_STATE: &str = "window.json";
const PIP_WINDOW_STATE: &str = "pip-window.json";

const DEFAULT_SIZE: Size<Pixels> = Size { width: px(1120.), height: px(820.) };
const MIN_SIZE: Size<Pixels> = Size { width: px(560.), height: px(620.) };

#[derive(Deserialize, PartialEq, Serialize)]
pub struct Placement {
    display: Option<String>,
    bounds: Bounds<Pixels>,
    maximized: bool,
}

pub(super) struct Screen {
    id: DisplayId,
    key: Option<String>,
    area: Bounds<Pixels>,
    primary: bool,
}

impl Screen {
    pub(super) fn all(cx: &App) -> Vec<Self> {
        let primary = cx.primary_display().map(|display| display.id());
        #[cfg(target_os = "linux")]
        if cx.compositor_name() == "X11"
            && let Some(display) = cx.primary_display()
            && let Some(screens) = x11_screens(cx, display.as_ref())
        {
            return screens;
        }

        cx.displays()
            .into_iter()
            .map(|display| Self {
                id: display.id(),
                key: display.uuid().ok().map(|uuid| uuid.to_string()),
                area: display.visible_bounds(),
                primary: primary == Some(display.id()),
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PipZoom(f32);

#[derive(Deserialize, Serialize)]
struct SavedPipSize {
    zoom: f32,
}

impl Default for PipZoom {
    fn default() -> Self {
        Self(1.)
    }
}

impl PipZoom {
    pub fn new(factor: f32) -> Option<Self> {
        (factor.is_finite() && factor > 0.).then_some(Self(factor))
    }

    pub fn factor(self) -> f32 {
        self.0
    }

    pub fn load() -> Self {
        state_path(PIP_WINDOW_STATE)
            .as_deref()
            .map_or_else(Self::default, Self::read)
    }

    pub fn save(self) -> io::Result<()> {
        state_path(PIP_WINDOW_STATE).map_or(Ok(()), |path| self.write(&path))
    }

    fn read(path: &Path) -> Self {
        read_state::<SavedPipSize>(path)
            .and_then(|state| Self::new(state.zoom))
            .unwrap_or_default()
    }

    fn write(self, path: &Path) -> io::Result<()> {
        write_state(path, &SavedPipSize { zoom: self.0 })
    }
}

impl Placement {
    pub fn load() -> Option<Self> {
        read_state(&state_path(MAIN_WINDOW_STATE)?)
    }

    pub(super) fn save(&self) -> io::Result<()> {
        state_path(MAIN_WINDOW_STATE).map_or(Ok(()), |path| write_state(&path, self))
    }

    pub(super) fn capture(
        window: &Window,
        cx: &App,
        screens: &[Screen],
        previous: Option<&Self>,
    ) -> Self {
        let outer = window.bounds();
        let display = window.display(cx).map(|display| display.id());
        let screen = screens
            .iter()
            .filter(|screen| Some(screen.id) == display)
            .max_by_key(|screen| (overlap(outer, screen.area), screen.primary))
            .or_else(|| primary(screens));
        let display = screen.and_then(|screen| screen.key.clone());
        let screen_origin = screen.map_or(Default::default(), |screen| screen.area.origin);
        let state = window.window_bounds();
        let maximized = if window.is_fullscreen() {
            previous.is_some_and(|state| state.maximized)
        } else {
            window.is_maximized()
        };
        let bounds = match previous.filter(|_| maximized || window.is_fullscreen()) {
            Some(previous) => previous.bounds,
            None => {
                let mut bounds = state.get_bounds();
                bounds.origin -= screen_origin;
                if cx.compositor_name() == "Wayland" {
                    bounds.origin = point(px(0.), px(0.));
                }
                #[cfg(target_os = "macos")]
                {
                    bounds.size = window.viewport_size();
                }
                bounds
            }
        };
        Self { display, bounds, maximized }
    }
}

pub(super) fn restore(
    screens: &[Screen],
    saved: Option<&Placement>,
) -> (WindowBounds, Option<DisplayId>, Size<Pixels>) {
    let prior_screen = saved
        .and_then(|saved| saved.display.as_ref())
        .and_then(|key| screens.iter().find(|screen| screen.key.as_ref() == Some(key)));
    let screen = prior_screen.or_else(|| primary(screens));
    let area = screen.map_or(Bounds::new(point(px(0.), px(0.)), DEFAULT_SIZE), |screen| screen.area);
    let min_size = MIN_SIZE.min(&area.size);
    let requested = saved
        .map_or(DEFAULT_SIZE, |saved| saved.bounds.size)
        .max(&min_size)
        .min(&area.size);
    let centered =
        Bounds::new(area.center() - point(requested.width / 2., requested.height / 2.), requested);
    let bounds = if let Some(saved) = saved.filter(|_| prior_screen.is_some()) {
        let origin = area.origin + saved.bounds.origin;
        Bounds::new(
            origin
                .max(&area.origin)
                .min(&point(area.right() - requested.width, area.bottom() - requested.height)),
            requested,
        )
    } else {
        centered
    };
    let state = if saved.is_some_and(|state| state.maximized) {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    };
    (state, screen.map(|screen| screen.id), min_size)
}

fn primary(screens: &[Screen]) -> Option<&Screen> {
    screens.iter().find(|screen| screen.primary).or_else(|| screens.first())
}

fn overlap(a: Bounds<Pixels>, b: Bounds<Pixels>) -> u64 {
    let intersection = a.intersect(&b);
    (f32::from(intersection.size.width) * f32::from(intersection.size.height)) as u64
}

fn state_path(file: &str) -> Option<PathBuf> {
    Some(dirs::config_dir()?.join(crate::APP_ID).join(file))
}

fn read_state<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            eprintln!("无法读取窗口状态 {name}（{:?}）。", error.kind());
            return None;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(state) => Some(state),
        Err(error) => {
            eprintln!(
                "无法读取窗口状态 {name}（JSON {:?}，行 {}，列 {}）。",
                error.classify(),
                error.line(),
                error.column()
            );
            None
        }
    }
}

fn write_state(path: &Path, state: &impl Serialize) -> io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "窗口状态路径没有父目录"))?;
    fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(file.as_file_mut(), state)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn place_x11(window: &Window, origin: gpui_kit::Point<Pixels>, cx: &App) -> Option<()> {
    configure_x11(window, origin, None, cx)
}

#[cfg(target_os = "linux")]
pub(super) fn configure_x11(
    window: &Window,
    origin: gpui_kit::Point<Pixels>,
    size: Option<Size<Pixels>>,
    cx: &App,
) -> Option<()> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::{
        connection::Connection as _,
        properties::{WmSizeHints, WmSizeHintsSpecification},
        protocol::xproto::{ClientMessageEvent, ConnectionExt as _, EventMask, Gravity},
    };

    let RawWindowHandle::Xcb(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw() else {
        return None;
    };
    let (connection, index) = x11_connection(cx)?;
    let root = connection.setup().roots.get(index)?.root;
    let atom = connection
        .intern_atom(true, b"_NET_MOVERESIZE_WINDOW")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let scale = window.scale_factor();
    let x = (f32::from(origin.x) * scale).round() as i32;
    let y = (f32::from(origin.y) * scale).round() as i32;
    let mut flags = u32::from(Gravity::STATIC) | (1 << 8) | (1 << 9) | (1 << 12);
    let [width, height] = if let Some(size) = size {
        flags |= (1 << 10) | (1 << 11);
        [size.width, size.height].map(|side| (f32::from(side) * scale).round() as u32)
    } else {
        let mut hints = WmSizeHints::get_normal_hints(&connection, handle.window.get())
            .ok()?
            .reply()
            .ok()?
            .unwrap_or_default();
        hints.win_gravity = Some(Gravity::STATIC);
        hints.position = Some((WmSizeHintsSpecification::UserSpecified, x, y));
        hints
            .set_normal_hints(&connection, handle.window.get())
            .ok()?
            .check()
            .ok()?;
        [0, 0]
    };
    connection
        .send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            ClientMessageEvent::new(
                32,
                handle.window.get(),
                atom,
                [flags, x as u32, y as u32, width, height],
            ),
        )
        .ok()?
        .check()
        .ok()
}

#[cfg(target_os = "linux")]
pub(super) fn x11_connection(cx: &App) -> Option<(x11rb::rust_connection::RustConnection, usize)> {
    let display = cx.graphical_environment()?.x11_display?;
    x11rb::connect(display.to_str()).ok()
}

#[cfg(target_os = "linux")]
pub fn x11_has_compositor(cx: &App) -> bool {
    use x11rb::protocol::xproto::ConnectionExt as _;

    let owner = || {
        let (connection, screen) = x11_connection(cx)?;
        let selection = format!("_NET_WM_CM_S{screen}");
        let atom = connection
            .intern_atom(true, selection.as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom;
        let owner = connection.get_selection_owner(atom).ok()?.reply().ok()?;
        Some(owner.owner)
    };
    owner().is_some_and(|owner| owner != x11rb::NONE)
}

#[cfg(target_os = "linux")]
fn x11_screens(cx: &App, display: &dyn gpui_kit::PlatformDisplay) -> Option<Vec<Screen>> {
    use x11rb::{
        connection::Connection as _,
        protocol::{randr::ConnectionExt as _, xproto::ConnectionExt as _},
    };

    let (connection, index) = x11_connection(cx)?;
    let root = connection.setup().roots.get(index)?;
    let scale = f32::from(display.bounds().size.width) / f32::from(root.width_in_pixels);
    let work_area = x11_work_area(&connection, root.root, scale);
    let monitors = connection.randr_get_monitors(root.root, true).ok()?.reply().ok()?;
    let screens: Vec<_> = monitors
        .monitors
        .into_iter()
        .map(|monitor| {
            let area = Bounds::new(
                point(px(f32::from(monitor.x) * scale), px(f32::from(monitor.y) * scale)),
                size(px(f32::from(monitor.width) * scale), px(f32::from(monitor.height) * scale)),
            );
            let key = connection
                .get_atom_name(monitor.name)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .and_then(|reply| String::from_utf8(reply.name).ok());
            Screen {
                id: display.id(),
                key,
                area: work_area
                    .filter(|work| work.intersects(&area))
                    .map_or(area, |work| area.intersect(&work)),
                primary: monitor.primary,
            }
        })
        .collect();
    (!screens.is_empty()).then_some(screens)
}

#[cfg(target_os = "linux")]
fn x11_work_area(
    connection: &impl x11rb::connection::Connection,
    root: u32,
    scale: f32,
) -> Option<Bounds<Pixels>> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

    let read = |name: &[u8], offset: u32, len: u32| {
        let atom = connection.intern_atom(true, name).ok()?.reply().ok()?.atom;
        Some(
            connection
                .get_property(false, root, atom, AtomEnum::CARDINAL, offset, len)
                .ok()?
                .reply()
                .ok()?,
        )
    };
    let desktop = read(b"_NET_CURRENT_DESKTOP", 0, 1)
        .and_then(|reply| reply.value32()?.next())
        .unwrap_or_default();
    let reply = read(b"_NET_WORKAREA", desktop.checked_mul(4)?, 4)?;
    let mut values = reply.value32()?;
    let x = values.next()? as i32;
    let y = values.next()? as i32;
    let width = values.next()?;
    let height = values.next()?;
    Some(Bounds::new(
        point(px(x as f32 * scale), px(y as f32 * scale)),
        size(px(width as f32 * scale), px(height as f32 * scale)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_the_latest_zoom_and_falls_back_for_invalid_state() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(PIP_WINDOW_STATE);
        assert_eq!(PipZoom::read(&path), PipZoom::default());

        PipZoom::new(1.25).unwrap().write(&path).unwrap();
        let zoom = PipZoom::new(0.75).unwrap();
        zoom.write(&path).unwrap();
        assert_eq!(PipZoom::read(&path), zoom);

        fs::write(&path, br#"{"zoom":0}"#).unwrap();
        assert_eq!(PipZoom::read(&path), PipZoom::default());
    }
}
