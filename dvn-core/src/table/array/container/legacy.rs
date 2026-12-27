//! Earlier HDF5 writers, including MATLAB 7.4, wrote version 1 or 2
//! storage layout messages. Both readers expect version 3. Translate
//! those messages in the private input buffer, only at object headers
//! reached through the file's symbol tables.
use super::{Answer, BAD, MANY, SIZE};
use crate::table::layout::uint;
use hdf5_reader::{
    Hdf5File, btree_v1::collect_btree_v1_leaves, io::Cursor, messages::HdfMessage,
    symbol_table::SymbolTableNode,
};
use std::collections::BTreeSet;

pub(super) fn layouts(bytes: &mut [u8], room: usize) -> Answer<()> {
    let file =
        Hdf5File::from_bytes_with_options(bytes, super::hdf5::options(room)).map_err(|_| BAD)?;
    let sb = file.superblock();
    if sb.offset_size != 8 || sb.length_size != 8 {
        return Err(BAD);
    }
    let data = bytes.get_mut(sb.base_address as usize..).ok_or(BAD)?;
    let mut pending = vec![file.root_group().map_err(|_| BAD)?.address()];
    let mut seen = BTreeSet::new();
    while let Some(at) = pending.pop() {
        if !seen.insert(at) {
            continue;
        }
        let header = file.get_or_parse_header(at).map_err(|_| BAD)?;
        for message in &header.messages {
            if let HdfMessage::SymbolTable(table) = message {
                let leaves =
                    collect_btree_v1_leaves(data, table.btree_address, 8, 8, None, &[], None)
                        .map_err(|_| BAD)?;
                for (_, offset) in leaves {
                    let mut cursor = Cursor::new(data).at_offset(offset).map_err(|_| BAD)?;
                    for entry in SymbolTableNode::parse(&mut cursor, 8, 8)
                        .map_err(|_| BAD)?
                        .entries
                    {
                        if entry.cache_type != 2 {
                            pending.push(entry.object_header_address);
                        }
                    }
                    if pending.len() + seen.len() > 16384 {
                        return Err(MANY);
                    }
                }
            }
        }
        let obj = data.get_mut(at as usize..).ok_or(SIZE)?;
        if obj.first() != Some(&1) {
            continue;
        }
        let n = uint(false, obj, 8, 4).ok_or(SIZE)? as usize;
        let mut messages = obj.get_mut(16..16 + n).ok_or(SIZE)?;
        while !messages.is_empty() {
            let tag = uint(false, messages, 0, 2).ok_or(SIZE)?;
            let size = uint(false, messages, 2, 2).ok_or(SIZE)? as usize;
            let (message, rest) = messages.split_at_mut_checked(8 + size).ok_or(SIZE)?;
            if tag == 8 && matches!(message.get(8), Some(1 | 2)) {
                translate(&mut message[8..])?;
            }
            messages = rest;
        }
    }
    Ok(())
}

fn translate(layout: &mut [u8]) -> Answer<()> {
    let &[_, rank, kind, ..] = &*layout else {
        return Err(BAD);
    };
    let width = rank as usize * 4;
    if rank == 0 || layout.len() < width + 16 {
        return Err(SIZE);
    }
    // The old layout includes both the dimensions and the element width.
    // A contiguous v3 layout gives just the address and total byte count.
    match kind {
        1 if layout.len() >= 18 => {
            let n = layout[16..16 + width]
                .as_chunks::<4>()
                .0
                .iter()
                .try_fold(1u64, |n, d| n.checked_mul(uint(false, d, 0, 4)?))
                .ok_or(SIZE)?;
            layout.copy_within(8..16, 2);
            layout[10..18].copy_from_slice(&n.to_le_bytes());
            layout[18..].fill(0);
        }
        2 => {
            layout[2] = rank;
            layout.copy_within(8..16 + width, 3);
            layout[11 + width..].fill(0);
        }
        _ => return Err(BAD),
    }
    layout[..2].copy_from_slice(&[3, kind]);
    Ok(())
}
