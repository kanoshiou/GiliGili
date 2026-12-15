use std::ptr;

use windows::{
    Win32::{
        Foundation::{ERROR_DEVICE_NOT_CONNECTED, ERROR_NOT_FOUND, RPC_E_CHANGED_MODE},
        Media::{
            Audio::{
                AUDCLNT_E_DEVICE_INVALIDATED, DEVICE_STATE_ACTIVE, IDeviceTopology, IMMDevice,
                IMMDeviceEnumerator, IPart, MMDeviceEnumerator, eMultimedia, eRender,
            },
            KernelStreaming::{
                IKsJackDescription, IKsJackDescription2, JACKDESC2_PRESENCE_DETECT_CAPABILITY,
                KSJACK_DESCRIPTION, ePortConnBothIntegratedAndJack, ePortConnJack,
            },
        },
        System::Com::{
            CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        },
    },
    core::{HRESULT, HSTRING, Interface, Result},
};

pub(super) struct Output {
    current: Option<Endpoint>,
}

impl Output {
    pub(super) fn new() -> Option<Self> {
        let mut output = Self { current: None };
        match output.sample() {
            Ok(_) => Some(output),
            Err(error) => {
                eprintln!("无法监测 Windows 音频输出：{error}");
                None
            }
        }
    }

    pub(super) fn disconnected(&mut self) -> bool {
        self.sample().unwrap_or(false)
    }

    fn sample(&mut self) -> Result<bool> {
        let _apartment = Apartment::enter()?;
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)? };
        let mut next = Endpoint::current(&enumerator)?;
        let disconnected = match (&self.current, &mut next) {
            (Some(previous), Some(next)) if previous.id == next.id => {
                next.jack = next.jack.or(previous.jack);
                previous.jack == Some(true) && next.jack == Some(false)
            }
            (Some(previous), _) => previous.unavailable(&enumerator),
            (None, _) => false,
        };
        self.current = next;
        Ok(disconnected)
    }
}

struct Endpoint {
    id: HSTRING,
    jack: Option<bool>,
}

impl Endpoint {
    fn current(enumerator: &IMMDeviceEnumerator) -> Result<Option<Self>> {
        let device = match unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) } {
            Ok(device) => device,
            Err(error) if missing(error.code()) => return Ok(None),
            Err(error) => return Err(error),
        };
        match unsafe { device.GetState() } {
            Ok(DEVICE_STATE_ACTIVE) => {}
            Ok(_) => return Ok(None),
            Err(error) if missing(error.code()) => return Ok(None),
            Err(error) => return Err(error),
        }
        let id = unsafe {
            let raw = device.GetId()?;
            let id = HSTRING::from_wide(raw.as_wide());
            CoTaskMemFree(Some(raw.0.cast()));
            id
        };
        Ok(Some(Self { id, jack: jack(&device) }))
    }

    fn unavailable(&self, enumerator: &IMMDeviceEnumerator) -> bool {
        let device = match unsafe { enumerator.GetDevice(&self.id) } {
            Ok(device) => device,
            Err(error) => return missing(error.code()),
        };
        match unsafe { device.GetState() } {
            Ok(state) if state != DEVICE_STATE_ACTIVE => true,
            Ok(_) => self.jack == Some(true) && jack(&device) == Some(false),
            Err(error) => missing(error.code()),
        }
    }
}

fn missing(code: HRESULT) -> bool {
    code == AUDCLNT_E_DEVICE_INVALIDATED
        || code == HRESULT::from_win32(ERROR_NOT_FOUND.0)
        || code == HRESULT::from_win32(ERROR_DEVICE_NOT_CONNECTED.0)
}

fn jack(device: &IMMDevice) -> Option<bool> {
    let topology: IDeviceTopology = unsafe { device.Activate(CLSCTX_ALL, None) }.ok()?;
    let connector = unsafe { topology.GetConnector(0).ok()?.GetConnectedTo().ok()? };
    let part: IPart = connector.cast().ok()?;
    let description: IKsJackDescription = part_interface(&part)?;
    let capabilities: IKsJackDescription2 = part_interface(&part)?;
    let mut detected = false;
    for index in 0..unsafe { description.GetJackCount() }.ok()? {
        let capability = unsafe { capabilities.GetJackDescription2(index) }.ok()?;
        if capability.JackCapabilities & JACKDESC2_PRESENCE_DETECT_CAPABILITY == 0 {
            continue;
        }
        let mut info = KSJACK_DESCRIPTION::default();
        unsafe { description.GetJackDescription(index, &mut info) }.ok()?;
        if info.PortConnection != ePortConnJack && info.PortConnection != ePortConnBothIntegratedAndJack
        {
            continue;
        }
        if info.IsConnected.as_bool() {
            return Some(true);
        }
        detected = true;
    }
    detected.then_some(false)
}

fn part_interface<T: Interface>(part: &IPart) -> Option<T> {
    let mut raw = ptr::null_mut();
    unsafe { part.Activate(CLSCTX_ALL.0, &T::IID, Some(&mut raw)) }.ok()?;
    (!raw.is_null()).then(|| unsafe { T::from_raw(raw) })
}

struct Apartment(bool);

impl Apartment {
    fn enter() -> Result<Self> {
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if result == RPC_E_CHANGED_MODE {
            return Ok(Self(false));
        }
        result.ok()?;
        Ok(Self(true))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}
