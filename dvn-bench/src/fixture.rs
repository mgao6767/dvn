use super::{BLOCK, Config, Result};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

pub(super) fn next_word(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}

/// Longer than the samples by which a commit judges whether a chunk compresses.
const PERIOD: usize = 100_003;

/// Random bytes that contain no Gear cut however often they repeat. All chunks then have
/// the greatest length and none compresses, which takes the most memory.
pub(super) fn uncut(mut state: u64) -> Vec<u8> {
    loop {
        let mut period = vec![0; PERIOD];
        for part in period.chunks_mut(8) {
            part.copy_from_slice(&next_word(&mut state).to_le_bytes()[..part.len()])
        }
        let sample: Vec<u8> = period.iter().copied().cycle().take(4 << 20).collect();
        let mut chunks = 0;
        let counted = dvn_core::gear_boundaries(&sample[..], 262_144, |_| {
            chunks += 1;
            Ok(())
        });
        if counted.is_ok() && chunks == 4 {
            return period;
        }
    }
}
// Base contents by kind. "random" is the published SplitMix64 stream. The others imitate
// fixed-width records, text rows, long repeated runs and empty regions.
struct Contents {
    kind: String,
    state: u64,
    row: u64,
    pending: Vec<u8>,
    /// What "uncut" repeats.
    period: Vec<u8>,
}

impl Contents {
    fn fill(&mut self, buf: &mut [u8]) {
        if self.kind == "zeros" {
            return buf.fill(0);
        }
        if self.kind == "random" {
            for chunk in buf.chunks_mut(8) {
                chunk.copy_from_slice(&next_word(&mut self.state).to_le_bytes()[..chunk.len()])
            }
            return;
        }
        while self.pending.len() < buf.len() {
            let word = next_word(&mut self.state);
            let n = self.row;
            self.row += 1;
            match self.kind.as_str() {
                "records" => {
                    let mut row = [0u8; 64];
                    row[..8].copy_from_slice(&n.to_le_bytes());
                    row[8..16].copy_from_slice(&word.to_le_bytes());
                    row[16..24].copy_from_slice(&(word % 50).to_le_bytes());
                    row[24..32].copy_from_slice(&((word % 1_000_000) as f64 / 100.).to_le_bytes());
                    row[32..42].copy_from_slice(b"2026-12-22");
                    self.pending.extend(row)
                }
                "uncut" => {
                    if self.period.is_empty() {
                        self.period = uncut(word)
                    }
                    self.pending.extend(&self.period)
                }
                "csv" => self.pending.extend(
                    format!(
                        "{n},{},region {},{}\n",
                        word % 1_000_000,
                        word % 17,
                        word >> 40
                    )
                    .bytes(),
                ),
                _ => {
                    let len = 1 + (word >> 8) as usize % 65536;
                    self.pending.resize(self.pending.len() + len, word as u8)
                }
            }
        }
        buf.copy_from_slice(&self.pending[..buf.len()]);
        self.pending.drain(..buf.len());
    }
}
pub(super) fn fixture(dir: &Path, c: &Config) -> Result<(String, String)> {
    let mut a = BufWriter::new(File::create_new(dir.join("data"))?);
    let mut b = BufWriter::new(File::create_new(dir.join("edited"))?);
    let mut edits = BufWriter::new(File::create_new(dir.join("edits.tsv"))?);
    writeln!(edits, "offset\tlength\toperation")?;
    let mut hashes = [blake3::Hasher::new(), blake3::Hasher::new()];
    let mut contents = Contents {
        kind: c.data.clone(),
        state: c.seed,
        row: 0,
        pending: Vec::new(),
        period: Vec::new(),
    };
    let mut replacement_state = c.seed ^ 0xa5a5a5a5a5a5a5a5;
    if c.case == "insert" {
        b.write_all(&[42])?;
        hashes[1].update(&[42]);
        writeln!(edits, "0\t1\tinsert 2a")?
    }
    let mut points = BTreeSet::new();
    if c.case == "boundary" {
        for at in [
            0,
            c.size / 2,
            c.size - 1,
            BLOCK as u64 - 1,
            BLOCK as u64,
            BLOCK as u64 + 1,
        ] {
            if at < c.size {
                points.insert(at);
            }
        }
    }
    if c.case == "fields" {
        let fields = c.size / 8;
        // Floyd sampling selects distinct aligned fields with bounded work.
        for end in fields - fields.min(1000)..fields {
            let candidate = next_word(&mut replacement_state) % (end + 1);
            if !points.insert(candidate * 8) {
                points.insert(end * 8);
            }
        }
    }
    let mut random_pos = if c.case == "random1" {
        next_word(&mut replacement_state) % 100
    } else {
        0
    };
    let mut random_group = 0;
    let mut offset = 0;
    let mut bytes = vec![0u8; BLOCK];
    while offset < c.size {
        let n = (c.size - offset).min(BLOCK as u64) as usize;
        let buf = &mut bytes[..n];
        contents.fill(buf);
        a.write_all(buf)?;
        hashes[0].update(buf);
        let mut used = n;
        match c.case.as_str() {
            "boundary" | "fields" => {
                let len = if c.case == "fields" { 8 } else { 1 };
                for &point in points.range(offset..offset + n as u64) {
                    let at = (point - offset) as usize;
                    for byte in &mut buf[at..at + len] {
                        *byte ^= 255;
                    }
                    writeln!(edits, "{point}\t{len}\txor ff")?;
                }
            }
            "random1" => {
                // One independently selected offset per complete 100-byte stratum.
                while random_group + 100 <= c.size && random_pos < offset + n as u64 {
                    buf[(random_pos - offset) as usize] ^= 255;
                    writeln!(edits, "{random_pos}\t1\txor ff")?;
                    random_group += 100;
                    random_pos = random_group + next_word(&mut replacement_state) % 100;
                }
                if c.size < 100 && offset == 0 {
                    buf[0] ^= 255;
                    writeln!(edits, "0\t1\txor ff")?;
                }
            }
            "delete-record" => {
                let begin = (c.size / 2 / 64) * 64;
                let lo = begin.saturating_sub(offset).min(n as u64) as usize;
                let hi = (begin + 64).saturating_sub(offset).min(n as u64) as usize;
                if hi > lo {
                    writeln!(edits, "{}\t{}\tdelete", offset + lo as u64, hi - lo)?;
                    buf.copy_within(hi.., lo);
                    used -= hi - lo;
                }
            }
            "add-column" => {
                for (row, record) in buf.chunks(64).enumerate() {
                    let column = ((offset / 64 + row as u64) as u32).to_le_bytes();
                    b.write_all(record)?;
                    hashes[1].update(record);
                    b.write_all(&column)?;
                    hashes[1].update(&column);
                }
                writeln!(
                    edits,
                    "{offset}\t{n}\tappend uint32-le row index after each 64-byte record"
                )?;
                used = 0;
            }
            "sparse" => {
                let len = n.min(8);
                // Zeros consume no generator words, so draw the position separately.
                let word = if c.data == "zeros" {
                    next_word(&mut replacement_state)
                } else {
                    contents.state
                };
                let pos = (word % (n - len + 1) as u64) as usize;
                for byte in &mut buf[pos..pos + len] {
                    *byte ^= 255
                }
                writeln!(edits, "{}\t{len}\txor ff", offset + pos as u64)?;
            }
            "rewrite" => {
                for word in buf.chunks_mut(8) {
                    word.copy_from_slice(
                        &next_word(&mut replacement_state).to_le_bytes()[..word.len()],
                    )
                }
                writeln!(edits, "{offset}\t{n}\treplace splitmix64")?;
            }
            "truncate" => {
                let end = c.size * 3 / 4;
                used = end.saturating_sub(offset).min(n as u64) as usize;
                if used < n {
                    writeln!(edits, "{}\t{}\tdelete", offset + used as u64, n - used)?
                }
            }
            "contiguous" => {
                let begin = c.size / 2;
                let end = begin + (c.size / 10).max(1);
                let lo = begin.saturating_sub(offset).min(n as u64) as usize;
                let hi = end.saturating_sub(offset).min(n as u64) as usize;
                for b in &mut buf[lo..hi] {
                    *b ^= 255
                }
                if hi > lo {
                    writeln!(edits, "{}\t{}\txor ff", offset + lo as u64, hi - lo)?
                }
            }
            _ => {}
        }
        b.write_all(&buf[..used])?;
        hashes[1].update(&buf[..used]);
        offset += n as u64;
    }
    if c.case == "append" {
        let length = c.size.min(1 << 30);
        let mut remaining = length;
        while remaining > 0 {
            let n = remaining.min(BLOCK as u64) as usize;
            for word in bytes[..n].chunks_mut(8) {
                word.copy_from_slice(&next_word(&mut replacement_state).to_le_bytes()[..word.len()])
            }
            b.write_all(&bytes[..n])?;
            hashes[1].update(&bytes[..n]);
            remaining -= n as u64;
        }
        writeln!(edits, "{}\t{length}\tappend splitmix64", c.size)?;
    }
    a.flush()?;
    b.flush()?;
    edits.flush()?;
    Ok((
        hashes[0].finalize().to_hex().to_string(),
        hashes[1].finalize().to_hex().to_string(),
    ))
}
pub(super) fn digest(p: &Path) -> Result<String> {
    let mut h = blake3::Hasher::new();
    std::io::copy(&mut File::open(p)?, &mut h)?;
    Ok(h.finalize().to_hex().to_string())
}
