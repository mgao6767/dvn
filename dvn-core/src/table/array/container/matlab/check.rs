//! Bound expansion and recursion before the MAT reader constructs its
//! object tree. A tiny cell array can refer to a large variable many times.
use super::{Answer, BAD, LARGE, MANY, SIZE};
use crate::table::layout::uint;
use hdf5_reader::{Datatype, Hdf5File};
use std::{collections::BTreeMap, io::Read};

pub(super) fn file(mut file: Vec<u8>, room: usize) -> Answer<Vec<u8>> {
    let big = match file.get(124..128) {
        Some(b"\0\x02IM" | b"\x02\0MI") => {
            if let Err(why) = hdf(&file, room) {
                if why != BAD {
                    return Err(why);
                }
                super::super::legacy::layouts(&mut file, room)?;
                hdf(&file, room)?;
            }
            return Ok(file);
        }
        Some(b"\0\x01IM") => false,
        Some(b"\x01\0MI") => true,
        _ => return Err(BAD),
    };
    let mut left = room;
    let mut items = 0;
    let offset = uint(big, &file, 116, 8).ok_or(BAD)? as usize;
    let mut clean = file[..128].to_vec();
    clean[116..124].fill(0);
    let mut data = &file[128..];
    while !data.is_empty() {
        if file.len() - data.len() == offset {
            let at = clean.len() as u64;
            clean[116..124].copy_from_slice(&if big {
                at.to_be_bytes()
            } else {
                at.to_le_bytes()
            });
        }
        let (tag, raw) = element(&mut data, big)?;
        let mut unpacked = Vec::new();
        let matrix = match tag {
            14 => raw,
            15 => {
                let mut decoder = flate2::bufread::ZlibDecoder::new(raw);
                (&mut decoder)
                    .take(left as u64 + 1)
                    .read_to_end(&mut unpacked)
                    .map_err(|_| BAD)?;
                if unpacked.len() > left {
                    return Err(LARGE);
                }
                if decoder.total_in() != raw.len() as u64 {
                    return Err(BAD);
                }
                let mut bytes = unpacked.as_slice();
                let (tag, matrix) = element(&mut bytes, big)?;
                if tag != 14 || !bytes.is_empty() {
                    return Err(BAD);
                }
                matrix
            }
            _ => return Err(BAD),
        };
        left = left.checked_sub(matrix.len() + 8).ok_or(LARGE)?;
        clean.extend(word(14, big));
        clean.extend(word(matrix.len() as u32, big));
        let at = clean.len();
        clean.extend(matrix);
        check(&mut clean[at..], big, 0, &mut items)?;
        clean.resize(clean.len().next_multiple_of(8), 0);
    }
    Ok(clean)
}

// A short tag includes up to four bytes of data. Long tags and their
// payloads are padded to eight bytes, except for a compressed payload.
pub(super) fn element<'a>(data: &mut &'a [u8], big: bool) -> Answer<(u64, &'a [u8])> {
    let tag = uint(big, data, 0, 4).ok_or(BAD)?;
    let short = (tag >> 16) as usize;
    if short != 0 {
        let (head, tail) = data.split_at_checked(8).ok_or(BAD)?;
        *data = tail;
        return Ok((tag & 65535, head.get(4..4 + short).ok_or(BAD)?));
    }
    let n = uint(big, data, 4, 4).ok_or(BAD)? as usize;
    let (raw, tail) = data[8..].split_at_checked(n).ok_or(SIZE)?;
    let padding = if tag == 15 { 0 } else { (8 - n % 8) % 8 };
    *data = &tail[padding.min(tail.len())..];
    Ok((tag, raw))
}

fn word(n: u32, big: bool) -> [u8; 4] {
    if big {
        n.to_be_bytes()
    } else {
        n.to_le_bytes()
    }
}

fn check(data: &mut [u8], big: bool, depth: usize, items: &mut usize) -> Answer<()> {
    *items += 1;
    if depth > 24 || *items > 16384 {
        return Err(MANY);
    }
    if data.is_empty() {
        return Ok(());
    }
    let mut rest = &*data;
    let (tag, flags) = element(&mut rest, big)?;
    if tag != 6 || flags.len() != 8 {
        return Err(BAD);
    }
    let flags = uint(big, flags, 0, 4).ok_or(BAD)? as u32;
    let class = flags & 255;
    let mut dims_at = None;
    if class != 17 {
        let at = data.len() - rest.len();
        let (tag, dims) = element(&mut rest, big)?;
        if dims.len() > 256 || dims.len() % 4 != 0 || dims.len() < 8 {
            return Err(SIZE);
        }
        if tag == 6 {
            dims_at = Some(at)
        }
        let count = dims
            .as_chunks::<4>()
            .0
            .iter()
            .try_fold(1usize, |n, d| n.checked_mul(uint(big, d, 0, 4)? as usize))
            .ok_or(SIZE)?;
        if matches!(class, 1..=3) && count > 16384 {
            return Err(MANY);
        }
        element(&mut rest, big)?;
    }
    let mut at = data.len() - rest.len();
    let mut end = data.len();
    if let Some(at) = dims_at {
        // Some writers use miUINT32 instead of miINT32 for dimensions.
        data[at..at + 4].copy_from_slice(&word(5, big));
    }
    if class == 3 {
        // A pre-MCOS object is a struct with one extra class-name element.
        // Expose its stored fields without instantiating the class.
        let mut tail = &data[at..];
        element(&mut tail, big)?;
        end = at + tail.len();
        data.copy_within(data.len() - tail.len().., at);
        data[end..].fill(0);
        data[8..12].copy_from_slice(&word(flags - 1, big));
    }
    if class == 16 {
        // A function handle wraps a scalar struct describing the function.
        // Keep the outer name and expose only the saved fields.
        let mut tail = &data[at..];
        let (tag, child) = element(&mut tail, big)?;
        if tag != 14 || !tail.is_empty() || uint(big, child, 8, 4) != Some(2) {
            return Err(BAD);
        }
        let mut fields = child;
        for _ in 0..3 {
            element(&mut fields, big)?;
        }
        let start = at + 8 + child.len() - fields.len();
        let len = fields.len();
        data.copy_within(start..start + len, at);
        data[at + len..].fill(0);
        data[8..12].copy_from_slice(&word(2, big));
        return check(data, big, depth + 1, items);
    }
    if matches!(class, 2 | 3) {
        fields(&mut data[at..end], big)?;
    }
    let mut field = 0;
    while at < end {
        let mut tail = &data[at..end];
        let (tag, bytes) = element(&mut tail, big)?;
        let next = end - tail.len();
        let n = bytes.len();
        if tag == 14 {
            check(
                data.get_mut(at + 8..at + 8 + n).ok_or(SIZE)?,
                big,
                depth + 1,
                items,
            )?;
        } else if class == 5 && flags & 512 != 0 && field == 2 && tag == 9 {
            // MATLAB sometimes labels logical nonzeros miDOUBLE but
            // writes a single byte per value.
            let nz = uint(big, data, 12, 4).ok_or(BAD)? as usize;
            if n == nz && n != 0 {
                let tag = uint(big, data, at, 4).ok_or(BAD)? as u32;
                data[at..at + 4].copy_from_slice(&word(tag - 7, big));
            }
        }
        field += 1;
        at = next;
    }
    Ok(())
}

// Some writers repeat a field name. Lookup by name would then return
// the first value for every copy. Use SciPy's _1_name, _2_name convention.
fn fields(data: &mut [u8], big: bool) -> Answer<()> {
    let mut tail = &*data;
    let width = uint(big, element(&mut tail, big)?.1, 0, 4).ok_or(BAD)? as usize;
    let at = data.len() - tail.len();
    let names = element(&mut tail, big)?.1;
    if width == 0 || names.len() % width != 0 {
        return Err(BAD);
    }
    if names.len() / width > 16384 || width > 4096 {
        return Err(MANY);
    }
    if names.len() <= width {
        return Ok(());
    }
    let mut seen = BTreeMap::new();
    let mut replacements = Vec::new();
    for (i, slot) in names.chunks_exact(width).enumerate() {
        let key = slot.split(|b| *b == 0).next().unwrap();
        let count = seen.entry(key).or_insert(0);
        if *count > 0 {
            let mut bytes = format!("_{count}_").into_bytes();
            bytes.extend(key);
            if bytes.len() >= width {
                return Err("duplicate MATLAB field names");
            }
            replacements.push((i, bytes));
        }
        *count += 1;
    }
    if replacements
        .iter()
        .any(|(_, key)| seen.contains_key(key.as_slice()))
    {
        return Err("duplicate MATLAB field names");
    }
    let start = at
        + if uint(big, data, at, 4).ok_or(BAD)? > 65535 {
            4
        } else {
            8
        };
    for (i, bytes) in replacements {
        let at = start + i * width;
        let slot = data.get_mut(at..at + width).ok_or(BAD)?;
        slot.fill(0);
        slot[..bytes.len()].copy_from_slice(&bytes);
    }
    Ok(())
}

struct Node {
    size: usize,
    children: Vec<u64>,
}

fn hdf(bytes: &[u8], room: usize) -> Answer<()> {
    let options = super::super::hdf5::options(room);
    let file = Hdf5File::from_bytes_with_options(bytes, options).map_err(|_| BAD)?;
    let root = file.root_group().map_err(|_| BAD)?;
    let start = root.address();
    let mut todo = vec![root];
    let mut graph = BTreeMap::new();
    let mut budget = room;
    while let Some(group) = todo.pop() {
        if graph.contains_key(&group.address()) {
            continue;
        }
        let (groups, datasets) = group.members().map_err(|_| BAD)?;
        if groups.len() + datasets.len() + graph.len() + todo.len() > 16384 {
            return Err(MANY);
        }
        let mut children: Vec<_> = groups.iter().map(|g| g.address()).collect();
        todo.extend(groups);
        for d in datasets {
            children.push(d.address());
            let size = d.raw_byte_len().map_err(|_| BAD)?;
            budget = budget.checked_sub(size).ok_or(LARGE)?;
            let mut refs = Vec::new();
            if matches!(d.dtype(), Datatype::Reference { .. }) {
                let width = d.raw_element_size().map_err(|_| BAD)?;
                if !(1..=8).contains(&width) || size / width > 16384 {
                    return Err(MANY);
                }
                for chunk in d.read_raw_bytes().map_err(|_| BAD)?.chunks_exact(width) {
                    refs.push(uint(false, chunk, 0, width).ok_or(BAD)?);
                }
            }
            graph.insert(
                d.address(),
                Node {
                    size,
                    children: refs,
                },
            );
        }
        graph.insert(group.address(), Node { size: 0, children });
    }
    let mut todo = vec![(start, 0)];
    let mut left = room;
    let mut items = 0;
    while let Some((at, depth)) = todo.pop() {
        items += 1;
        let node = graph.get(&at).ok_or(BAD)?;
        if depth > 24 || items + todo.len() + node.children.len() > 65536 {
            return Err(MANY);
        }
        left = left.checked_sub(node.size).ok_or(LARGE)?;
        todo.extend(node.children.iter().map(|&address| (address, depth + 1)));
    }
    Ok(())
}
