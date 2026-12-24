//! DXGI Desktop Duplication of the main monitor, and BGRA to NV12 conversion on the GPU.

use super::{Explain, Outcome};
use crate::frame::{Image, fit};
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HMODULE, LUID, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

pub const WIDTH: u32 = 1920;
pub const HEIGHT: u32 = 1080;

/// The graphics card that drives the main monitor.
#[derive(Clone)]
pub struct Gpu {
    pub name: String,
    pub luid: LUID,
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    output: Option<IDXGIOutput1>,
}

impl Gpu {
    /// Picks the adapter that owns the main monitor, never just the first one: virtual display
    /// drivers add adapters of their own. Without a monitor, the first real card is used.
    pub fn open() -> Outcome<Self> {
        // SAFETY: every out pointer is valid and results are checked before use.
        unsafe {
            let factory: IDXGIFactory1 =
                CreateDXGIFactory1().explain("listing the graphics cards")?;
            let mut main = None;
            let mut spare = None;
            for a in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(a) else {
                    break;
                };
                let desc = adapter.GetDesc1().explain("reading a graphics card")?;
                for o in 0.. {
                    let Ok(output) = adapter.EnumOutputs(o) else {
                        break;
                    };
                    let place = output.GetDesc().explain("reading a monitor")?;
                    let corner = place.DesktopCoordinates;
                    if place.AttachedToDesktop.as_bool() && corner.left == 0 && corner.top == 0 {
                        main.get_or_insert((adapter.clone(), desc, output));
                    }
                }
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
                    spare.get_or_insert((adapter, desc));
                }
            }
            let (adapter, desc, output) = match (main, spare) {
                (Some((adapter, desc, output)), _) => (adapter, desc, Some(output)),
                (None, Some((adapter, desc))) => (adapter, desc, None),
                (None, None) => return Err("no graphics card was found".into()),
            };
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .explain("starting the graphics card")?;
            let (Some(device), Some(context)) = (device, context) else {
                return Err("the graphics card started without a device".into());
            };
            // The encoder uses the device from its own threads.
            let threads: ID3D11Multithread =
                context.cast().explain("preparing the graphics card")?;
            let _ = threads.SetMultithreadProtected(true);
            let end = desc.Description.iter().position(|c| *c == 0).unwrap_or(0);
            let mut name = String::from_utf16_lossy(&desc.Description[..end]);
            if let Ok(v) = adapter.CheckInterfaceSupport(&IDXGIDevice::IID) {
                let part = |shift: u32| (v >> shift) & 0xffff;
                name += &format!(
                    " (driver {}.{}.{}.{})",
                    part(48),
                    part(32),
                    part(16),
                    part(0)
                );
            }
            Ok(Self {
                name,
                luid: desc.AdapterLuid,
                device,
                context,
                output: output
                    .map(|o| o.cast())
                    .transpose()
                    .explain("reading the main monitor")?,
            })
        }
    }

    pub fn texture(&self, desc: &D3D11_TEXTURE2D_DESC, what: &str) -> Outcome<ID3D11Texture2D> {
        let mut texture = None;
        // SAFETY: valid description and out pointer.
        unsafe {
            self.device
                .CreateTexture2D(desc, None, Some(&mut texture))
                .explain(what)?;
        }
        texture.ok_or_else(|| format!("{what} gave nothing"))
    }

    /// Fills an NV12 texture from memory without row padding, through a staging copy.
    /// Writing to it directly with `UpdateSubresource` crashed on one AMD GPU.
    pub fn upload_nv12(&self, texture: &ID3D11Texture2D, data: &[u8]) -> Outcome<()> {
        let what = "sending a frame to the graphics card";
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: the mapped size is the row size times the rows, and NV12 has half as many
        // extra rows for colour. Each copy stays inside its own row.
        unsafe {
            texture.GetDesc(&mut desc);
            let (row, rows) = (desc.Width as usize, desc.Height as usize * 3 / 2);
            if desc.Format != DXGI_FORMAT_NV12 || data.len() != row * rows {
                return Err("internal error: the frame has the wrong size".into());
            }
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE.0 as u32;
            desc.MiscFlags = 0;
            let staging = self.texture(&desc, what)?;
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_WRITE, 0, Some(&mut map))
                .explain(what)?;
            let pitch = map.RowPitch as usize;
            let to = std::slice::from_raw_parts_mut(map.pData as *mut u8, pitch * rows);
            for (to, from) in to.chunks_mut(pitch).zip(data.chunks(row)) {
                to[..row].copy_from_slice(from);
            }
            self.context.Unmap(&staging, 0);
            self.context.CopyResource(texture, &staging);
        }
        Ok(())
    }

    /// Copies a texture to normal memory and passes its rows to `read` as (row size, bytes).
    pub fn read_back<T>(
        &self,
        texture: &ID3D11Texture2D,
        read: impl FnOnce(usize, &[u8]) -> T,
    ) -> Outcome<T> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: the staging copy has the same shape; the mapped size is rows times pitch,
        // where NV12 has half as many extra rows for colour.
        unsafe {
            texture.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let staging = self.texture(&desc, "making room to read a picture back")?;
            self.context.CopyResource(&staging, texture);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))
                .explain("reading a picture back")?;
            let rows = if desc.Format == DXGI_FORMAT_NV12 {
                desc.Height * 3 / 2
            } else {
                desc.Height
            };
            let pitch = map.RowPitch as usize;
            let bytes = std::slice::from_raw_parts(map.pData as *const u8, pitch * rows as usize);
            let value = read(pitch, bytes);
            self.context.Unmap(&staging, 0);
            Ok(value)
        }
    }
}

pub fn texture_desc(
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    bind: D3D11_BIND_FLAG,
) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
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
        BindFlags: bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    }
}

pub struct Capture {
    gpu: Gpu,
    duplication: Option<IDXGIOutputDuplication>,
    /// A copy of the newest screen image.
    pub latest: Option<ID3D11Texture2D>,
    pub width: u32,
    pub height: u32,
    /// How often Windows ended the capture and it had to be started again.
    pub restarts: u32,
    /// Windows gave an image with nothing in it before any real one.
    pub empty: bool,
    /// No image has been kept since the capture was last started.
    waiting: bool,
}

impl Capture {
    pub fn start(gpu: &Gpu) -> Outcome<Self> {
        let mut capture = Self {
            gpu: gpu.clone(),
            duplication: None,
            latest: None,
            width: 0,
            height: 0,
            restarts: 0,
            empty: false,
            waiting: true,
        };
        capture.connect()?;
        Ok(capture)
    }

    fn connect(&mut self) -> Outcome<()> {
        let output = self
            .gpu
            .output
            .as_ref()
            .ok_or("no monitor is connected to capture")?;
        // Right after a screen change Windows may refuse for a moment.
        let give_up = Instant::now() + Duration::from_secs(2);
        loop {
            // SAFETY: the device belongs to the adapter that owns this output.
            match unsafe { output.DuplicateOutput(&self.gpu.device) } {
                Ok(d) => {
                    self.duplication = Some(d);
                    self.waiting = true;
                    return Ok(());
                }
                Err(_) if Instant::now() < give_up => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(e).explain("starting screen capture"),
            }
        }
    }

    /// Waits up to `wait_ms` for a change. Returns true if there is a new image in `latest`.
    pub fn poll(&mut self, wait_ms: u32) -> Outcome<bool> {
        if self.duplication.is_none() {
            self.connect()?;
        }
        let Some(duplication) = self.duplication.clone() else {
            return Err("screen capture is not running".into());
        };
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: valid out pointers. The frame is released before this function returns.
        unsafe {
            match duplication.AcquireNextFrame(wait_ms, &mut info, &mut resource) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    self.duplication = None;
                    self.restarts += 1;
                    return Ok(false);
                }
                Err(e) => return Err(e).explain("capturing the screen"),
            }
            // Zero means the picture did not change. A still screen may give nothing else, so
            // such an image is used until a changed one arrives.
            let changed = info.LastPresentTime != 0;
            let copied = if changed || self.waiting {
                self.keep(resource, changed)
            } else {
                Ok(false)
            };
            let released = duplication.ReleaseFrame();
            if released.is_err() {
                self.duplication = None;
            }
            copied
        }
    }

    /// Copies the image to `latest`. An unchanged one is skipped, returning false, if it is
    /// black: it may be empty, and must not count as a black screen when a real one follows.
    fn keep(&mut self, resource: Option<IDXGIResource>, changed: bool) -> Outcome<bool> {
        let resource = resource.ok_or("Windows gave an empty screen image")?;
        let image: ID3D11Texture2D = resource.cast().explain("reading the screen image")?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: valid out pointer; source and copy have the same size and format.
        unsafe {
            image.GetDesc(&mut desc);
            if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                return Err(format!(
                    "the screen image has an unexpected format ({})",
                    desc.Format.0
                ));
            }
            if !changed {
                let picture = self.gpu.read_back(&image, |stride, data| {
                    Image::from_rows(desc.Width, desc.Height, stride, data)
                })?;
                if picture.is_none_or(|p| p.is_black()) {
                    self.empty = true;
                    return Ok(false);
                }
            }
            if self.latest.is_none() || (self.width, self.height) != (desc.Width, desc.Height) {
                self.latest = Some(self.gpu.texture(
                    &texture_desc(
                        desc.Width,
                        desc.Height,
                        desc.Format,
                        D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
                    ),
                    "making room for the screen image",
                )?);
                (self.width, self.height) = (desc.Width, desc.Height);
            }
            if let Some(latest) = &self.latest {
                self.gpu.context.CopyResource(latest, &image);
            }
        }
        self.waiting = false;
        Ok(true)
    }

    pub fn image(&self) -> Outcome<Option<Image>> {
        let Some(latest) = &self.latest else {
            return Ok(None);
        };
        self.gpu.read_back(latest, |stride, data| {
            Image::from_rows(self.width, self.height, stride, data)
        })
    }
}

/// Converts and scales on the GPU: full-range BGRA in, BT.709 limited-range NV12 out.
pub struct Converter {
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    list: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    source: (u32, u32),
}

impl Converter {
    pub fn new(gpu: &Gpu, source: (u32, u32)) -> Outcome<Self> {
        let what = "starting colour conversion on the graphics card";
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: source.0,
            InputHeight: source.1,
            OutputFrameRate: rate,
            OutputWidth: WIDTH,
            OutputHeight: HEIGHT,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let (left, top, width, height) = fit(source, (WIDTH, HEIGHT));
        let place = RECT {
            left: left as i32,
            top: top as i32,
            right: (left + width) as i32,
            bottom: (top + height) as i32,
        };
        // SAFETY: all objects come from the same device and the structures outlive the calls.
        unsafe {
            let device: ID3D11VideoDevice = gpu.device.cast().explain(what)?;
            let context: ID3D11VideoContext1 = gpu.context.cast().explain(what)?;
            let list = device.CreateVideoProcessorEnumerator(&desc).explain(what)?;
            let processor = device.CreateVideoProcessor(&list, 0).explain(what)?;
            context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            // Off, so the driver does not "improve" the picture.
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&place));
            context.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            context.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            Ok(Self {
                device,
                context,
                list,
                processor,
                source,
            })
        }
    }

    pub fn fits(&self, source: (u32, u32)) -> bool {
        self.source == source
    }

    pub fn convert(&self, from: &ID3D11Texture2D, to: &ID3D11Texture2D) -> Outcome<()> {
        let what = "converting colours on the graphics card";
        let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let (mut input, mut output) = (None, None);
        // SAFETY: valid descriptions and out pointers. The input view is released after the
        // call, because the stream structure does not release it by itself.
        unsafe {
            self.device
                .CreateVideoProcessorInputView(from, &self.list, &input_desc, Some(&mut input))
                .explain(what)?;
            self.device
                .CreateVideoProcessorOutputView(to, &self.list, &output_desc, Some(&mut output))
                .explain(what)?;
            let output = output.ok_or("colour conversion gave no output")?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(input),
                ..Default::default()
            };
            let result = self.context.VideoProcessorBlt(
                &self.processor,
                &output,
                0,
                std::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            result.explain(what)
        }
    }
}
