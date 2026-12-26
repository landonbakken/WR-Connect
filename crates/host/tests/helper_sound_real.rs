//! What the real sound device plays. Only by hand, because it is heard:
//! `cargo test -p wr-connect-host --test helper_sound_real -- --ignored --nocapture`
#![cfg(windows)]

use std::f32::consts::TAU;
use std::sync::mpsc;
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, IAudioClient, IAudioRenderClient,
    IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use wr_connect_host::link::messages::{HelperToMain, MainToHelper};
use wr_connect_host::roles::helper::pulse::Pulse;
use wr_connect_host::roles::helper::sound;
use wr_connect_host::video::now_us;
use wr_connect_protocol::sound::FULL_KBPS;
use wr_connect_sound::Decoder;

const PITCH: f32 = 1000.0;

/// Plays one second of a quiet tone at 44.1 kHz, so that Windows has to convert. Returns when it
/// began, on the clock of `now_us`.
fn play_tone() -> u64 {
    let format = WAVEFORMATEX {
        wFormatTag: 3,
        nChannels: 2,
        nSamplesPerSec: 44_100,
        nAvgBytesPerSec: 44_100 * 8,
        nBlockAlign: 8,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    // SAFETY: valid pointers, and the buffer has room for as many samples as were asked for.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).unwrap();
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).unwrap();
        let mix = client.GetMixFormat().unwrap();
        println!(
            "the device: {} Hz, {} channels",
            { (*mix).nSamplesPerSec },
            { (*mix).nChannels }
        );
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                10_000_000,
                0,
                &format,
                None,
            )
            .unwrap();
        let count = client.GetBufferSize().unwrap();
        let render: IAudioRenderClient = client.GetService().unwrap();
        let data = render.GetBuffer(count).unwrap().cast::<f32>();
        for index in 0..count as usize {
            let value = (index as f32 / 44_100.0 * PITCH * TAU).sin() * 0.02;
            data.add(index * 2).write(value);
            data.add(index * 2 + 1).write(value);
        }
        render.ReleaseBuffer(count, 0).unwrap();
        let began = now_us();
        client.Start().unwrap();
        sleep(Duration::from_millis(u64::from(count) * 1000 / 44_100));
        client.Stop().unwrap();
        began
    }
}

#[test]
#[ignore = "plays a quiet tone for a second, and needs a sound device and that nothing else plays"]
fn a_tone_is_captured() {
    let (orders, for_sound) = mpsc::channel();
    let (tell, told) = mpsc::channel();
    let work = spawn(move || {
        let tell = move |message| {
            let _ = tell.send((now_us(), message));
        };
        sound::run(for_sound, tell, Pulse::default());
    });
    let sound_kbps = FULL_KBPS;
    orders.send(MainToHelper::Begin { sound_kbps }).unwrap();
    sleep(Duration::from_millis(700));
    let began = spawn(play_tone).join().unwrap();
    sleep(Duration::from_millis(500));
    let ending = Instant::now();
    drop(orders);
    work.join().unwrap();
    println!("ended after {:?}", ending.elapsed());

    let mut decoder = Decoder::new().unwrap();
    let (mut samples, mut silent, mut last) = (Vec::new(), 0, None);
    let (mut first, mut latest) = (None, 0);
    for (at_us, message) in told {
        let packet = match message {
            HelperToMain::Sound(packet) => packet,
            HelperToMain::Problem(why) => panic!("{why}"),
            HelperToMain::Alive => continue,
        };
        let Some(data) = packet.data else {
            silent += 1;
            continue;
        };
        assert!(last.is_none_or(|last| packet.number == last + 1));
        last = Some(packet.number);
        first.get_or_insert(packet.captured_us);
        latest = latest.max(at_us - packet.captured_us);
        samples.extend(decoder.decode(Some(&data)).unwrap());
    }
    let first = first.expect("nothing was heard");
    println!(
        "{} ms of sound, {silent} times silence, the first {} ms after the start, each at most {} ms \
         after it was played",
        samples.len() / 96,
        (first as i64 - began as i64) / 1000,
        latest / 1000
    );
    // How often it goes up through zero in the middle tells the pitch.
    let left: Vec<f32> = samples.iter().step_by(2).copied().collect();
    let middle = &left[left.len() / 4..left.len() * 3 / 4];
    let ups = middle.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0);
    let pitch = ups.count() as f32 * 48_000.0 / middle.len() as f32;
    let loudest = middle.iter().fold(0.0_f32, |most, v| most.max(v.abs()));
    println!("{pitch:.0} Hz, at most {loudest:.3}");
    assert!((pitch - PITCH).abs() < 10.0);
    assert!(silent >= 3);
}
