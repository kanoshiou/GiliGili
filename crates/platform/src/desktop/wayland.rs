use std::error::Error;

use gpui_kit::{App, Global, Window};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_registry::{Event, WlRegistry},
        wl_surface::WlSurface,
    },
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

pub(super) fn border_only() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
        desktop
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("niri") || name.eq_ignore_ascii_case("Hyprland"))
    }) || std::env::var_os("NIRI_SOCKET").is_some()
        || std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
}

#[derive(Clone, Copy, Default)]
pub struct WaylandCapabilities {
    pub activation: bool,
    pub layer_shell_on_demand: bool,
}

impl Global for WaylandCapabilities {}

impl WaylandCapabilities {
    pub fn get(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    fn detect() -> Result<Self, Box<dyn Error>> {
        let connection = Connection::connect_to_env()?;
        let (globals, _queue) = registry_queue_init::<Activation>(&connection)?;
        let capabilities = globals.contents().with_list(|list| {
            let supports = |name: &str, version| {
                list.iter()
                    .any(|global| global.interface == name && global.version >= version)
            };
            Self {
                activation: supports(XdgActivationV1::interface().name, 1),
                layer_shell_on_demand: supports("zwlr_layer_shell_v1", 4),
            }
        });
        globals.destroy();
        Ok(capabilities)
    }

    pub(super) fn init(cx: &mut App) {
        if cx.compositor_name() != "Wayland" {
            return;
        }
        let detection = cx
            .background_executor()
            .spawn(async { Self::detect().map_err(|error| error.to_string()) });
        cx.spawn(async move |cx| match detection.await {
            Ok(capabilities) => cx.update(|cx| cx.set_global(capabilities)),
            Err(error) => eprintln!("无法检测 Wayland 窗口协议：{error}"),
        })
        .detach();
    }
}

struct Activation;

impl Dispatch<WlRegistry, GlobalListContents> for Activation {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(Activation: ignore XdgActivationV1);

pub(super) fn activate(window: &Window, token: String) -> Result<(), Box<dyn Error>> {
    let display = window.display_handle()?;
    let surface = HasWindowHandle::window_handle(window)?;
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) =
        (display.as_raw(), surface.as_raw())
    else {
        return Err("当前窗口未使用 Wayland".into());
    };
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast())? };
    let surface = WlSurface::from_id(&connection, id)?;
    let (globals, queue) = registry_queue_init::<Activation>(&connection)?;
    let activation = globals.bind::<XdgActivationV1, _, _>(&queue.handle(), 1..=1, ());
    globals.destroy();
    let activation = activation?;
    activation.activate(token, &surface);
    activation.destroy();
    connection.flush()?;
    Ok(())
}
