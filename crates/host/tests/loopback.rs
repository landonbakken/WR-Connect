//! The copy of what this PC plays. It makes a sound that is too quiet and high to notice.
#![cfg(windows)]

use std::f32::consts::TAU;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use wr_connect_host::roles::helper::loopback::Loopback;
use wr_connect_protocol::sound::{CHANNELS, RATE};

const LOUDNESS: f32 = 0.01;
const TONE_HZ: f32 = 16_000.0;

/// Three seconds of the tone.
fn wav() -> Vec<u8> {
    let (count, block) = (RATE * 3, CHANNELS as u32 * 2);
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + count * block).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend([1, CHANNELS as u16].map(u16::to_le_bytes).concat());
    wav.extend([RATE, RATE * block].map(u32::to_le_bytes).concat());
    wav.extend([block as u16, 16].map(u16::to_le_bytes).concat());
    wav.extend(b"data");
    wav.extend((count * block).to_le_bytes());
    for n in 0..count {
        let sample = (n as f32 * TONE_HZ / RATE as f32 * TAU).sin() * LOUDNESS;
        wav.extend(((sample * 32767.0) as i16).to_le_bytes().repeat(CHANNELS));
    }
    wav
}

/// How loud the tone is in `samples` of one side.
fn loudness(samples: &[f32]) -> f32 {
    let (mut re, mut im) = (0.0, 0.0);
    for (n, sample) in samples.iter().enumerate() {
        let (sin, cos) = (n as f32 * TONE_HZ / RATE as f32 % 1.0 * TAU).sin_cos();
        re += sample * cos;
        im += sample * sin;
    }
    2.0 * f32::hypot(re, im) / samples.len() as f32
}

#[test]
#[ignore = "needs a sound device"]
fn the_copy_is_as_loud_as_what_a_program_plays() {
    let path = std::env::temp_dir().join(format!("wr-connect-tone-{}.wav", std::process::id()));
    std::fs::write(&path, wav()).unwrap();
    // The copy has to leave out some process, and must not leave out the player.
    let other = Command::new("ping")
        .args(["-n", "30", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let copy = Loopback::open(other.id()).unwrap();
    let play = format!(
        "(New-Object Media.SoundPlayer '{}').PlaySync()",
        path.display()
    );
    let mut player = Command::new("powershell")
        .args(["-NoProfile", "-Command", &play])
        .spawn()
        .unwrap();
    let mut heard = Vec::new();
    let start = Instant::now();
    while player.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(20) {
        copy.read(Duration::from_millis(5), |samples, _| {
            heard.extend(samples.iter().step_by(CHANNELS));
        })
        .unwrap();
    }
    for mut program in [player, other] {
        let _ = program.kill();
        program.wait().unwrap();
    }
    std::fs::remove_file(&path).unwrap();
    let loudest = (heard.chunks(RATE as usize / 2))
        .map(loudness)
        .fold(0.0, f32::max);
    assert!((loudest / LOUDNESS - 1.0).abs() < 0.1, "{loudest}");
}
