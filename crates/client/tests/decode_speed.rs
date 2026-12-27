//! How long decoding takes on the processor and on the graphics hardware, for 1080p with frames
//! that come at 60 a second, because hardware slows down when it has little to do. It needs
//! `ffmpeg` with libx264 on PATH.
//!
//! `cargo test --release -p wr-connect-client --test decode_speed -- --ignored --nocapture`

use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use wr_connect_client::decode::{Decoder, FfmpegDecoder};
use wr_connect_client::picture::Picture;
use wr_connect_client::window::slot;

/// How much processor time this program has used.
#[cfg(windows)]
fn processor_time() -> Duration {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let mut times = [FILETIME::default(); 4];
    let [created, ended, kernel, user] = &mut times;
    // SAFETY: the handle is always valid, and each time has room.
    unsafe { GetProcessTimes(GetCurrentProcess(), created, ended, kernel, user) }.unwrap();
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) + u64::from(t.dwLowDateTime);
    Duration::from_nanos(100 * (ticks(times[2]) + ticks(times[3])))
}

#[cfg(not(windows))]
fn processor_time() -> Duration {
    Duration::ZERO
}

fn measure(name: &str, frames: &[&[u8]], every: Duration) {
    let mut decoder = match name {
        "software" => FfmpegDecoder::software().unwrap(),
        _ => FfmpegDecoder::hardware().unwrap(),
    };
    let (mut pictures, _window) = slot(|| true);
    let used = processor_time();
    let start = Instant::now();
    let mut times = Vec::new();
    for (index, frame) in frames.iter().enumerate() {
        let due = start + every * index as u32;
        thread::sleep(due.saturating_duration_since(Instant::now()));
        let start = Instant::now();
        let picture: Picture = decoder.decode(frame).unwrap();
        // The window's copy, which costs the same for both.
        pictures.send(&picture);
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let used = (processor_time() - used).as_secs_f64() / start.elapsed().as_secs_f64();
    let first = times[0];
    times.sort_by(f64::total_cmp);
    let at = |part: usize| times[(times.len() - 1) * part / 100];
    println!(
        "{name}, a frame every {:.1} ms: p50 {:.2} ms, p99 {:.2} ms, longest {:.2} ms, first \
         {first:.2} ms, {:.0}% of one processor core",
        every.as_secs_f64() * 1000.0,
        at(50),
        at(99),
        at(100),
        used * 100.0
    );
}

#[test]
#[ignore = "a benchmark"]
fn time_1080p60() {
    let name = format!("wr-connect-decode-{}.bin", std::process::id());
    let path = std::env::temp_dir().join(name);
    let made = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("testsrc2=s=1920x1080:r=60,noise=alls=6:allf=t,format=yuv420p")
        .args(["-t", "10", "-c:v", "libx264", "-preset", "veryfast"])
        .args(["-tune", "zerolatency", "-b:v", "20M", "-maxrate", "20M"])
        .args(["-bufsize", "2M", "-g", "600", "-x264-params"])
        .arg("aud=1:cabac=1:sliced-threads=0:slices=4")
        .args(["-f", "h264"])
        .arg(&path)
        .status();
    let video = std::fs::read(&path);
    let _ = std::fs::remove_file(&path);
    assert!(made.expect("ffmpeg is not on PATH").success());
    let video = video.unwrap();

    // Each frame starts with an access unit delimiter.
    let mut starts: Vec<usize> = (0..video.len())
        .filter(|&at| video[at..].starts_with(&[0, 0, 0, 1, 9]))
        .collect();
    starts.push(video.len());
    let frames: Vec<&[u8]> = starts.windows(2).map(|e| &video[e[0]..e[1]]).collect();
    assert_eq!(frames.len(), 600);
    // The second round shows whether the first was luck.
    for every in [16_667, 16_667, 0].map(Duration::from_micros) {
        for name in ["software", "hardware"] {
            measure(name, &frames, every);
        }
    }
}
