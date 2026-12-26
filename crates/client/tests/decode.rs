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

use wr_connect_client::decode::{Decoder, SoftwareDecoder};
use wr_connect_client::picture::Picture;

/// 320x180, keyframes at 0 and 6: red and green above blue and white, with a moving test pattern
/// (128x64) in the middle.
const MAIN: std::ops::Range<usize> = 0..12;
/// 256x144, a keyframe and two more, with the same colors and no pattern.
const SMALL: std::ops::Range<usize> = 12..15;
// One gray keyframe each.
const FULL_HD: usize = 15;
const TOO_HIGH: usize = 16; // 1920x1088
const TOO_WIDE: usize = 17; // 1936x1080
const FULL_COLOR: usize = 18; // 4:4:4
const FULL_RANGE: usize = 19;
const REORDERING: usize = 20; // says that one frame may be held back
const BT601: usize = 21;
/// 1920x1080 (coded as 1088 rows), a keyframe and two more, one slice each.
const ONE_SLICE: std::ops::Range<usize> = 22..25;

const RED: [u8; 3] = [63, 102, 240];
const GREEN: [u8; 3] = [173, 42, 26];
const BLUE: [u8; 3] = [32, 240, 118];
const WHITE: [u8; 3] = [235, 128, 128];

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

/// What comes before the first slice, then each slice.
fn slices(frame: &[u8]) -> Vec<Vec<u8>> {
    split_before(frame, |rest| {
        rest.starts_with(&[0, 0, 1]) && matches!(rest[3] & 0x1f, 1 | 5)
    })
}

fn decoder() -> SoftwareDecoder {
    SoftwareDecoder::new().unwrap()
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

fn assert_color(picture: &Picture, x: usize, y: usize, wanted: [u8; 3]) {
    let half = y / 2 * picture.uv_stride + x / 2;
    let found = [
        picture.y[y * picture.y_stride + x],
        picture.u[half],
        picture.v[half],
    ];
    for (found, wanted) in found.iter().zip(wanted) {
        assert!(found.abs_diff(wanted) <= 2, "{found} is not {wanted}");
    }
}

fn assert_corners(picture: &Picture) {
    let (right, bottom) = (picture.width as usize - 8, picture.height as usize - 8);
    assert_color(picture, 8, 8, RED);
    assert_color(picture, right, 8, GREEN);
    assert_color(picture, 8, bottom, BLUE);
    assert_color(picture, right, bottom, WHITE);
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
fn colors_are_right_and_the_size_can_change() {
    let clip = clip();
    let mut decoder = decoder();
    for _ in 0..2 {
        for (frames, size) in [(&clip[MAIN], (320, 180)), (&clip[SMALL], (256, 144))] {
            for frame in frames {
                let picture = decoder.decode(frame).unwrap();
                assert_eq!((picture.width, picture.height), size);
                assert_corners(&picture);
            }
        }
        let picture = decoder.decode(&clip[FULL_HD]).unwrap();
        assert_eq!((picture.width, picture.height), (1920, 1080));
        assert_color(&picture, 1919, 1079, [126, 128, 128]);
    }
}

#[test]
fn unsuitable_video_is_refused_and_good_video_still_works_after_it() {
    let clip = clip();
    let mut decoder = decoder();
    for (bad, why) in [
        (TOO_HIGH, "larger than 1920x1080"),
        (TOO_WIDE, "larger than 1920x1080"),
        (FULL_COLOR, "limited-range 4:2:0"),
        (FULL_RANGE, "limited-range 4:2:0"),
        (BT601, "BT.709"),
        (REORDERING, "reorder"),
    ] {
        decoder.decode(&clip[0]).unwrap();
        let error = decoder.decode(&clip[bad]).err().unwrap();
        assert!(error.contains(why), "frame {bad}: {error}");
        assert_corners(&decoder.decode(&clip[6]).unwrap());
    }
}

#[test]
fn one_slice_frames_give_their_pictures_at_once() {
    let clip = clip();
    let mut decoder = decoder();
    let mut before = None;
    for frame in &clip[ONE_SLICE] {
        assert_eq!(slices(frame).len(), 2);
        let picture = decoder.decode(frame).unwrap();
        assert_eq!((picture.width, picture.height), (1920, 1080));
        assert_corners(&picture);
        let now = pixels(&picture);
        assert!(before != Some(now.clone()), "the picture did not change");
        before = Some(now);
    }
    let keyframe = &clip[ONE_SLICE.start];
    assert!(decoder.decode(&keyframe[..keyframe.len() / 2]).is_err());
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
fn a_missing_frame_is_noticed() {
    let clip = clip();
    let mut decoder = decoder();
    decoder.decode(&clip[0]).unwrap();
    assert!(decoder.decode(&clip[2]).is_err());
}

#[test]
fn two_frames_at_once_are_refused() {
    let clip = clip();
    let two = [&clip[0][..], &clip[1][..]].concat();
    assert!(decoder().decode(&two).is_err());
}

#[test]
fn a_missing_slice_is_noticed() {
    let clip = clip();
    for frame in [0, 1] {
        let parts = slices(&clip[frame]);
        assert_eq!(parts.len(), 5);
        for missing in 1..5 {
            let mut parts = parts.clone();
            parts.remove(missing);
            let mut decoder = decoder();
            if frame == 1 {
                decoder.decode(&clip[0]).unwrap();
            }
            let result = decoder.decode(&parts.concat());
            assert!(result.is_err(), "frame {frame} without slice {missing}");
        }
    }
}

#[test]
fn a_frame_that_was_cut_short_is_noticed() {
    let clip = clip();
    let good = good_pictures(&clip);
    let mut decoder = decoder();
    let (mut cuts, mut wrong) = (0, 0);
    for i in 0..8 {
        for length in 0..clip[i].len() {
            for before in &clip[i / 6 * 6..i] {
                decoder.decode(before).unwrap();
            }
            cuts += 1;
            // Without its last few bytes a frame can still be whole.
            if let Ok(picture) = decoder.decode(&clip[i][..length])
                && pixels(&picture) != good[i]
            {
                assert!(i % 6 != 0, "keyframe {i} cut to {length}");
                wrong += 1;
            }
        }
    }
    // Zeros after the cut can mean "the rest did not change", which nothing can tell from good
    // video. The network code never passes on part of a frame.
    assert!(
        wrong * 200 < cuts,
        "{wrong} wrong pictures from {cuts} cuts"
    );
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
