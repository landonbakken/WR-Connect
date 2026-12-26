//! Writes into the stream which colours it uses. Not every encoder does that, and a decoder that
//! has to guess may show the wrong ones.

/// Values and their sizes in bits, from annex E of the H.264 standard: no particular format,
/// limited range, colours are described, then BT.709 for primaries, transfer and matrix.
const COLOURS: [(u32, usize); 6] = [(5, 3), (0, 1), (1, 1), (1, 8), (1, 8), (1, 8)];

/// Profiles whose headers have a few more fields, which includes High.
const HIGH_PROFILES: [u32; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];

/// Returns the SPS unit with BT.709 limited range in it. `None` if it is there already, or if the
/// unit cannot be understood: then it is best left alone.
pub fn with_colours(unit: &[u8]) -> Option<Vec<u8>> {
    let (header, body) = unit.split_first()?;
    let mut bits = Bits::read(body)?;
    bits.skip_to_vui()?;
    let mut new;
    let rest = if bits.flag()? {
        // Shape of a pixel, then overscan.
        if bits.flag()? && bits.number(8)? == 255 {
            bits.number(32)?;
        }
        if bits.flag()? {
            bits.flag()?;
        }
        new = bits.all[..bits.at].to_vec();
        if bits.flag()? {
            let old_from = bits.at;
            bits.number(4)?;
            if bits.flag()? {
                bits.number(24)?;
            }
            // The first three bits, the format, mean nothing here.
            if bits.all[old_from + 3..bits.at] == colour_bits()[3..] {
                return None;
            }
        }
        new.push(true);
        new.extend(colour_bits());
        bits.all[bits.at..].to_vec()
    } else {
        new = bits.all[..bits.at - 1].to_vec();
        // This part exists, without pixel shape and overscan, with colours.
        new.extend([true, false, false, true]);
        new.extend(colour_bits());
        // No chroma place, timing, two kinds of buffering, picture structure or limits.
        vec![false; 6]
    };
    new.extend(rest);
    let mut out = vec![*header];
    out.extend(write(new));
    Some(out)
}

fn colour_bits() -> Vec<bool> {
    COLOURS
        .iter()
        .flat_map(|&(value, size)| (0..size).rev().map(move |bit| value >> bit & 1 == 1))
        .collect()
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

    /// Reads everything before the part about display (VUI), in the order of the standard.
    fn skip_to_vui(&mut self) -> Option<()> {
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
        self.variable()?;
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
