//! A copy of everything that Windows plays, which goes on playing it.
//!
//! It is taken from the programs and not from the device. With some devices a copy from there
//! follows the volume and becomes loud when muted. Only the client's volume should count.

use std::mem::ManuallyDrop;
use std::os::windows::io::OwnedHandle;
use std::ptr::null_mut;
use std::slice;
use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_TIMEOUT, RPC_E_CHANGED_MODE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_E_RESOURCES_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{BLOB, COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{Error, HRESULT, IUnknown, Interface, Ref, Result, implement};
use wr_connect_protocol::sound::{CHANNELS, RATE};
use wr_connect_update::Outcome;
use wr_connect_winproc::{own, raw};

use crate::video::{Explain, explain, now_us};

/// `WAVE_FORMAT_IEEE_FLOAT`.
const FLOAT: u16 = 3;
/// How long Windows may take to open the copy.
const OPEN_LIMIT: Duration = Duration::from_secs(5);
/// How much Windows keeps while this thread is held up, in units of 100 ns: 200 ms.
const KEEPS: i64 = 2_000_000;

/// Tells the thread that waits in [`activate`].
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        // It fails only if nobody waits any more.
        let _ = self.0.send(());
        Ok(())
    }
}

/// What all programs play, except the process `without` and those it started.
fn activate(without: u32) -> Result<IAudioClient> {
    let mut what = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: without,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // Dropping it would free `what`, which is not Windows' to free.
    let words = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of_val(&what) as u32,
                        pBlobData: (&raw mut what).cast(),
                    },
                },
                ..Default::default()
            }),
        },
    });
    let (done, wait) = mpsc::channel();
    let done: IActivateAudioInterfaceCompletionHandler = Done(done).into();
    // SAFETY: `words` and `what` live until the end of this function. Windows copies them in the
    // call. The out pointers are valid, and the type matches the one that was asked for.
    unsafe {
        let started = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*words),
            &done,
        )?;
        if wait.recv_timeout(OPEN_LIMIT).is_err() {
            return Err(ERROR_TIMEOUT.to_hresult().into());
        }
        let (mut result, mut client): (_, Option<IUnknown>) = (HRESULT(0), None);
        started.GetActivateResult(&mut result, &mut client)?;
        result.ok()?;
        client.ok_or_else(Error::empty)?.cast()
    }
}

pub struct Loopback {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    /// Windows sets it when there is something to read.
    arrived: OwnedHandle,
}

impl Loopback {
    /// What all programs play, except the process `without` and those it started, because Windows
    /// wants one to leave out. It must stay on the thread that calls this.
    pub fn open(without: u32) -> Outcome<Self> {
        // Once for the thread, because each successful call would have to be undone by one more.
        thread_local! {
            // SAFETY: no arguments.
            static COM: HRESULT = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        }
        let com = COM.with(|com| *com);
        if com != RPC_E_CHANGED_MODE {
            com.ok().explain("Starting COM for sound")?;
        }
        Self::start(without).explain("Listening to what the PC plays")
    }

    fn start(without: u32) -> Result<Self> {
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
            let client: IAudioClient = activate(without)?;
            // Windows converts from whatever the programs play, surround sound included.
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK
                    | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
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
                client,
                capture,
                arrived,
            })
        }
    }

    /// Waits up to `limit` for sound and gives all there is to `take`, with the time when it was
    /// played on the clock of [`now_us`]. Nothing comes while nothing plays. After an error it
    /// has to be opened again. It has a text only if that is not simply because the device or its
    /// format changed.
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
        // SAFETY: no arguments. If the sound service is gone, there is nothing to stop.
        let _ = unsafe { self.client.Stop() };
    }
}
