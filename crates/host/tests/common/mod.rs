//! Made-up desktop images and a look at the result. Only tests copy pictures to normal memory.

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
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

pub fn device(kind: D3D_DRIVER_TYPE) -> ID3D11Device {
    let mut device = None;
    // SAFETY: valid out pointer, checked below.
    unsafe {
        D3D11CreateDevice(
            None,
            kind,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .unwrap();
    }
    device.unwrap()
}

/// Microsoft's graphics card in software, which every Windows has.
pub fn software_device() -> ID3D11Device {
    device(D3D_DRIVER_TYPE_WARP)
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
    pub fn read(device: &ID3D11Device, texture: &ID3D11Texture2D) -> Self {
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
        Self { size, data }
    }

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
