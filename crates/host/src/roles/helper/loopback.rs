//! A copy of everything that Windows plays on the default device, which goes on playing it.
//!
//! Windows takes the copy before the device's volume and mute, unless a program asks for the
//! opposite. So the client hears the host even while its speakers are muted.

use std::os::windows::io::OwnedHandle;
use std::ptr::null_mut;
use std::slice;
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_NOT_FOUND, RPC_E_CHANGED_MODE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_E_RESOURCES_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient,
    IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole,
    eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Error, HRESULT, Result};
use wr_connect_protocol::sound::{CHANNELS, RATE};
use wr_connect_update::Outcome;
use wr_connect_winproc::{own, raw};

use crate::video::{Explain, explain, now_us};

/// `WAVE_FORMAT_IEEE_FLOAT`.
const FLOAT: u16 = 3;
/// How much the device keeps while this thread is held up, in units of 100 ns: 200 ms.
const KEEPS: i64 = 2_000_000;

pub struct Devices(IMMDeviceEnumerator);

impl Devices {
    /// Everything here must stay on the thread that calls this.
    pub fn new() -> Outcome<Self> {
        // Once for the thread, because each successful call would have to be undone by one more.
        thread_local! {
            // SAFETY: no arguments.
            static COM: HRESULT = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        }
        let com = COM.with(|com| *com);
        if com != RPC_E_CHANGED_MODE {
            com.ok().explain("Starting COM for sound")?;
        }
        // SAFETY: COM is started, and the type matches the class.
        let devices = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) };
        devices.explain("Looking for sound devices").map(Self)
    }

    /// Makes `open` the default device, if it is not already. Without any device it is `None`, and
    /// that is no error.
    pub fn follow(&self, open: &mut Option<Loopback>) -> Outcome<()> {
        // The role that ordinary programs play on.
        // SAFETY: no pointers.
        let device = match unsafe { self.0.GetDefaultAudioEndpoint(eRender, eConsole) } {
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => {
                *open = None;
                return Ok(());
            }
            device => device.explain("Looking for the default sound device")?,
        };
        let id = id(&device).explain("Asking for the name of the sound device")?;
        if open.as_ref().is_some_and(|open| open.id == id) {
            return Ok(());
        }
        // First, so that a device that cannot be opened does not leave the last one.
        *open = None;
        *open = Some(Loopback::open(&device, id).explain("Listening to what the PC plays")?);
        Ok(())
    }
}

fn id(device: &IMMDevice) -> Result<Vec<u16>> {
    // SAFETY: the text is valid until it is freed here, and is not used after that.
    unsafe {
        let id = device.GetId()?;
        let copy = id.as_wide().to_vec();
        CoTaskMemFree(Some(id.0.cast_const().cast()));
        Ok(copy)
    }
}

pub struct Loopback {
    id: Vec<u16>,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    /// Windows sets it when there is something to read.
    arrived: OwnedHandle,
}

impl Loopback {
    fn open(device: &IMMDevice, id: Vec<u16>) -> Result<Self> {
        let block = (CHANNELS * size_of::<f32>()) as u16;
        let format = WAVEFORMATEX {
            wFormatTag: FLOAT,
            nChannels: CHANNELS as u16,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * u32::from(block),
            nBlockAlign: block,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        // SAFETY: the format is valid during the call, and the event lives as long as the client,
        // which is dropped first.
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            // Windows converts from whatever the device plays, surround sound included.
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK
                    | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                KEEPS,
                0,
                &format,
                None,
            )?;
            let arrived = own(CreateEventW(None, false, false, None)?);
            client.SetEventHandle(raw(&arrived))?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self {
                id,
                client,
                capture,
                arrived,
            })
        }
    }

    /// Waits up to `limit` for sound and gives all there is to `take`, with the time when it was
    /// played on the clock of [`now_us`]. Nothing comes while nothing plays. After an error the
    /// device has to be opened again. It has a text only if that is not simply because the device or
    /// its format changed.
    pub fn read(
        &self,
        limit: Duration,
        take: impl FnMut(&[f32], u64),
    ) -> std::result::Result<(), Option<String>> {
        // SAFETY: the event is open.
        unsafe { WaitForSingleObject(raw(&self.arrived), limit.as_millis() as u32) };
        self.read_all(take).map_err(|e: Error| {
            let changed = [
                AUDCLNT_E_DEVICE_INVALIDATED,
                AUDCLNT_E_RESOURCES_INVALIDATED,
                AUDCLNT_E_SERVICE_NOT_RUNNING,
            ];
            (!changed.contains(&e.code())).then(|| explain("Reading what the PC plays", &e))
        })
    }

    fn read_all(&self, mut take: impl FnMut(&[f32], u64)) -> Result<()> {
        // SAFETY: valid out pointers. The buffer holds this many samples of the format from `open`,
        // until it is released.
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut count, mut flags, mut time) = (null_mut(), 0, 0, 0);
                self.capture
                    .GetBuffer(&mut data, &mut count, &mut flags, None, Some(&mut time))?;
                let has = |flag: i32| flags & flag as u32 != 0;
                let length_us = u64::from(count) * 1_000_000 / u64::from(RATE);
                let at_us = match has(AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0) {
                    true => now_us().saturating_sub(length_us),
                    // It comes in units of 100 ns.
                    false => time / 10,
                };
                let values = count as usize * CHANNELS;
                if count == 0 || data.is_null() {
                } else if has(AUDCLNT_BUFFERFLAGS_SILENT.0) {
                    // What is in the buffer means nothing then.
                    take(&vec![0.0; values], at_us);
                } else {
                    take(slice::from_raw_parts(data.cast(), values), at_us);
                }
                self.capture.ReleaseBuffer(count)?;
            }
        }
        Ok(())
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        // SAFETY: no arguments. If the device is gone, there is nothing to stop.
        let _ = unsafe { self.client.Stop() };
    }
}
