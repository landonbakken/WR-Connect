//! Scaling sizes and colours. The conversion runs on Microsoft's software graphics card, so
//! these need no real one.
#![cfg(windows)]

mod common;

use common::{Nv12, patches, software_device};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use wr_connect_host::video::convert::{Converter, MAX_SIZE, output_size};
use wr_connect_host::video::gpu;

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
        assert_eq!(output_size(desktop, MAX_SIZE), sent, "{desktop:?}");
    }
    for width in (1..5000).step_by(7) {
        for height in (1..5000).step_by(11) {
            let (w, h) = output_size((width, height), MAX_SIZE);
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
        let nv12 = converter
            .convert(&patches(&device, size), MAX_SIZE)
            .unwrap();
        let picture = read(&device, &nv12);
        assert_eq!(picture.size, output_size(size, MAX_SIZE));
        picture.check_patches(1.0);
    }
}

#[test]
#[ignore = "needs a graphics card"]
fn a_real_card_gives_the_same_colours() {
    let device = common::real_device();
    let mut converter = Converter::new();
    for size in [(1920, 1080), (3840, 2160)] {
        let nv12 = converter
            .convert(&patches(&device, size), MAX_SIZE)
            .unwrap();
        read(&device, &nv12).check_patches(1.0);
    }
}
