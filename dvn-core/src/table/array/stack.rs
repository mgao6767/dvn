//! A file with several grids is one table of (name, index, value).
//! The ID in each cell refers to its grid, so the row walker need not
//! copy a path, coordinates or a decoded sample until somebody asks.
use super::{Answer, Array, Column, Data, Format, Grid, Kind, Part, Result, SIZE, Text, Type};
use std::{collections::BTreeMap, ops::Range};

impl Grid {
    fn index(&self, mut at: u64) -> String {
        let mut axes = Vec::with_capacity(self.shape.len());
        let mut take = |n: &u64| {
            axes.push((1 + at % n).to_string());
            at /= n;
        };
        if self.first {
            self.shape.iter().for_each(&mut take);
        } else {
            self.shape.iter().rev().for_each(&mut take);
            axes.reverse();
        }
        if axes.is_empty() {
            "1".into()
        } else {
            axes.join(",")
        }
    }
}

impl<T> Array<T> {
    fn label(&self) -> &'static str {
        match self.format {
            Format::Fits if self.parts.iter().any(|p| !p.grid.first) => "array",
            Format::Fits => "image",
            Format::Npy if matches!(self.data, Data::Held(_)) => "field",
            Format::Npz => "array",
            Format::Mrc | Format::Nifti | Format::Npy => "component",
            Format::Netcdf | Format::Mat => "variable",
            _ => "dataset",
        }
    }
    pub(super) fn stack(&mut self) -> Answer<()> {
        let mut at = 0u64;
        for part in &mut self.parts {
            if !(1..=8).contains(&part.grid.bytes) {
                return Err(SIZE);
            }
            self.indirect |= matches!(part.grid.kind, Type::Text | Type::Object);
            let count = part.grid.size().ok_or(SIZE)? / part.grid.bytes as u64;
            part.rows = at..at.checked_add(count).ok_or(SIZE)?;
            at = part.rows.end;
        }
        self.long = true;
        let column = |name: &str, start, width, kind| Column {
            name: name.into(),
            start,
            width,
            kind,
        };
        self.columns = vec![
            column(self.label(), 0, 4, Kind::Text),
            column("index", 4, 12, Kind::Text),
            column("value", 16, 12, Kind::Decoded),
        ];
        Ok(())
    }
    pub(super) fn inventory(&self) -> String {
        let mut names = self
            .parts
            .iter()
            .map(|p| {
                let name = crate::visible(&p.name);
                let shape = if p.grid.shape.is_empty() {
                    "scalar".into()
                } else {
                    p.grid.shape()
                };
                format!("{name} ({shape})")
            })
            .collect::<Vec<_>>();
        if self.parts.iter().any(|p| p.grid.scale.scaled()) {
            names.push("scales and offsets applied".into());
        }
        let plural = if self.parts.len() == 1 { "" } else { "s" };
        format!("{}{}: {}", self.label(), plural, names.join(", "))
    }
    pub(super) fn match_parts(&mut self, new: &mut Self) -> Answer<Vec<(Range<u64>, Range<u64>)>> {
        if !self.long {
            self.stack()?
        }
        if !new.long {
            new.stack()?
        }
        if self.format == Format::Fits && self.label() != new.label() {
            self.columns[0].name = "array".into();
            new.columns[0].name = "array".into();
        }
        let mut pairs = BTreeMap::new();
        for part in &self.parts {
            pairs.insert(&part.name, (Some(part), None));
        }
        for part in &new.parts {
            pairs.entry(&part.name).or_default().1 = Some(part);
        }
        // A row encoded with another ordinal, type or scale may still mean
        // the same thing. Only take the byte shortcut for identical layouts.
        new.indirect |= self.parts.len() != new.parts.len()
            || self
                .parts
                .iter()
                .zip(&new.parts)
                .any(|(a, b)| a.name != b.name || a.grid != b.grid);
        let mut spans = Vec::new();
        let mut header = false;
        for (name, (a, b)) in pairs {
            match (a, b) {
                (Some(a), Some(b))
                    if (a.grid.first != b.grid.first && a.grid.shape.len() > 1)
                        || (self.format == Format::Mrc
                            && super::mrc::axes(&a.header) != super::mrc::axes(&b.header)) =>
                {
                    return Err("the arrays have a different shape or axis order");
                }
                (Some(a), Some(b)) if a.grid.shape == b.grid.shape => {
                    spans.push((a.rows.clone(), b.rows.clone()));
                    header |= a.header != b.header;
                }
                (a, b) => {
                    let what = match (a, b) {
                        (Some(_), Some(_)) => "changed shape",
                        (Some(_), None) => "was removed",
                        _ => "was added",
                    };
                    new.notes
                        .push(format!("{} {} {what}", self.label(), crate::visible(name)));
                    if let Some(a) = a {
                        spans.push((a.rows.clone(), 0..0))
                    }
                    if let Some(b) = b {
                        spans.push((0..0, b.rows.clone()))
                    }
                }
            }
        }
        if header {
            new.notes
                .push("an image header differs. Check that the coordinates still agree".into())
        }
        Ok(spans)
    }
    fn part(&self, cell: &[u8]) -> &Part {
        &self.parts[u32::from_le_bytes(cell[..4].try_into().unwrap()) as usize]
    }
    fn entries(&self, part: &Part, count: usize) -> (&[[u8; 8]], &[u8]) {
        let (raw, base) = match &self.data {
            Data::Held(raw) => (raw, 0),
            Data::Appended(_, start, raw) => (raw, *start),
            _ => unreachable!("sparse arrays store their entries in memory"),
        };
        let (keys, values) = raw[(part.offset - base) as usize..].split_at(count * 8);
        (keys.as_chunks::<8>().0, values)
    }
    pub(super) fn zeros(&self, row: u64) -> Option<(&'static str, u64)> {
        let i = self.parts.partition_point(|p| p.rows.end <= row);
        let part = self.parts.get(i)?;
        let (keys, _) = self.entries(part, part.sparse?);
        let start = row - part.rows.start;
        let first = keys.partition_point(|k| u64::from_le_bytes(*k) < start);
        let end = keys
            .get(first)
            .map_or(part.rows.end, |k| part.rows.start + u64::from_le_bytes(*k));
        let zero = if part.grid.kind == Type::Bool {
            "false"
        } else {
            "0"
        };
        Some((zero, end - row))
    }
    pub(super) fn sample<'a>(&self, cell: &'a [u8]) -> (&Part, &'a [u8]) {
        let part = self.part(cell);
        (part, &cell[4..4 + part.grid.bytes])
    }
    pub(super) fn literal(&self, cell: &[u8]) -> Option<&str> {
        let (_, raw) = self.sample(cell);
        let (Data::Held(bytes) | Data::Appended(_, _, bytes)) = &self.data else {
            return None;
        };
        let start = usize::try_from(u64::from_le_bytes(raw.try_into().unwrap())).ok()?;
        let mut reader = crate::format::Reader(bytes.get(start..)?);
        let len = usize::try_from(crate::table::number(&mut reader).ok()?).ok()?;
        std::str::from_utf8(reader.take(len).ok()?).ok()
    }
    pub(super) fn field(&self, column: usize, cell: &[u8]) -> Option<String> {
        match column {
            0 => Some(self.part(cell).name.clone()),
            1 => Some(
                self.part(cell)
                    .grid
                    .index(u64::from_le_bytes(cell[4..].try_into().unwrap())),
            ),
            _ => {
                let (p, raw) = self.sample(cell);
                if p.grid.kind == Type::Text {
                    return Some(self.literal(cell)?.into());
                }
                if p.grid.kind == Type::Object {
                    let value = self.literal(cell)?;
                    return Some(value.strip_prefix(['\0', '\x01']).unwrap_or(value).into());
                }
                p.grid.written(raw)
            }
        }
    }
}

impl<T: Text> Array<T> {
    pub(super) fn lines(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        into.clear();
        let mut bytes = Vec::new();
        let first = self.parts.partition_point(|p| p.rows.end <= rows.start);
        for (i, part) in self.parts.iter().enumerate().skip(first) {
            if part.rows.start >= rows.end {
                break;
            }
            let start = rows.start.max(part.rows.start) - part.rows.start;
            let end = rows.end.min(part.rows.end) - part.rows.start;
            let width = part.grid.bytes;
            let (stride, skip) = match part.grid.packing {
                super::Packing::Components(names) => (width * names.len(), width * i),
                _ => (width, 0),
            };
            let at = |n| part.offset + n * stride as u64;
            if let super::Packing::Bits(bits) = part.grid.packing {
                self.data.bits(bits, part.offset, start..end, &mut bytes)?;
            } else if let Some(count) = part.sparse {
                let (keys, values) = self.entries(part, count);
                let first = keys.partition_point(|k| u64::from_le_bytes(*k) < start);
                bytes.clear();
                bytes.resize((end - start) as usize * width, 0);
                for (i, key) in keys.iter().enumerate().skip(first) {
                    let index = u64::from_le_bytes(*key);
                    if index >= end {
                        break;
                    }
                    let pos = (index - start) as usize * width;
                    bytes[pos..pos + width].copy_from_slice(&values[i * width..(i + 1) * width]);
                }
            } else {
                self.data.read(at(start)..at(end), &mut bytes)?;
            }
            let id = (i as u32).to_le_bytes();
            for (n, item) in (start..end).zip(bytes.chunks_exact(stride)) {
                let sample = &item[skip..skip + width];
                into.extend(id);
                into.extend(id);
                into.extend(n.to_le_bytes());
                into.extend(id);
                into.extend(sample);
                into.resize(into.len() + 8 - sample.len(), 0);
            }
        }
        Ok(true)
    }
}
