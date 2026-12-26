//! Scaling sizes and colours. The conversion runs on Microsoft's software graphics card, so
//! these need no real one.
#![cfg(windows)]

mod common;

use common::{Nv12, PATCHES, desktop, patch_at, patches};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use wr_connect_host::video::convert::{Converter, MAX_SIZE, output_size};
use wr_connect_host::video::gpu;

/// Microsoft's graphics card in software, which every Windows has.
fn software_device() -> ID3D11Device {
    common::device(D3D_DRIVER_TYPE_WARP)
}

/// Copies a texture into normal memory.
fn read(device: &ID3D11Device, texture: &ID3D11Texture2D) -> Nv12 {
    let mut desc = gpu::describe(texture);
    assert_eq!(desc.Format, DXGI_FORMAT_NV12);
    let size = (desc.Width, desc.Height);
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    let mut data = Vec::new();
    let context = gpu::context(device).unwrap();
    // SAFETY: the copy has the same shape. NV12 has half as many extra rows for colour, and
    // only the picture's own width of each row is read.
    unsafe {
        let mut copy = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut copy))
            .unwrap();
        let copy = copy.unwrap();
        context.CopyResource(&copy, texture);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut map))
            .unwrap();
        for row in 0..(size.1 * 3 / 2) as usize {
            let start = (map.pData as *const u8).add(row * map.RowPitch as usize);
            data.extend_from_slice(std::slice::from_raw_parts(start, size.0 as usize));
        }
        context.Unmap(&copy, 0);
    }
    Nv12 { size, data }
}

#[test]
fn only_a_larger_desktop_is_scaled_and_it_keeps_its_shape() {
    for (desktop, sent) in [
        ((1920, 1080), (1920, 1080)),
        ((1280, 720), (1280, 720)),
        ((1366, 768), (1366, 768)),
        ((3840, 2160), (1920, 1080)),
        ((2560, 1600), (1728, 1080)),
        ((3440, 1440), (1920, 804)),
        ((1080, 1920), (608, 1080)),
        ((1921, 1081), (1918, 1080)),
        ((801, 601), (800, 600)),
        ((0, 0), (2, 2)),
        ((1, 1), (2, 2)),
        ((u32::MAX, 1), (1920, 2)),
    ] {
        assert_eq!(output_size(desktop), sent, "{desktop:?}");
    }
    for width in (1..5000).step_by(7) {
        for height in (1..5000).step_by(11) {
            let (w, h) = output_size((width, height));
            assert!(w % 2 == 0 && h % 2 == 0 && w <= MAX_SIZE.0 && h <= MAX_SIZE.1);
        }
    }
}

#[test]
fn colours_are_bt709_limited_range() {
    let device = software_device();
    let mut converter = Converter::new();
    // One converter takes every size, larger and smaller.
    for size in [(1920, 1080), (640, 360), (3840, 2160), (2560, 1600)] {
        let nv12 = converter.convert(&patches(&device, size)).unwrap();
        let picture = read(&device, &nv12);
        assert_eq!(picture.size, output_size(size));
        picture.check_patches(1.0);
    }
}

/// Half precision, for numbers from 2^-14 up to 65504, and 0.
fn half(value: f32) -> [u8; 2] {
    if value == 0.0 {
        return [0, 0];
    }
    let bits = value.to_bits();
    let exponent = (bits >> 23) + 15 - 127;
    ((exponent << 10 | (bits >> 13) & 0x3ff) as u16).to_le_bytes()
}

#[test]
fn an_hdr_desktop_gives_the_same_colours() {
    let device = software_device();
    let size = (640, 360);
    let white = 3.0;
    let mut image = desktop(&device, size, DXGI_FORMAT_R16G16B16A16_FLOAT, |x, y| {
        let [r, g, b] = PATCHES[patch_at(x, y, size)].0.map(|c| {
            let c = f32::from(c) / 255.0;
            let linear = if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            };
            half(linear * white)
        });
        let a = half(1.0);
        [r[0], r[1], g[0], g[1], b[0], b[1], a[0], a[1]]
    });
    image.white = white;
    let nv12 = Converter::new().convert(&image).unwrap();
    read(&device, &nv12).check_patches(1.0);

    // Highlights become white and do not wrap around.
    let bright = desktop(&device, size, DXGI_FORMAT_R16G16B16A16_FLOAT, |_, _| {
        let c = half(12.0);
        [c[0], c[1], c[0], c[1], c[0], c[1], 0, 0]
    });
    let nv12 = Converter::new().convert(&bright).unwrap();
    let picture = read(&device, &nv12);
    assert_eq!(
        (picture.luma(9, 9), picture.chroma(9, 9)),
        (235, [128, 128])
    );
}

#[test]
fn pixels_stay_sharp_and_colour_sits_on_the_left_column() {
    let device = software_device();
    // One white column on black. Nothing is scaled, so its neighbours stay black.
    let picture = |column: u32| {
        let image = desktop(&device, (64, 64), DXGI_FORMAT_B8G8R8A8_UNORM, |x, _| {
            if x == column {
                [0, 0, 255, 255]
            } else {
                [0, 0, 0, 255]
            }
        });
        read(&device, &Converter::new().convert(&image).unwrap())
    };
    let even = picture(20);
    let row: Vec<u8> = (18..23).map(|x| even.luma(x, 30)).collect();
    assert_eq!(row, [16, 16, 63, 16, 16]);
    // Full strength is 240 for Cr, 112 above the middle. The weights are 1:2:1.
    let red = |p: &Nv12, x| p.chroma(x, 30)[1] - 128;
    assert_eq!([18, 20, 22].map(|x| red(&even, x)), [0, 56, 0]);
    let odd = picture(21);
    assert_eq!([18, 20, 22].map(|x| red(&odd, x)), [0, 28, 28]);
}

#[test]
fn an_unknown_format_is_refused() {
    let device = software_device();
    let image = desktop(&device, (8, 8), DXGI_FORMAT_R8G8B8A8_UNORM, |_, _| [0; 4]);
    let why = Converter::new().convert(&image).unwrap_err();
    assert!(why.contains("format"), "{why}");
}

#[test]
#[ignore = "needs a graphics card"]
fn a_real_card_gives_the_same_colours() {
    let device = common::device(D3D_DRIVER_TYPE_HARDWARE);
    let mut converter = Converter::new();
    for size in [(1920, 1080), (3840, 2160)] {
        let nv12 = converter.convert(&patches(&device, size)).unwrap();
        read(&device, &nv12).check_patches(1.0);
    }
}
