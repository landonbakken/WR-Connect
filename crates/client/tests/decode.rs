//! The FFmpeg decoder with good, damaged and unsuitable video.
//!
//! `decode_clip.bin` is H.264 made with FFmpeg and libx264 from generated pictures only: flat
//! colors (`color`, or four quarters drawn with `geq`) and `testsrc2`. Each frame starts with an
//! access unit delimiter, which `clip` splits at, and has four slices unless said otherwise. It is
//! the output of several runs of this, joined, with sizes, formats and tags changed for each part:
//!
//! `ffmpeg -f lavfi -i <source> -c:v libx264 -preset slow -tune zerolatency -bf 0 -crf 20
//! -x264-params
//! sliced-threads=0:slices=4:aud=1:colorprim=bt709:transfer=bt709:colormatrix=bt709:range=tv
//! -bsf:v filter_units=remove_types=6 -f h264 out.bin`
//!
//! (`-crf 30` for the gray and one-slice frames; `keyint=6:min-keyint=6:scenecut=0` for the main
//! part; `-bf 2` without `-tune` for the reordering frame.)

use wr_connect_client::decode::{Decoder, Fallback, FfmpegDecoder};
use wr_connect_client::picture::Picture;

/// 320x180, keyframes at 0 and 6: red and green above blue and white, with a moving test pattern
/// (128x64) in the middle.
const MAIN: std::ops::Range<usize> = 0..12;

fn split_before(data: &[u8], starts: impl Fn(&[u8]) -> bool) -> Vec<Vec<u8>> {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    for at in 0..data.len() {
        if at == 0 || starts(&data[at..]) {
            parts.push(Vec::new());
        }
        parts.last_mut().unwrap().push(data[at]);
    }
    parts
}

fn clip() -> Vec<Vec<u8>> {
    let frames = split_before(include_bytes!("decode_clip.bin"), |rest| {
        rest.starts_with(&[0, 0, 0, 1, 9])
    });
    assert_eq!(frames.len(), 25);
    frames
}

fn decoder() -> FfmpegDecoder {
    FfmpegDecoder::software().unwrap()
}

/// The size and every visible pixel.
fn pixels(picture: &Picture) -> (u32, u32, Vec<u8>) {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let mut all = Vec::new();
    for (plane, stride, width, height) in [
        (picture.y, picture.y_stride, width, height),
        (picture.u, picture.uv_stride, width / 2, height / 2),
        (picture.v, picture.uv_stride, width / 2, height / 2),
    ] {
        assert_eq!(plane.len(), stride * height);
        for row in plane.chunks(stride) {
            all.extend_from_slice(&row[..width]);
        }
    }
    (picture.width, picture.height, all)
}

/// What each frame of the main part looks like when nothing is damaged.
fn good_pictures(clip: &[Vec<u8>]) -> Vec<(u32, u32, Vec<u8>)> {
    let mut decoder = decoder();
    clip[MAIN]
        .iter()
        .map(|frame| pixels(&decoder.decode(frame).unwrap()))
        .collect()
}

/// A repeatable stream of random numbers (xorshift).
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

#[test]
fn every_frame_gives_its_own_picture_at_once() {
    let clip = clip();
    let good = good_pictures(&clip);
    for (i, picture) in good.iter().enumerate() {
        assert_eq!((picture.0, picture.1), (320, 180));
        // The pattern moves, so a picture that came late would equal the one before.
        assert!(
            i == 0 || *picture != good[i - 1],
            "frame {i} did not change"
        );
    }
    // The second keyframe needs nothing from before it, so this is certainly its own picture.
    assert!(pixels(&decoder().decode(&clip[6]).unwrap()) == good[6]);
}

#[test]
fn it_starts_and_recovers_only_at_a_keyframe() {
    let clip = clip();
    let good = good_pictures(&clip);
    let mut decoder = decoder();
    assert!(decoder.decode(&clip[1]).is_err());
    decoder.decode(&clip[0]).unwrap();
    assert!(decoder.decode(&[]).is_err());
    for frame in &clip[1..6] {
        let error = decoder.decode(frame).err().unwrap();
        assert!(error.contains("next keyframe"), "{error}");
    }
    for i in 6..12 {
        assert!(pixels(&decoder.decode(&clip[i]).unwrap()) == good[i]);
    }
}

#[test]
fn random_damage_never_breaks_the_decoder() {
    let clip = clip();
    let good = good_pictures(&clip);
    let mut random = Random(0x5eed);
    let mut decoder = decoder();
    for round in 0..3000 {
        let start = [0, 6][random.below(2)];
        for frame in &clip[start..start + 3] {
            let mut frame = frame.clone();
            match random.below(4) {
                0 => {}
                1 => {
                    for _ in 0..=random.below(8) {
                        let at = random.below(frame.len());
                        frame[at] ^= 1 << random.below(8);
                    }
                }
                2 => {
                    // Keeps the beginning, so that the rest is read as a picture.
                    let from = random.below(frame.len());
                    frame[from..].fill_with(|| random.below(256) as u8);
                }
                _ => {
                    frame = vec![0, 0, 0, 1, [0x65, 0x67, 0x68, 0x41][random.below(4)]];
                    frame.resize_with(5 + random.below(2000), || random.below(256) as u8);
                }
            }
            if let Ok(picture) = decoder.decode(&frame) {
                assert!(picture.width <= 1920 && picture.height <= 1080);
                pixels(&picture);
            }
        }
        let picture = decoder
            .decode(&clip[6])
            .unwrap_or_else(|e| panic!("round {round}: a good keyframe failed: {e}"));
        assert!(pixels(&picture) == good[6], "round {round}");
    }
}

/// Hardware that decodes this many frames and then fails for good.
struct Breaks(FfmpegDecoder, usize);

impl Decoder for Breaks {
    fn decode(&mut self, frame: &[u8]) -> Result<Picture<'_>, String> {
        self.1 = self.1.checked_sub(1).ok_or("It broke.")?;
        self.0.decode(frame)
    }

    fn name(&self) -> &'static str {
        "hardware"
    }
}

#[test]
fn software_takes_over_at_the_next_keyframe_when_hardware_fails() {
    let clip = clip();
    let good = good_pictures(&clip);
    let mut decoder = Fallback::new(Some(Breaks(decoder(), 2))).unwrap();
    for i in 0..2 {
        assert!(pixels(&decoder.decode(&clip[i]).unwrap()) == good[i]);
        assert_eq!(decoder.name(), "hardware");
    }
    for frame in &clip[2..6] {
        assert!(decoder.decode(frame).is_err());
        assert_eq!(decoder.name(), "software");
    }
    for i in 6..12 {
        assert!(pixels(&decoder.decode(&clip[i]).unwrap()) == good[i]);
    }
    assert_eq!(decoder.name(), "software");
}

#[test]
#[ignore = "needs graphics hardware that decodes H.264"]
fn hardware_gives_the_same_pictures_as_software() {
    let clip = clip();
    let good = good_pictures(&clip);
    let mut decoder = FfmpegDecoder::hardware().unwrap();
    for (i, good) in good.iter().enumerate() {
        let (width, height, all) = pixels(&decoder.decode(&clip[i]).unwrap());
        assert_eq!((width, height), (good.0, good.1));
        let furthest = all.iter().zip(&good.2).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(furthest <= Some(1), "frame {i}: {furthest:?}");
    }
    // Damage in the headers, a frame that is missing, and a video that needs reordering or has
    // other colors. Only the headers, because the driver gets the rest unchecked.
    decoder.decode(&clip[0]).unwrap();
    assert!(decoder.decode(&clip[3]).is_err());
    assert!(decoder.decode(&[0, 0, 0, 1, 0x65, 0xff]).is_err());
    for frame in &clip[12..] {
        if let Ok(picture) = decoder.decode(frame) {
            pixels(&picture);
        }
    }
    assert!(pixels(&decoder.decode(&clip[6]).unwrap()).2.len() == good[6].2.len());
}
