//! Measures the time from giving a frame to the host's network code until its picture is handed to
//! the window, over 127.0.0.1. It needs `ffmpeg` with libx264 on PATH.
//!
//! `cargo test --release -p wr-connect-client --test delay -- --ignored --nocapture`

use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use wr_connect_client::connect::connect;
use wr_connect_client::decode::FfmpegDecoder;
use wr_connect_client::session::decode_frames;
use wr_connect_client::stats::Stats;
use wr_connect_client::window::{OwnedPicture, slot};
use wr_connect_net::{Host, HostEvent};
use wr_connect_protocol::handshake::Request;

mod common;
use common::{ANY, clip, frame, key, split};

/// Sends the frames at 60 a second and prints the times.
fn measure(name: &str, frames: &[Vec<u8>], keyframe_every: usize) {
    let (host, mut events) = Host::listen(ANY, key()).unwrap();
    let connected = connect(&[host.address()], &key(), Request::Check).unwrap();
    let (client, video) = (connected.client, connected.video);
    let start = Instant::now();
    let stats = Stats::new(start);
    let (tell, handed) = mpsc::channel();
    let (pictures, mut window) = slot(move || tell.send(Instant::now()).is_ok());
    let mut times = thread::scope(|scope| {
        let decoder = FfmpegDecoder::software().unwrap();
        let stats = &stats;
        scope.spawn(move || decode_frames(video, decoder, pictures, stats));
        while !matches!(events.wait().unwrap(), HostEvent::Connected) {}
        let mut held = OwnedPicture::default();
        let mut times = Vec::new();
        for (index, data) in frames.iter().enumerate() {
            let due = start + Duration::from_secs(1) * index as u32 / 60;
            thread::sleep(due.saturating_duration_since(Instant::now()));
            let sent = Instant::now();
            let captured = (sent - start).as_micros() as u64;
            let keyframe = index % keyframe_every == 0;
            host.send_frame(frame(index as u32, keyframe, captured, data));
            let done = handed.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(window.take(&mut held));
            times.push((done - sent).as_secs_f64() * 1000.0);
            while !matches!(events.wait().unwrap(), HostEvent::FrameSent { .. }) {}
        }
        stats.round_trip(client.round_trip());
        drop(client);
        times
    });
    times.sort_by(f64::total_cmp);
    let at = |part: usize| times[(times.len() - 1) * part / 100];
    println!(
        "{name}: p50 {:.2} ms, p99 {:.2} ms, longest {:.2} ms\n  the client's own report: {}",
        at(50),
        at(99),
        at(100),
        stats.report(Instant::now(), frames.len() as u64)
    );
}

#[test]
#[ignore = "a benchmark"]
fn from_sent_to_the_window() {
    let small: Vec<_> = clip().into_iter().cycle().take(300).collect();
    measure("320x180", &small, 6);

    let name = format!("wr-connect-delay-{}.h264", std::process::id());
    let path = std::env::temp_dir().join(name);
    let made = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("testsrc2=s=1920x1080:r=60,noise=alls=6:allf=t,format=yuv420p")
        .args(["-t", "5", "-c:v", "libx264", "-preset", "veryfast"])
        .args(["-tune", "zerolatency", "-b:v", "14M", "-maxrate", "14M"])
        .args(["-bufsize", "2M", "-g", "600", "-x264-params"])
        .arg("aud=1:sliced-threads=0:slices=4")
        .args(["-f", "h264"])
        .arg(&path)
        .status();
    let video = std::fs::read(&path);
    let _ = std::fs::remove_file(&path);
    assert!(made.expect("ffmpeg is not on PATH").success());
    measure("1920x1080 at 14 Mbps", &split(&video.unwrap()), 600);
}
