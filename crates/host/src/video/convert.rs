//! Desktop image to NV12 on the graphics card, scaled down if needed.
//!
//! This uses small shaders and not Direct3D's video processor, so that every vendor's card gives
//! the same colours and HDR images need no separate path.

use super::capture::Image;
use super::{Explain, gpu, library};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{HRESULT, Interface, PCSTR, s};
use wr_connect_update::Outcome;

/// The largest picture that is sent.
pub const MAX_SIZE: (u32, u32) = (1920, 1080);

/// Output textures, used in turn, because an encoder may still be reading the last ones. It
/// must hold fewer than this.
pub const TEXTURES: usize = 4;

const SHADERS: &str = include_str!("convert.hlsl");

/// The size to send for a desktop: its own, or smaller with the same shape if it is larger than
/// `limit`. Both sides are even, as NV12 needs.
pub fn output_size((width, height): (u32, u32), limit: (u32, u32)) -> (u32, u32) {
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let scale = (f64::from(limit.0) / w)
        .min(f64::from(limit.1) / h)
        .min(1.0);
    let even = |side: f64, max: u32| ((side * scale).round() as u32 & !1).clamp(2, max);
    (even(w, limit.0), even(h, limit.1))
}

/// Converts images. It adapts by itself when a size, the format or the graphics card changes.
#[derive(Default)]
pub struct Converter {
    ready: Option<Ready>,
}

/// Everything prepared for one card, one image size and one picture size.
struct Ready {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    source: (u32, u32),
    size: (u32, u32),
    vertex: ID3D11VertexShader,
    luma: ID3D11PixelShader,
    chroma: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    settings: ID3D11Buffer,
    outputs: Vec<Output>,
    turn: usize,
}

struct Output {
    texture: ID3D11Texture2D,
    luma: ID3D11RenderTargetView,
    chroma: ID3D11RenderTargetView,
}

impl Converter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns an NV12 texture of the [`output_size`], BT.709 limited range. It is overwritten
    /// after [`TEXTURES`] more images.
    pub fn convert(&mut self, image: &Image, limit: (u32, u32)) -> Outcome<ID3D11Texture2D> {
        let desc = gpu::describe(&image.texture);
        let white = match desc.Format {
            DXGI_FORMAT_B8G8R8A8_UNORM => 0.0,
            DXGI_FORMAT_R16G16B16A16_FLOAT => image.white,
            other => {
                let code = other.0;
                return Err(format!(
                    "The screen image has a format that is not supported ({code})."
                ));
            }
        };
        // SAFETY: a live texture.
        let device = unsafe { image.texture.GetDevice() }.explain("Using the graphics card")?;
        let source = (desc.Width, desc.Height);
        let size = output_size(source, limit);
        let ready = match self.ready.take() {
            Some(ready)
                if ready.device == device && (ready.source, ready.size) == (source, size) =>
            {
                ready
            }
            _ => Ready::new(device, source, size)?,
        };
        self.ready.insert(ready).draw(&image.texture, white)
    }
}

impl Ready {
    fn new(device: ID3D11Device, source: (u32, u32), size: (u32, u32)) -> Outcome<Self> {
        let what = "Preparing colour conversion on the graphics card";
        let (mut vertex, mut luma, mut chroma) = (None, None, None);
        let (mut sampler, mut settings) = (None, None);
        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            ..Default::default()
        };
        let settings_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        // SAFETY: valid descriptions and out pointers. The results are checked below.
        unsafe {
            let code = compile(s!("whole_picture"), s!("vs_5_0"))?;
            device
                .CreateVertexShader(&code, None, Some(&mut vertex))
                .explain(what)?;
            let code = compile(s!("luma"), s!("ps_5_0"))?;
            device
                .CreatePixelShader(&code, None, Some(&mut luma))
                .explain(what)?;
            let code = compile(s!("chroma"), s!("ps_5_0"))?;
            device
                .CreatePixelShader(&code, None, Some(&mut chroma))
                .explain(what)?;
            device
                .CreateSamplerState(&sampler_desc, Some(&mut sampler))
                .explain(what)?;
            device
                .CreateBuffer(&settings_desc, None, Some(&mut settings))
                .explain(what)?;
        }
        let nothing = || format!("{what} gave nothing.");
        Ok(Self {
            context: gpu::context(&device)?,
            source,
            size,
            vertex: vertex.ok_or_else(nothing)?,
            luma: luma.ok_or_else(nothing)?,
            chroma: chroma.ok_or_else(nothing)?,
            sampler: sampler.ok_or_else(nothing)?,
            settings: settings.ok_or_else(nothing)?,
            outputs: (0..TEXTURES)
                .map(|_| Output::new(&device, size))
                .collect::<Outcome<_>>()?,
            turn: 0,
            device,
        })
    }

    fn draw(&mut self, from: &ID3D11Texture2D, white: f32) -> Outcome<ID3D11Texture2D> {
        let what = "Converting the colours of the screen image";
        let mut view = None;
        // SAFETY: valid out pointer.
        unsafe {
            self.device
                .CreateShaderResourceView(from, None, Some(&mut view))
        }
        .explain(what)?;
        let threads: ID3D11Multithread = self.context.cast().explain(what)?;
        self.turn = (self.turn + 1) % self.outputs.len();
        let output = &self.outputs[self.turn];
        let (width, height) = (self.size.0 as f32, self.size.1 as f32);
        let settings = [1.0 / width, white, 0.0, 0.0];
        let context = &self.context;
        // SAFETY: all objects are live and on the same device. The settings are as long as their
        // buffer. Nothing returns early while the context is locked against the encoder's threads.
        unsafe {
            threads.Enter();
            context.ClearState();
            context.UpdateSubresource(&self.settings, 0, None, settings.as_ptr().cast(), 0, 0);
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vertex, None);
            context.PSSetShaderResources(0, Some(&[view]));
            context.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.PSSetConstantBuffers(0, Some(&[Some(self.settings.clone())]));
            for (shader, target, divide) in [
                (&self.luma, &output.luma, 1.0),
                (&self.chroma, &output.chroma, 2.0),
            ] {
                context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: width / divide,
                    Height: height / divide,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                context.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
                context.PSSetShader(shader, None);
                context.Draw(3, 0);
            }
            // Lets go of both textures.
            context.ClearState();
            threads.Leave();
        }
        Ok(output.texture.clone())
    }
}

impl Output {
    fn new(device: &ID3D11Device, size: (u32, u32)) -> Outcome<Self> {
        let texture = gpu::new_texture(device, size, DXGI_FORMAT_NV12)?;
        // The format of the view chooses the plane.
        let plane = |format| {
            let desc = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: format,
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            let mut view = None;
            // SAFETY: valid description and out pointer.
            unsafe { device.CreateRenderTargetView(&texture, Some(&desc), Some(&mut view)) }
                .explain("Drawing video on the graphics card")?;
            view.ok_or_else(|| String::from("The graphics card cannot draw video."))
        };
        Ok(Self {
            luma: plane(DXGI_FORMAT_R8_UNORM)?,
            chroma: plane(DXGI_FORMAT_R8G8_UNORM)?,
            texture,
        })
    }
}

type D3DCompile = unsafe extern "system" fn(
    source: *const u8,
    size: usize,
    name: PCSTR,
    defines: *const D3D_SHADER_MACRO,
    include: *const std::ffi::c_void,
    entry: PCSTR,
    target: PCSTR,
    flags1: u32,
    flags2: u32,
    code: *mut Option<ID3DBlob>,
    messages: *mut Option<ID3DBlob>,
) -> HRESULT;

/// # Safety
/// `entry` and `target` must be valid strings.
unsafe fn compile(entry: PCSTR, target: PCSTR) -> Outcome<Vec<u8>> {
    let (mut code, mut messages) = (None, None);
    // SAFETY: the type matches the documentation. The source is passed with its size, and the
    // blobs are copied before they are released.
    unsafe {
        let d3d_compile: D3DCompile = library::function("d3dcompiler_47.dll", s!("D3DCompile"))?;
        d3d_compile(
            SHADERS.as_ptr(),
            SHADERS.len(),
            PCSTR::null(),
            std::ptr::null(),
            std::ptr::null(),
            entry,
            target,
            0,
            0,
            &mut code,
            &mut messages,
        )
        .ok()
        .and_then(|()| code.ok_or_else(|| E_FAIL.into()))
        .map(|blob| blob_bytes(&blob))
        .explain("Building the colour conversion")
        .map_err(|why| {
            let more = messages.map(|m| blob_bytes(&m)).unwrap_or_default();
            format!("{why} {}", String::from_utf8_lossy(&more))
        })
    }
}

fn blob_bytes(blob: &ID3DBlob) -> Vec<u8> {
    // SAFETY: a blob owns this many bytes.
    unsafe {
        let start = blob.GetBufferPointer().cast::<u8>();
        std::slice::from_raw_parts(start, blob.GetBufferSize()).to_vec()
    }
}
