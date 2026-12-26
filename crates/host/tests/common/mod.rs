//! Made-up desktop images and a look at the result. Only tests copy pictures to normal memory.

use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory4};
use wr_connect_host::video::capture::Image;
use wr_connect_host::video::gpu;

pub type Rgb = [u8; 3];

/// Colours of the patches, and what they are in BT.709 limited range as (Y, Cb, Cr), worked out
/// by hand from the standard.
pub const PATCHES: [(Rgb, [u8; 3]); 8] = [
    ([255, 255, 255], [235, 128, 128]),
    ([0, 0, 0], [16, 128, 128]),
    ([255, 0, 0], [63, 102, 240]),
    ([0, 255, 0], [173, 42, 26]),
    ([0, 0, 255], [32, 240, 118]),
    ([255, 255, 0], [219, 16, 138]),
    ([128, 128, 128], [126, 128, 128]),
    ([200, 100, 50], [117, 96, 174]),
];

/// The card of the main monitor, opened like the host does it.
pub fn real_device() -> ID3D11Device {
    gpu::open_device(&gpu::main_monitor().unwrap().adapter).unwrap()
}

/// Microsoft's graphics card in software, which every Windows has. It has no hardware encoder.
pub fn software_device() -> ID3D11Device {
    // SAFETY: plain COM calls.
    let adapter = unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1().unwrap();
        factory.EnumWarpAdapter().unwrap()
    };
    gpu::open_device(&adapter).unwrap()
}

/// Which patch a pixel is in: four across, two down.
pub fn patch_at(x: u32, y: u32, (w, h): (u32, u32)) -> usize {
    ((x * 4 / w) + 4 * (y * 2 / h)) as usize
}

/// A desktop filled by `bytes`, which gives the bytes of one pixel.
pub fn desktop<const N: usize>(
    device: &ID3D11Device,
    (width, height): (u32, u32),
    format: DXGI_FORMAT,
    bytes: impl Fn(u32, u32) -> [u8; N],
) -> Image {
    let data: Vec<u8> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| bytes(x, y))
        .collect();
    let texture = gpu::new_texture(device, (width, height), format).unwrap();
    let context = gpu::context(device).unwrap();
    // SAFETY: the data holds every row at the pitch passed with it.
    unsafe {
        context.UpdateSubresource(&texture, 0, None, data.as_ptr().cast(), width * N as u32, 0);
    }
    Image {
        texture,
        white: 1.0,
        captured_us: 0,
    }
}

/// The eight patches as an ordinary 8-bit desktop.
pub fn patches(device: &ID3D11Device, size: (u32, u32)) -> Image {
    desktop(device, size, DXGI_FORMAT_B8G8R8A8_UNORM, |x, y| {
        let [r, g, b] = PATCHES[patch_at(x, y, size)].0;
        [b, g, r, 255]
    })
}

/// An NV12 picture in normal memory, without row padding.
pub struct Nv12 {
    pub size: (u32, u32),
    pub data: Vec<u8>,
}

impl Nv12 {
    pub fn luma(&self, x: u32, y: u32) -> u8 {
        self.data[(y * self.size.0 + x) as usize]
    }

    /// Cb and Cr of the 2 by 2 block that holds this pixel.
    pub fn chroma(&self, x: u32, y: u32) -> [u8; 2] {
        let at = ((self.size.1 + y / 2) * self.size.0 + (x & !1)) as usize;
        [self.data[at], self.data[at + 1]]
    }

    /// Checks the average colour of the middle of each patch.
    pub fn check_patches(&self, tolerance: f64) {
        let (w, h) = self.size;
        let mut sums = [[0f64; 4]; PATCHES.len()];
        for y in 0..h {
            for x in 0..w {
                // Leave out a quarter at each edge, where codecs blur.
                let middle = |at: u32, side: u32| {
                    let part = at % side * 4 / side;
                    part == 1 || part == 2
                };
                if !middle(x, w / 4) || !middle(y, h / 2) {
                    continue;
                }
                let sum = &mut sums[patch_at(x, y, self.size)];
                let [cb, cr] = self.chroma(x, y);
                for (total, value) in sum.iter_mut().zip([self.luma(x, y), cb, cr, 1]) {
                    *total += f64::from(value);
                }
            }
        }
        for ((rgb, expected), sum) in PATCHES.iter().zip(sums) {
            for part in 0..3 {
                let got = sum[part] / sum[3];
                let off = (got - f64::from(expected[part])).abs();
                assert!(
                    off <= tolerance,
                    "{rgb:?}: {got} is not {expected:?}[{part}]"
                );
            }
        }
    }
}
