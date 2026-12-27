//! Excel marks leading and trailing spaces with xml:space="preserve".
//! Some writers omit the mark, in which case calamine trims the text.
//! Add it only where needed, in a copy for the reader.
use super::{Answer, DAMAGED, LARGE};
use quick_xml::{Reader, events::Event};
use std::io::{self, BufReader, Cursor, Read, Seek, Write};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const MARK: &[u8] = br#" xml:space="preserve""#;

/// Most large sheets only refer to shared strings. Don't parse all their
/// numbers a second time looking for text. A text tag starts with <t or
/// has a namespace prefix ending in a colon.
fn has_text(mut part: impl Read) -> Answer<bool> {
    let mut buf = [0; 32768];
    loop {
        let n = part.read(&mut buf[1..]).map_err(|_| DAMAGED)?;
        if n == 0 {
            return Ok(false);
        }
        let bytes = &buf[..=n];
        if memchr::memmem::find(bytes, b"<t").is_some()
            || memchr::memmem::find(bytes, b":t").is_some()
        {
            return Ok(true);
        }
        buf[0] = buf[n];
    }
}

/// Positions just before the closing '>' of text tags. Keep rich text
/// runs separate. A blank between two runs may matter too.
fn marks(part: impl Read, room: &mut usize) -> Answer<Vec<u64>> {
    let mut xml = Reader::from_reader(BufReader::new(part).take(*room as u64));
    let mut buf = Vec::new();
    let mut found = Vec::new();
    let mut at = None;
    let edge = |bytes: &[u8]| {
        let space = |b: &u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r');
        bytes.first().is_some_and(space) || bytes.last().is_some_and(space)
    };
    loop {
        buf.clear();
        xml.get_mut().set_limit(*room as u64);
        let event = xml.read_event_into(&mut buf);
        if xml.get_ref().limit() == 0 {
            return Err(LARGE);
        }
        let blank = match event.map_err(|_| DAMAGED)? {
            Event::Eof => return Ok(found),
            Event::Start(tag) if tag.local_name().as_ref() == "t" => {
                let marked = tag
                    .try_get_attribute("xml:space")
                    .map_err(|_| DAMAGED)?
                    .is_some();
                at = (!marked).then(|| xml.buffer_position() - 1);
                continue;
            }
            Event::End(_) => {
                at = None;
                continue;
            }
            Event::Text(t) if at.is_some() => edge(t.as_bytes()),
            Event::CData(t) if at.is_some() => edge(t.as_bytes()),
            Event::GeneralRef(r) if at.is_some() => matches!(
                r.resolve_char_ref().map_err(|_| DAMAGED)?,
                Some(' ' | '\n' | '\r' | '\t')
            ),
            _ => false,
        };
        if blank && let Some(place) = at.take() {
            *room = room
                .checked_sub(MARK.len() + size_of::<u64>())
                .ok_or(LARGE)?;
            found.push(place)
        }
    }
}

pub(super) fn preserve<T: Read + Seek>(
    book: &mut ZipArchive<T>,
    mut room: usize,
) -> Answer<Option<Cursor<Vec<u8>>>> {
    let mut changes = Vec::new();
    for n in 0..book.len() {
        let raw = book.by_index_raw(n).map_err(|_| DAMAGED)?;
        let name = raw.name_raw();
        let shared = name.eq_ignore_ascii_case(b"xl/sharedStrings.xml");
        if !shared && !(name.starts_with(b"xl/worksheets/") && name.ends_with(b".xml")) {
            continue;
        }
        let probe = !shared && raw.size() > 32768;
        drop(raw);
        if probe && !has_text(book.by_index(n).map_err(|_| DAMAGED)?)? {
            continue;
        }
        let part = book.by_index(n).map_err(|_| DAMAGED)?;
        let offsets = marks(part, &mut room)?;
        if !offsets.is_empty() {
            changes.push((n, offsets))
        }
    }
    if changes.is_empty() {
        return Ok(None);
    }
    let mut changed = changes.into_iter().peekable();
    let mut copy = ZipWriter::new(Cursor::new(Vec::new()));
    for n in 0..book.len() {
        let mut part = book.by_index(n).map_err(|_| DAMAGED)?;
        let offsets = changed.next_if(|(index, _)| *index == n);
        let size = if offsets.is_some() {
            part.size()
        } else {
            part.compressed_size()
        };
        let cost = usize::try_from(size).map_err(|_| LARGE)?;
        room = room.checked_sub(cost).ok_or(LARGE)?;
        let Some((_, offsets)) = offsets else {
            copy.raw_copy_file(part).map_err(|_| DAMAGED)?;
            continue;
        };
        copy.start_file(
            part.name().map_err(|_| DAMAGED)?,
            SimpleFileOptions::default(),
        )
        .map_err(|_| DAMAGED)?;
        let mut from = 0;
        for at in offsets {
            let mut bytes = (&mut part).take(at - from);
            io::copy(&mut bytes, &mut copy).map_err(|_| DAMAGED)?;
            copy.write_all(MARK).map_err(|_| DAMAGED)?;
            from = at
        }
        io::copy(&mut part, &mut copy).map_err(|_| DAMAGED)?;
    }
    Ok(Some(copy.finish().map_err(|_| DAMAGED)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_may_start_at_the_end_of_a_block() {
        let mut part = vec![b' '; 32766];
        assert!(!has_text(&part[..]).unwrap());
        part.extend_from_slice(b"<t> </t>");
        assert!(has_text(&part[..]).unwrap());
        assert!(has_text(&b"<x:t>"[..]).unwrap());
    }
    #[test]
    fn only_text_without_a_mark_needs_one() {
        let data = br#"<si><r><t> </t></r><r><t>tail </t></r><t xml:space="preserve"> x</t><t>a b</t><t>&#32;</t></si>"#;
        let offsets = marks(&data[..], &mut 1024).unwrap();
        let tails: Vec<_> = offsets.iter().map(|&i| &data[i as usize..][..3]).collect();
        assert_eq!(tails, [b"> <", b">ta", b">&#"]);
        assert_eq!(marks(&data[..], &mut 1), Err(LARGE));
    }
}
