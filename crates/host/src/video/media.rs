//! Media Foundation, the part of Windows with the video encoders. It is loaded when first used,
//! because the "N" editions of Windows come without it.

use super::{Explain, library};
use std::sync::OnceLock;
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage, CoTaskMemFree,
};
use windows::core::{BOOL, GUID, HRESULT, Interface, s};
use wr_connect_update::Outcome;

type Create<T> = unsafe extern "system" fn(*mut Option<T>) -> HRESULT;
type CreateSized<T> = unsafe extern "system" fn(u32, *mut Option<T>) -> HRESULT;
type CreateAttributes = unsafe extern "system" fn(*mut Option<IMFAttributes>, u32) -> HRESULT;
type CreateManager =
    unsafe extern "system" fn(*mut u32, *mut Option<IMFDXGIDeviceManager>) -> HRESULT;
type CreateSurfaceBuffer = unsafe extern "system" fn(
    *const GUID,
    *mut std::ffi::c_void,
    u32,
    BOOL,
    *mut Option<IMFMediaBuffer>,
) -> HRESULT;
type Enumerate = unsafe extern "system" fn(
    GUID,
    u32,
    *const MFT_REGISTER_TYPE_INFO,
    *const MFT_REGISTER_TYPE_INFO,
    *mut std::ffi::c_void,
    *mut *mut Option<IMFActivate>,
    *mut u32,
) -> HRESULT;

pub struct Media {
    create_type: Create<IMFMediaType>,
    create_sample: Create<IMFSample>,
    create_memory: CreateSized<IMFMediaBuffer>,
    create_attributes: CreateAttributes,
    create_manager: CreateManager,
    create_surface_buffer: CreateSurfaceBuffer,
    enumerate: Enumerate,
}

/// Turns the result of a function that creates something into that thing.
fn made<T>(what: &str, result: HRESULT, thing: Option<T>) -> Outcome<T> {
    result.ok().explain(what)?;
    thing.ok_or_else(|| format!("{what} gave nothing."))
}

impl Media {
    /// Starts Media Foundation once, for as long as the program runs. If that fails, the next call
    /// tries again.
    pub fn get() -> Outcome<&'static Self> {
        static MEDIA: OnceLock<Media> = OnceLock::new();
        if let Some(media) = MEDIA.get() {
            return Ok(media);
        }
        let media = Self::load().map_err(|why| {
            format!(
                "Video cannot be encoded, because Windows has no working Media Foundation. On an \
                 \"N\" edition of Windows, install the Media Feature Pack. ({why})"
            )
        })?;
        Ok(MEDIA.get_or_init(|| media))
    }

    fn load() -> Outcome<Self> {
        const DLL: &str = "mfplat.dll";
        // SAFETY: each type matches the documentation of the function with that name.
        unsafe {
            let start: unsafe extern "system" fn(u32, u32) -> HRESULT =
                library::function(DLL, s!("MFStartup"))?;
            // Lets any thread use COM, without a call on each of them.
            CoIncrementMTAUsage().explain("Starting COM")?;
            start(MF_VERSION, MFSTARTUP_LITE)
                .ok()
                .explain("Starting Media Foundation")?;
            Ok(Self {
                create_type: library::function(DLL, s!("MFCreateMediaType"))?,
                create_sample: library::function(DLL, s!("MFCreateSample"))?,
                create_memory: library::function(DLL, s!("MFCreateMemoryBuffer"))?,
                create_attributes: library::function(DLL, s!("MFCreateAttributes"))?,
                create_manager: library::function(DLL, s!("MFCreateDXGIDeviceManager"))?,
                create_surface_buffer: library::function(DLL, s!("MFCreateDXGISurfaceBuffer"))?,
                enumerate: library::function(DLL, s!("MFTEnum2"))?,
            })
        }
    }

    /// A video format of this kind, still without a size.
    pub fn video_type(&self, subtype: &GUID) -> Outcome<IMFMediaType> {
        let what = "Describing a video format";
        let mut new = None;
        // SAFETY: valid out pointer, then plain attribute writes.
        unsafe {
            let result = (self.create_type)(&mut new);
            let new = made(what, result, new)?;
            new.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .explain(what)?;
            new.SetGUID(&MF_MT_SUBTYPE, subtype).explain(what)?;
            Ok(new)
        }
    }

    pub fn sample(&self, buffer: &IMFMediaBuffer) -> Outcome<IMFSample> {
        let what = "Making room for video";
        let mut new = None;
        // SAFETY: valid out pointer.
        unsafe {
            let result = (self.create_sample)(&mut new);
            let new = made(what, result, new)?;
            new.AddBuffer(buffer).explain(what)?;
            Ok(new)
        }
    }

    /// An empty buffer in normal memory.
    pub fn memory(&self, size: u32) -> Outcome<IMFMediaBuffer> {
        let mut new = None;
        // SAFETY: valid out pointer.
        let result = unsafe { (self.create_memory)(size, &mut new) };
        made("Making room for video", result, new)
    }

    /// A buffer that is a texture. Nothing is copied.
    pub fn texture(&self, texture: &ID3D11Texture2D) -> Outcome<IMFMediaBuffer> {
        let what = "Sharing a picture with the encoder";
        let mut new = None;
        // SAFETY: a live texture and a valid out pointer. The length is the buffer's own.
        unsafe {
            let result = (self.create_surface_buffer)(
                &ID3D11Texture2D::IID,
                texture.as_raw(),
                0,
                false.into(),
                &mut new,
            );
            let new = made(what, result, new)?;
            let length = new
                .cast::<IMF2DBuffer>()
                .and_then(|b| b.GetContiguousLength())
                .explain(what)?;
            new.SetCurrentLength(length).explain(what)?;
            Ok(new)
        }
    }

    pub fn device_manager(&self, device: &ID3D11Device) -> Outcome<IMFDXGIDeviceManager> {
        let what = "Sharing the graphics card with the encoder";
        let (mut token, mut new) = (0, None);
        // SAFETY: valid out pointers. The token is the one just given.
        unsafe {
            let result = (self.create_manager)(&mut token, &mut new);
            let new = made(what, result, new)?;
            new.ResetDevice(device, token).explain(what)?;
            Ok(new)
        }
    }

    /// The hardware H.264 encoders of one graphics card, best first.
    pub fn hardware_encoders(&self, card: LUID) -> Outcome<Vec<IMFActivate>> {
        let what = "Looking for a hardware encoder";
        let info = |subtype| MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let (input, output) = (info(MFVideoFormat_NV12), info(MFVideoFormat_H264));
        let mut luid = [0u8; 8];
        luid[..4].copy_from_slice(&card.LowPart.to_ne_bytes());
        luid[4..].copy_from_slice(&card.HighPart.to_ne_bytes());
        let mut attributes = None;
        let mut list = std::ptr::null_mut();
        let mut count = 0;
        // SAFETY: Windows allocates the array. Each entry is moved out once, then it is freed.
        unsafe {
            let result = (self.create_attributes)(&mut attributes, 1);
            let attributes = made(what, result, attributes)?;
            attributes
                .SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid)
                .explain(what)?;
            (self.enumerate)(
                MFT_CATEGORY_VIDEO_ENCODER,
                (MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER).0 as u32,
                &input,
                &output,
                attributes.as_raw(),
                &mut list,
                &mut count,
            )
            .ok()
            .explain(what)?;
            if list.is_null() {
                return Ok(Vec::new());
            }
            let found = (0..count as usize)
                .filter_map(|i| std::ptr::read(list.add(i)))
                .collect();
            CoTaskMemFree(Some(list as *const _));
            Ok(found)
        }
    }

    /// One of Microsoft's own encoders or decoders.
    pub fn microsoft(&self, id: &GUID) -> Outcome<IMFTransform> {
        // SAFETY: a documented Windows component. COM was started with this object.
        unsafe { CoCreateInstance(id, None, CLSCTX_INPROC_SERVER) }
            .explain("Starting Microsoft's video software")
    }
}

/// Copies a sample's bytes into normal memory.
pub fn sample_bytes(sample: &IMFSample) -> Outcome<Vec<u8>> {
    let what = "Reading encoded video";
    // SAFETY: only the reported length is read, while the buffer is locked.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer().explain(what)?;
        let (mut from, mut length) = (std::ptr::null_mut(), 0);
        buffer
            .Lock(&mut from, None, Some(&mut length))
            .explain(what)?;
        let data = std::slice::from_raw_parts(from, length as usize).to_vec();
        buffer.Unlock().explain(what)?;
        Ok(data)
    }
}
