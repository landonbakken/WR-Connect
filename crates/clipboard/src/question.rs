//! The question before a paste that takes long.

use std::time::Duration;

/// Asks whoever is pasting.
pub trait Question: Send + Sync {
    /// Waits for the answer, which is `true` for a paste. Once `is_over` is, nobody waits for it any more.
    fn ask(&self, text: &str, is_over: Box<dyn Fn() -> bool>) -> bool;
}

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;

pub fn text(files: usize, bytes: u64, time: Duration) -> String {
    let files = match files {
        1 => "1 file".into(),
        _ => format!("{files} files"),
    };
    format!("{files}, {}, about {}. Paste?", size(bytes), long(time))
}

/// With the units of Explorer, where 1 KB is 1024 bytes.
fn size(bytes: u64) -> String {
    let mut size = bytes as f64 / 1024.0;
    let mut unit = "KB";
    for larger in ["MB", "GB", "TB"] {
        // What would be rounded to 1024 is one of the next.
        if size < 1023.5 {
            break;
        }
        (size, unit) = (size / 1024.0, larger);
    }
    match unit {
        "KB" => format!("{:.0} KB", size.ceil()),
        _ if size < 9.95 => format!("{size:.1} {unit}"),
        _ => format!("{size:.0} {unit}"),
    }
}

/// Only as exact as anybody can know it.
fn long(time: Duration) -> String {
    let seconds = time.as_secs_f64().round().min(1e15) as u64;
    let step = match seconds {
        0..MINUTE => 1,
        MINUTE..600 => 10,
        _ => MINUTE,
    };
    let seconds = (seconds + step / 2) / step * step;
    let (large, small, units) = match seconds {
        0..MINUTE => return format!("{} s", seconds.max(1)),
        MINUTE..HOUR => (seconds / MINUTE, seconds % MINUTE, ["min", "s"]),
        _ => (seconds / HOUR, seconds % HOUR / MINUTE, ["h", "min"]),
    };
    match small {
        0 => format!("{large} {}", units[0]),
        _ => format!("{large} {} {small} {}", units[0], units[1]),
    }
}
