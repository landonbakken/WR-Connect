//! Writes into the stream which colours it uses, and that no picture has to wait for a later one.
//! Not every encoder does that. A decoder that has to guess may show the wrong colours, or show
//! pictures late.

/// Values and their sizes in bits, from annex E of the H.264 standard: no particular format,
/// limited range, colours are described, then BT.709 for primaries, transfer and matrix.
const COLOURS: [(u32, usize); 6] = [(5, 3), (0, 1), (1, 1), (1, 8), (1, 8), (1, 8)];

/// Profiles whose headers have a few more fields, which includes High.
const HIGH_PROFILES: [u32; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];

/// The most earlier pictures that the standard lets a picture refer to.
const MAX_REFERENCES: u32 = 16;

/// Returns the SPS unit with BT.709 limited range in it, and with the promise that pictures come
/// in the order in which they are shown. Without that promise a decoder may hold pictures back.
/// Whatever the unit said about that before is replaced. `None` if it cannot be understood.
pub fn completed(unit: &[u8]) -> Option<Vec<u8>> {
    let (header, body) = unit.split_first()?;
    let mut bits = Bits::read(body)?;
    let references = bits.skip_to_vui()?;
    if references > MAX_REFERENCES {
        return None;
    }
    let mut new = bits.all[..bits.at].to_vec();
    // The part about display exists.
    new.push(true);
    if bits.flag()? {
        let shape_from = bits.at;
        // Shape of a pixel, then overscan.
        if bits.flag()? && bits.number(8)? == 255 {
            bits.number(32)?;
        }
        if bits.flag()? {
            bits.flag()?;
        }
        new.extend(&bits.all[shape_from..bits.at]);
        // The old colours.
        if bits.flag()? {
            bits.number(4)?;
            if bits.flag()? {
                bits.number(24)?;
            }
        }
        new.push(true);
        new.extend(coded(&COLOURS));
        let rest_from = bits.at;
        bits.skip_to_limits()?;
        new.extend(&bits.all[rest_from..bits.at]);
        // The old limits, if any, are left out.
        bits.flag()?;
    } else {
        // No pixel shape or overscan, but colours.
        new.extend([false, false, true]);
        new.extend(coded(&COLOURS));
        // No chroma place, timing, two kinds of buffering or picture structure.
        new.extend([false; 5]);
    }
    new.push(true);
    new.extend(coded(&limits(references)));
    let mut out = vec![*header];
    out.extend(write(new));
    Some(out)
}

/// The last part, also from annex E. The decoder must keep the pictures that others refer to, but
/// no more, and none has to wait for a later one.
fn limits(references: u32) -> [(u32, usize); 7] {
    [
        // Motion may point outside the picture. The sizes of pictures and blocks have no limit.
        (1, 1),
        variable(0),
        variable(0),
        // The longest motion, both ways.
        variable(15),
        variable(15),
        // Pictures that are shown later than their place in the stream, then pictures kept.
        variable(0),
        variable(references),
    ]
}

/// A small number in the form that [`Bits::variable`] reads.
fn variable(number: u32) -> (u32, usize) {
    let value = number + 1;
    (value, 2 * value.ilog2() as usize + 1)
}

fn coded(parts: &[(u32, usize)]) -> impl Iterator<Item = bool> {
    parts
        .iter()
        .flat_map(|&(value, size)| (0..size).rev().map(move |bit| value >> bit & 1 == 1))
}

struct Bits {
    all: Vec<bool>,
    at: usize,
}

impl Bits {
    /// Takes out the bytes that keep start codes from appearing, and the end mark.
    fn read(body: &[u8]) -> Option<Self> {
        let mut all = Vec::with_capacity(body.len() * 8);
        let mut zeros = 0;
        for &byte in body {
            if zeros >= 2 && byte == 3 {
                zeros = 0;
                continue;
            }
            zeros = if byte == 0 { zeros + 1 } else { 0 };
            all.extend((0..8).rev().map(|bit| byte >> bit & 1 == 1));
        }
        let end = all.iter().rposition(|bit| *bit)?;
        all.truncate(end);
        Some(Self { all, at: 0 })
    }

    fn flag(&mut self) -> Option<bool> {
        let bit = *self.all.get(self.at)?;
        self.at += 1;
        Some(bit)
    }

    fn number(&mut self, bits: u32) -> Option<u32> {
        (0..bits).try_fold(0u32, |value, _| Some(value << 1 | u32::from(self.flag()?)))
    }

    /// A number of variable length ("Exp-Golomb"). Signed ones take up the same space.
    fn variable(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.number(zeros)?)
    }

    /// Reads everything before the part about display (VUI), in the order of the standard. Returns
    /// how many earlier pictures a picture may refer to.
    fn skip_to_vui(&mut self) -> Option<u32> {
        let profile = self.number(8)?;
        self.number(16)?;
        self.variable()?;
        if HIGH_PROFILES.contains(&profile) {
            if self.variable()? == 3 {
                self.flag()?;
            }
            self.variable()?;
            self.variable()?;
            self.flag()?;
            // Tables of quantizer weights follow. No encoder here uses them.
            if self.flag()? {
                return None;
            }
        }
        self.variable()?;
        match self.variable()? {
            0 => {
                self.variable()?;
            }
            1 => {
                self.flag()?;
                self.variable()?;
                self.variable()?;
                for _ in 0..self.variable()?.min(255) {
                    self.variable()?;
                }
            }
            _ => {}
        }
        let references = self.variable()?;
        self.flag()?;
        self.variable()?;
        self.variable()?;
        if !self.flag()? {
            self.flag()?;
        }
        self.flag()?;
        if self.flag()? {
            for _ in 0..4 {
                self.variable()?;
            }
        }
        Some(references)
    }

    /// Reads what is between the colours and the limits.
    fn skip_to_limits(&mut self) -> Option<()> {
        // Place of the chroma samples.
        if self.flag()? {
            self.variable()?;
            self.variable()?;
        }
        // Timing.
        if self.flag()? {
            self.number(32)?;
            self.number(32)?;
            self.flag()?;
        }
        // Two descriptions of buffering, then a flag if there is any.
        let mut buffering = false;
        for _ in 0..2 {
            if self.flag()? {
                buffering = true;
                let count = self.variable()?;
                self.number(8)?;
                for _ in 0..=count.min(31) {
                    self.variable()?;
                    self.variable()?;
                    self.flag()?;
                }
                self.number(20)?;
            }
        }
        if buffering {
            self.flag()?;
        }
        // Picture structure.
        self.flag()?;
        Some(())
    }
}

/// Adds the end mark, and the bytes that keep start codes from appearing.
fn write(mut bits: Vec<bool>) -> Vec<u8> {
    bits.push(true);
    let mut out = Vec::new();
    let mut zeros = 0;
    for chunk in bits.chunks(8) {
        let byte = (0..8).fold(0u8, |byte, i| {
            byte << 1 | u8::from(chunk.get(i).copied().unwrap_or(false))
        });
        if zeros >= 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}
