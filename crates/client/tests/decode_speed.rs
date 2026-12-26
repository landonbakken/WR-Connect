//! How long decoding takes for 10 seconds of 1080p60. It needs `ffmpeg` with libx264 on PATH.
//!
//! `cargo test --release -p wr-connect-client --test decode_speed -- --ignored --nocapture`

use std::process::Command;
use std::time::Instant;
use wr_connect_client::decode::{Decoder, SoftwareDecoder};

#[test]
#[ignore = "a benchmark"]
fn time_1080p60() {
    for slices in [1, 4] {
        let name = format!("wr-connect-decode-{}-{slices}.bin", std::process::id());
        let path = std::env::temp_dir().join(name);
        let made = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg("testsrc2=s=1920x1080:r=60,noise=alls=6:allf=t,format=yuv420p")
            .args(["-t", "10", "-c:v", "libx264", "-preset", "veryfast"])
            .args(["-tune", "zerolatency", "-b:v", "20M", "-maxrate", "20M"])
            .args(["-bufsize", "2M", "-g", "600", "-x264-params"])
            .arg(format!("aud=1:cabac=1:sliced-threads=0:slices={slices}"))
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
        let mut decoder = SoftwareDecoder::new().unwrap();
        let mut times: Vec<f64> = starts
            .windows(2)
            .map(|ends| {
                let start = Instant::now();
                decoder.decode(&video[ends[0]..ends[1]]).unwrap();
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        assert_eq!(times.len(), 600);
        times.sort_by(f64::total_cmp);
        println!(
            "{slices} slices, {:.1} Mbit/s: p50 {:.2} ms, p95 {:.2} ms, longest {:.2} ms",
            video.len() as f64 * 8.0 / 10e6,
            times[300],
            times[570],
            times[599]
        );
    }
}
