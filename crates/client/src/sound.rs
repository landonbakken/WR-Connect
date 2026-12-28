//! Plays the host's sound through SDL, on whatever this computer's default device is. SDL moves to
//! another one by itself when that changes, and converts to what the device wants.
//!
//! SDL asks for samples on a thread of its own, so neither the video nor the window holds it up.
//! Nothing that goes wrong here ends the session.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use sdl3::sys::audio::{
    SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, SDL_AUDIO_F32, SDL_AudioSpec, SDL_AudioStream,
    SDL_DestroyAudioStream, SDL_GetAudioPlaybackDevices, SDL_OpenAudioDeviceStream,
    SDL_PutAudioStreamData, SDL_ResumeAudioStreamDevice, SDL_SetAudioStreamFrequencyRatio,
    SDL_SetAudioStreamGain,
};
use sdl3::sys::stdinc::SDL_free;
use sdl3::{AudioSubsystem, Sdl};
use wr_connect_net::Sound;
use wr_connect_protocol::sound::{CHANNELS, PACKET_VALUES, Packet, RATE};

use crate::sound_buffer::Buffer;

/// How often to look whether there is a device, and to try again after a failure.
const LOOK_EVERY: Duration = Duration::from_secs(2);

/// Starts SDL's sound, which stops when the result is dropped. `None`, after saying why, if this
/// computer cannot play any. Must be called on the main thread.
pub fn start(sdl: &Sdl) -> Option<AudioSubsystem> {
    // Ask for 10 ms at a time. SDL's own choice can be twice as much, which only adds delay.
    sdl3::hint::set("SDL_AUDIO_DEVICE_SAMPLE_FRAMES", "480");
    sdl.audio()
        .inspect_err(|why| eprintln!("There will be no sound. Could not start it: {why}"))
        .ok()
}

/// Plays until the connection is over, at this volume in percent, or silently while it is `muted`.
/// SDL's sound must be started, and stay so.
pub fn play(mut sound: Sound, volume: u8, muted: &AtomicBool) {
    let mut now_at = None;
    let mut output: Option<Output> = None;
    let mut said = String::new();
    let mut look_at = Instant::now();
    // While nothing plays the host says so 10 times a second, so this also looks then.
    while let Some(packet) = sound.wait() {
        let now = Instant::now();
        if now >= look_at {
            look_at = now + LOOK_EVERY;
            let before = output.is_some();
            if let Err(why) = follow(&mut output) {
                // Once, because it is tried again and again.
                if why != said {
                    eprintln!("{why}");
                    said = why;
                }
            }
            if !before {
                now_at = None;
            }
        }
        // Only this program's own sound, not the volume in Windows' settings.
        let wanted = if muted.load(Ordering::Relaxed) {
            0
        } else {
            volume
        };
        if let Some(output) = &output
            && now_at != Some(wanted)
        {
            output.set_volume(wanted);
            now_at = Some(wanted);
        }
        if let Some(output) = &output {
            output.add(packet, now);
        }
    }
}

/// Opens the default device if there is one and it is not open. SDL would pretend to play when the
/// last one is gone.
fn follow(output: &mut Option<Output>) -> Result<(), String> {
    if !any_device() {
        *output = None;
        return Err(
            "This computer has nothing to play sound on. The host's sound starts when it \
                    has."
                .into(),
        );
    }
    if output.is_none() {
        *output = Some(Output::open().map_err(|why| {
            format!("The host's sound cannot be played now. It is tried again. {why}")
        })?);
    }
    Ok(())
}

fn any_device() -> bool {
    let mut count = 0;
    // SAFETY: a valid out pointer. The list is ours to free, and may be null.
    unsafe { SDL_free(SDL_GetAudioPlaybackDevices(&mut count).cast()) };
    count > 0
}

/// The open device.
struct Output {
    stream: *mut SDL_AudioStream,
    /// SDL's thread has a pointer to it for as long as the stream is there.
    buffer: Box<Mutex<Buffer>>,
}

impl Output {
    fn open() -> Result<Self, String> {
        let buffer = Box::new(Mutex::new(Buffer::new()?));
        let spec = SDL_AudioSpec {
            format: SDL_AUDIO_F32,
            channels: CHANNELS as i32,
            freq: RATE as i32,
        };
        let user_data = ptr::from_ref(&*buffer).cast_mut().cast();
        // SAFETY: any thread may do this. The buffer stays where it is until after the stream.
        let stream = unsafe {
            let device = SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK;
            SDL_OpenAudioDeviceStream(device, &spec, Some(fill), user_data)
        };
        if stream.is_null() {
            return Err(sdl3::get_error().to_string());
        }
        let output = Self { stream, buffer };
        // It starts paused.
        // SAFETY: the stream is alive.
        let started = unsafe { SDL_ResumeAudioStreamDevice(stream) };
        match started {
            true => Ok(output),
            false => Err(sdl3::get_error().to_string()),
        }
    }

    fn set_volume(&self, percent: u8) {
        // SAFETY: the stream is alive. It only fails without one.
        unsafe { SDL_SetAudioStreamGain(self.stream, f32::from(percent) / 100.0) };
    }

    fn add(&self, packet: Packet, now: Instant) {
        let mut buffer = self.buffer.lock().unwrap_or_else(PoisonError::into_inner);
        buffer.add(packet, now);
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: it is destroyed only here, and SDL's thread is done with the buffer after it.
        unsafe { SDL_DestroyAudioStream(self.stream) }
    }
}

/// SDL calls this on its own thread when the device needs `bytes` more.
unsafe extern "C" fn fill(
    user_data: *mut c_void,
    stream: *mut SDL_AudioStream,
    bytes: i32,
    _: i32,
) {
    // SAFETY: `Output` gave this pointer, and keeps the buffer for longer than the stream.
    let buffer = unsafe { &*user_data.cast::<Mutex<Buffer>>() };
    let mut buffer = buffer.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    let mut left = usize::try_from(bytes).unwrap_or(0) / size_of::<f32>();
    let mut samples = [0.0f32; PACKET_VALUES];
    while left > 0 {
        let samples = &mut samples[..left.min(PACKET_VALUES)];
        buffer.take(samples, now);
        left -= samples.len();
        // If it fails there is no memory left, and it is silent.
        // SAFETY: the stream is alive during the call, and SDL copies the samples.
        unsafe {
            SDL_PutAudioStreamData(stream, samples.as_ptr().cast(), size_of_val(samples) as i32)
        };
    }
    // SAFETY: the stream is alive during the call.
    unsafe { SDL_SetAudioStreamFrequencyRatio(stream, buffer.speed() as f32) };
}
