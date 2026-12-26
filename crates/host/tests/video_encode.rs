//! Microsoft's software encoder on any Windows, and real encoders, which are run by hand:
//! `cargo test --release -p wr-connect-host --test video_encode -- --ignored --nocapture --test-threads 1`
#![cfg(windows)]

mod common;
#[path = "common/decoder.rs"]
mod decoder;

use common::{desktop, patches};
use decoder::Decoder;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264DecoderMFT, CLSID_MSH264EncoderMFT, MFNominalRange_16_235,
    MFVideoTransferMatrix_BT709,
};
use wr_connect_host::roles::agent::screen::use_real_pixels;
use wr_connect_host::video::capture::{Capture, Image};
use wr_connect_host::video::convert::{Converter, MAX_SIZE, output_size};
use wr_connect_host::video::encode::{Encoded, Encoder, MediaFoundation};
use wr_connect_host::video::h264::units;
use wr_connect_host::video::media::Media;
use wr_connect_host::video::now_us;

const SIZE: (u32, u32) = (1920, 1080);
const SIZES: [(u32, u32); 3] = [SIZE, (1280, 720), (2560, 1600)];
/// Longer than any encoder should need for one frame.
const LONG: Duration = Duration::from_millis(500);

fn encoder(hardware: bool) -> MediaFoundation {
    if hardware {
        MediaFoundation::new()
    } else {
        MediaFoundation::software()
    }
}

/// A desktop-like picture with fine detail that scrolls sideways.
fn moving(device: &ID3D11Device, count: u32) -> Vec<Image> {
    (0..count)
        .map(|step| {
            desktop(device, SIZE, DXGI_FORMAT_B8G8R8A8_UNORM, |x, y| {
                let x = x + step * 8;
                let text = (x / 3 * 7 + y / 4 * 13) % 11 < 4 && y % 24 < 16;
                let shade = if text { 20 } else { 235 };
                [shade, shade, (x / 8 % 256) as u8, 255]
            })
        })
        .collect()
}

fn one(encoder: &mut dyn Encoder, converter: &mut Converter, image: &Image) -> Encoded {
    let captured = now_us();
    let nv12 = converter.convert(image, MAX_SIZE).unwrap();
    encoder.submit(&nv12, captured).unwrap();
    let frame = encoder.receive(LONG).unwrap().expect("a frame at once");
    assert_eq!(frame.captured_us, captured);
    frame
}

/// The number of the first block of each slice, which is the first number in it.
fn slice_starts(frame: &[u8]) -> Vec<u32> {
    units(frame)
        .filter(|unit| matches!(unit[0] & 0x1f, 1 | 5) && unit.len() > 4)
        .map(|unit| {
            let bits = u32::from_be_bytes([unit[1], unit[2], unit[3], unit[4]]);
            (bits >> (31 - 2 * bits.leading_zeros())) - 1
        })
        .collect()
}

fn check_stream(device: &ID3D11Device, hardware: bool, sizes: &[(u32, u32)]) {
    let mut encoder = encoder(hardware);
    let mut converter = Converter::new();
    for &size in sizes {
        let image = patches(device, size);
        let sent = output_size(size, MAX_SIZE);
        let mut decoder = Decoder::new(sent);
        for number in 0..40 {
            if number == 20 {
                encoder.request_keyframe();
            }
            let frame = one(&mut encoder, &mut converter, &image);
            if number < 2 {
                println!(
                    "{size:?}, frame {number}: slices start at blocks {:?}; {}",
                    slice_starts(&frame.data),
                    encoder.describe()
                );
                assert!(!hardware || !encoder.describe().contains("Microsoft"));
            }
            let kinds: Vec<u8> = units(&frame.data).map(|unit| unit[0] & 0x1f).collect();
            // First, on request, and never otherwise.
            let expected = number == 0 || number == 20;
            assert_eq!(frame.keyframe, expected, "{number}: {kinds:?}");
            assert_eq!(kinds.contains(&5), expected);
            assert_eq!(kinds.contains(&7) && kinds.contains(&8), expected);
            // No padding.
            assert!(!kinds.contains(&12), "{number}: {kinds:?}");
            // Each picture comes out as soon as its frame goes in.
            let pictures = decoder.decode(&frame);
            assert_eq!(pictures.len(), 1, "{number}");
            if number % 20 == 19 {
                pictures[0].check_patches(2.0);
            }
        }
        assert_eq!(
            decoder.colours,
            Some((
                MFVideoTransferMatrix_BT709.0 as u32,
                MFNominalRange_16_235.0 as u32
            )),
            "the stream must say that it is BT.709 limited range"
        );
    }
}

#[test]
#[ignore = "needs a graphics card with a hardware encoder"]
fn hardware_stream_is_right() {
    check_stream(&common::real_device(), true, &SIZES);
}

#[test]
#[ignore = "needs a graphics card and Media Foundation"]
fn software_stream_is_right() {
    check_stream(&common::real_device(), false, &SIZES);
}

/// False, with a message, on a Windows without Microsoft's encoder or decoder.
fn has_media_foundation() -> bool {
    let found = Media::get().and_then(|media| {
        media.microsoft(&CLSID_MSH264EncoderMFT)?;
        media.microsoft(&CLSID_MSH264DecoderMFT)
    });
    if let Err(why) = &found {
        eprintln!("SKIPPED: this test needs Media Foundation. {why}");
    }
    found.is_ok()
}

#[test]
fn software_stream_is_right_without_a_graphics_card() {
    if has_media_foundation() {
        check_stream(&common::software_device(), false, &[(640, 360), (320, 240)]);
    }
}

#[test]
fn a_card_without_an_encoder_uses_the_software_one() {
    if !has_media_foundation() {
        return;
    }
    let device = common::software_device();
    let mut encoder = encoder(true);
    let image = patches(&device, (640, 360));
    let frame = one(&mut encoder, &mut Converter::new(), &image);
    assert!(frame.keyframe);
    println!("{}", encoder.describe());
    let text = encoder.describe();
    assert!(text.starts_with("Microsoft's software encoder"));
    assert!(text.contains("; the hardware encoder is not used: "));
}

/// The whole path at once. The video is thrown away without being looked at.
#[test]
#[ignore = "needs a monitor and a hardware encoder; captures the real screen, in memory only"]
fn real_screen_goes_through() {
    use_real_pixels();
    let mut capture = Capture::new();
    let mut converter = Converter::new();
    let mut encoder = encoder(true);
    let (mut frames, mut keyframes, mut slowest) = (0, 0, 0);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        let Some(image) = capture.next(Duration::from_millis(50)).image else {
            assert_eq!(capture.problem(), None);
            continue;
        };
        let nv12 = converter.convert(&image, MAX_SIZE).unwrap();
        encoder.submit(&nv12, image.captured_us).unwrap();
        while let Some(frame) = encoder.receive(LONG).unwrap() {
            assert_eq!(frame.captured_us, image.captured_us);
            frames += 1;
            keyframes += u32::from(frame.keyframe);
            // Starting the encoder holds up the first few.
            if frames > 10 {
                slowest = slowest.max(now_us() - frame.captured_us);
            }
        }
    }
    println!("{frames} frames; slowest from screen to encoded: {slowest} us");
    assert!(frames >= 1);
    assert_eq!(keyframes, 1);
}

/// Blocks that change in every picture: many bits if there are many to spend, few if not.
fn flickering(device: &ID3D11Device, count: u32) -> Vec<Image> {
    (0..count)
        .map(|step| {
            desktop(device, SIZE, DXGI_FORMAT_B8G8R8A8_UNORM, |x, y| {
                let mix = (x / 8 + step * 977).wrapping_mul(2_654_435_761) % 65_521;
                let mix = mix.wrapping_mul(y / 8 * 40_503 + 7) >> 7;
                let shade = (100 + mix % 60) as u8;
                [shade, shade, shade, 255]
            })
        })
        .collect()
}

fn bitrate_changes(hardware: bool) {
    let device = common::real_device();
    let images = flickering(&device, 24);
    let mut encoder = encoder(hardware);
    let mut converter = Converter::new();
    let mut number = 0;
    let mut measure = |encoder: &mut dyn Encoder| {
        let mut bytes = 0;
        for frame in 0..120 {
            let image = &images[number % images.len()];
            number += 1;
            std::thread::sleep(Duration::from_millis(12));
            let frame_bytes = one(encoder, &mut converter, image).data.len();
            // The first half second is the change itself.
            bytes += if frame < 30 { 0 } else { frame_bytes };
        }
        bytes as f64 * 8.0 * 60.0 / 90.0 / 1e6
    };
    let start = measure(&mut encoder);
    encoder.set_bitrate(4_000_000);
    let low = measure(&mut encoder);
    encoder.set_bitrate(30_000_000);
    let high = measure(&mut encoder);
    println!("asked for 15, 4 and 30 Mbps; got {start:.1}, {low:.1} and {high:.1}");
    assert!(low < start && start < high, "{}", encoder.describe());
    assert!(low < 8.0 && high > 15.0);
}

#[test]
#[ignore = "needs a graphics card with a hardware encoder"]
fn hardware_bitrate_changes_while_running() {
    bitrate_changes(true);
}

#[test]
#[ignore = "needs a graphics card and Media Foundation"]
fn software_bitrate_changes_while_running() {
    bitrate_changes(false);
}

/// Conversion and encoding of moving 1080p pictures: first as fast as possible, then at 60 per
/// second. About 12 seconds for both encoders.
#[test]
#[ignore = "a benchmark; needs a graphics card"]
fn benchmark() {
    const FRAMES: u32 = 120;
    let device = common::real_device();
    let images = moving(&device, 24);
    for hardware in [true, false] {
        let mut encoder = encoder(hardware);
        let mut converter = Converter::new();
        // Starting up is not part of the numbers.
        one(&mut encoder, &mut converter, &images[0]);
        println!("{}", encoder.describe());
        for gap in [Duration::ZERO, Duration::from_secs(1) / 60] {
            let frames = if hardware && gap.is_zero() {
                600
            } else {
                FRAMES
            };
            let start = Instant::now();
            let mut done = Vec::new();
            let mut whole = Vec::new();
            for number in 0..frames {
                let due = start + gap * number;
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                let image = &images[number as usize % images.len()];
                let before = now_us();
                let nv12 = converter.convert(image, MAX_SIZE).unwrap();
                encoder.submit(&nv12, before).unwrap();
                // As fast as possible, the next picture goes in while this one is encoded.
                let wait = if gap.is_zero() { Duration::ZERO } else { LONG };
                while let Some(frame) = encoder.receive(wait).unwrap() {
                    whole.push((now_us() - frame.captured_us) as f64 / 1000.0);
                    done.push(frame);
                }
            }
            while let Some(frame) = encoder.receive(LONG).unwrap() {
                whole.push((now_us() - frame.captured_us) as f64 / 1000.0);
                done.push(frame);
            }
            let seconds = start.elapsed().as_secs_f64();
            assert_eq!(done.len(), frames as usize);
            let bytes: usize = done.iter().map(|f| f.data.len()).sum();
            let mut encode: Vec<f64> = done
                .iter()
                .map(|f| f.encode_time.as_secs_f64() * 1000.0)
                .collect();
            println!(
                "  {}: {:.0} fps, encode p50 {:.1} ms, p95 {:.1} ms; with conversion p50 {:.1} \
                 ms, p95 {:.1} ms; {:.1} Mbit per 60 frames",
                if gap.is_zero() { "flat out" } else { "at 60" },
                f64::from(frames) / seconds,
                percentile(&mut encode, 50),
                percentile(&mut encode, 95),
                percentile(&mut whole, 50),
                percentile(&mut whole, 95),
                bytes as f64 * 8.0 * 60.0 / f64::from(frames) / 1e6
            );
        }
    }
}

fn percentile(values: &mut [f64], percent: usize) -> f64 {
    values.sort_by(f64::total_cmp);
    values[(values.len() - 1) * percent / 100]
}
