//! The graphics card that drives the main monitor.

use super::{Explain, library};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{GUID, HRESULT, Interface, s};
use wr_connect_update::Outcome;

// Both libraries are loaded when first used, because the network role, which is this same program,
// must start without anything that needs a desktop.
type CreateFactory = unsafe extern "system" fn(*const GUID, *mut Option<IDXGIFactory1>) -> HRESULT;
type CreateDevice = unsafe extern "system" fn(
    adapter: *mut c_void,
    kind: D3D_DRIVER_TYPE,
    software: HMODULE,
    flags: D3D11_CREATE_DEVICE_FLAG,
    levels: *const D3D_FEATURE_LEVEL,
    level_count: u32,
    sdk: u32,
    device: *mut Option<ID3D11Device>,
    level: *mut D3D_FEATURE_LEVEL,
    context: *mut Option<ID3D11DeviceContext>,
) -> HRESULT;

/// The main monitor and the card it is connected to.
pub struct Monitor {
    pub output: IDXGIOutput5,
    /// The name Windows uses for it, such as `\\.\DISPLAY1`.
    pub name: [u16; 32],
    pub adapter: IDXGIAdapter1,
    pub luid: LUID,
    /// Says when monitors or cards have changed.
    pub factory: IDXGIFactory1,
}

/// Finds the main monitor, whichever card it is on. Virtual display drivers add cards of their
/// own, so the first card is not always the right one.
pub fn main_monitor() -> Outcome<Monitor> {
    // SAFETY: the type matches the documentation, then plain COM calls. The results are checked
    // before use.
    unsafe {
        let create: CreateFactory = library::function("dxgi.dll", s!("CreateDXGIFactory1"))?;
        let mut factory = None;
        create(&IDXGIFactory1::IID, &mut factory)
            .ok()
            .explain("Listing the graphics cards")?;
        let factory = factory.ok_or("Windows gave no list of graphics cards.")?;
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else {
                break;
            };
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else {
                    break;
                };
                let desc = output.GetDesc().explain("Reading a monitor")?;
                let corner = desc.DesktopCoordinates;
                if desc.AttachedToDesktop.as_bool() && (corner.left, corner.top) == (0, 0) {
                    let card = adapter.GetDesc1().explain("Reading a graphics card")?;
                    return Ok(Monitor {
                        output: output.cast().explain("Reading the main monitor")?,
                        name: desc.DeviceName,
                        adapter,
                        luid: card.AdapterLuid,
                        factory,
                    });
                }
            }
        }
    }
    Err("No monitor is connected and on.".into())
}

/// Opens a card so that a hardware encoder can use it too. A card without video support still
/// works, with the software encoder.
pub fn open_device(adapter: &IDXGIAdapter1) -> Outcome<ID3D11Device> {
    let what = "Starting the graphics card";
    // SAFETY: the type matches the documentation.
    let create: CreateDevice = unsafe { library::function("d3d11.dll", s!("D3D11CreateDevice")) }?;
    let open = |flags| {
        let mut device = None;
        // SAFETY: a live adapter and a valid out pointer, which is checked before use.
        unsafe {
            create(
                adapter.as_raw(),
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                flags,
                null(),
                0,
                D3D11_SDK_VERSION,
                &mut device,
                null_mut(),
                null_mut(),
            )
        }
        .ok()
        .map(|()| device)
    };
    let device = open(D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
        .or_else(|_| open(D3D11_CREATE_DEVICE_BGRA_SUPPORT))
        .explain(what)?
        .ok_or("The graphics card gave no device.")?;
    // A hardware encoder uses the device from its own threads.
    let threads: ID3D11Multithread = context(&device)?.cast().explain(what)?;
    // SAFETY: a live object.
    let _ = unsafe { threads.SetMultithreadProtected(true) };
    Ok(device)
}

pub fn context(device: &ID3D11Device) -> Outcome<ID3D11DeviceContext> {
    // SAFETY: a live device.
    unsafe { device.GetImmediateContext() }.explain("Using the graphics card")
}

pub fn describe(texture: &ID3D11Texture2D) -> D3D11_TEXTURE2D_DESC {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: valid out pointer.
    unsafe { texture.GetDesc(&mut desc) };
    desc
}

/// A texture that shaders can read and draw on.
pub fn new_texture(
    device: &ID3D11Device,
    (width, height): (u32, u32),
    format: DXGI_FORMAT,
) -> Outcome<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture = None;
    // SAFETY: valid description and out pointer.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .explain("Making room for a picture on the graphics card")?;
    texture.ok_or_else(|| "The graphics card gave no room for a picture.".into())
}
