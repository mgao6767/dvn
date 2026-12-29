use super::{
    super::r_stream::{Cursor, DAMAGED, Step, Stop},
    AGAIN, ALTERNATIVE, CHARS, CODE, Column, DEEP, DEPTH, Frame, INT, Item, Kind, LEVELS, LIST,
    LOGICAL, NO_FRAME, NOTHING, PAIRS, REAL, ROWS, SIDES, SYMBOL, Stored, TEXT, TEXTS, Texts, WIDE,
    Walk, chars, gather,
    values::{Value, utf8, value},
    words,
};
use crate::rows::Text;
use std::{collections::BTreeMap, sync::Arc};

impl<T: Text> Walk<'_, T> {
    pub(super) fn int(&mut self) -> Step<i32> {
        self.at.int(self.text)
    }
    /// How an item starts. The number of an earlier one takes no part in a digest, since it
    /// changes with everything before it. Its name does.
    fn item(&mut self) -> Step<Item> {
        let text = &mut *self.text;
        let bits = self.at.untapped(|at| {
            let bits = at.int(text)?;
            let named = matches!(bits as u8, SYMBOL | AGAIN);
            let instead = if named {
                Vec::new()
            } else {
                bits.to_be_bytes().into()
            };
            Ok((bits, instead))
        })?;
        Ok(Item {
            kind: bits as u8,
            object: bits >> 8,
            attributes: bits & 1 << 9 != 0,
            tag: bits & 1 << 10 != 0,
        })
    }
    fn len(&mut self) -> Step<u64> {
        let len = match self.int()? {
            -1 => {
                let (high, low) = (self.int()? as u32, self.int()? as u32);
                u64::from(high) << 32 | u64::from(low)
            }
            len => u64::try_from(len).map_err(|_| Stop::Why(DAMAGED))?,
        };
        // No vector of R is longer.
        match len <= 1 << 52 {
            true => Ok(len),
            false => Err(Stop::Why(DAMAGED)),
        }
    }
    fn skip_bytes(&mut self, n: u64) -> Step<()> {
        self.at.skip(n, self.text)
    }
    fn remember(&mut self, name: Option<Arc<str>>) -> Step<()> {
        if self.known.len() == 1 << 20 {
            return Err(Stop::Why(DAMAGED));
        }
        self.known.push(name);
        Ok(())
    }
    /// The name of a symbol, which is new or was there before.
    fn name(&mut self, item: Item) -> Step<Option<Arc<str>>> {
        let (known, native, text) = (&self.known, self.native, &mut *self.text);
        let name = self.at.untapped(|at| {
            let name = if item.kind == AGAIN {
                let n = match item.object {
                    0 => at.int(text)?,
                    n => n,
                };
                let n = usize::try_from(n).ok().and_then(|n| n.checked_sub(1));
                n.and_then(|n| known.get(n))
                    .ok_or(Stop::Why(DAMAGED))?
                    .clone()
            } else {
                let bits = at.int(text)?;
                let len = at.int(text)?;
                let len = usize::try_from(len.max(0)).unwrap_or(0);
                if bits as u8 != CHARS || len > 1 << 16 {
                    return Err(Stop::Why(DAMAGED));
                }
                let mut name = Vec::with_capacity(len);
                gather(at, text, len, &mut name)?;
                let name = utf8(&name, bits as u32 >> 12, native);
                Some(String::from_utf8_lossy(&name).into())
            };
            let instead = name.as_deref().unwrap_or("").as_bytes();
            let instead = [&(instead.len() as u32).to_le_bytes(), instead].concat();
            Ok((name, instead))
        })?;
        if item.kind == SYMBOL {
            self.remember(name.clone())?
        }
        Ok(name)
    }
    fn skip(&mut self, depth: u32) -> Step<()> {
        let item = self.item()?;
        self.body(item, depth)
    }
    /// Go past the rest of an item.
    fn body(&mut self, mut item: Item, depth: u32) -> Step<()> {
        if depth == DEPTH {
            return Err(Stop::Why(DEEP));
        }
        let depth = depth + 1;
        // What follows in a list of pairs is no deeper than its start.
        while let PAIRS | 3 | 5 | 6 | 17 = item.kind {
            if item.attributes {
                self.skip(depth)?
            }
            if item.tag {
                self.skip(depth)?
            }
            self.skip(depth)?;
            item = self.item()?
        }
        match item.kind {
            SYMBOL | AGAIN => return self.name(item).map(drop),
            // Names that stand for an environment, a package or something kept elsewhere.
            247..=249 => {
                if self.int()? != 0 {
                    return Err(Stop::Why(DAMAGED));
                }
                for _ in 0..self.len()? {
                    self.skip(depth)?
                }
                return self.remember(None);
            }
            241 | 242 | 250..=NOTHING => return Ok(()),
            // An environment: whether it is locked, and four items.
            4 => {
                self.int()?;
                self.remember(None)?;
                for _ in 0..4 {
                    self.skip(depth)?
                }
                return Ok(());
            }
            ALTERNATIVE => {
                for _ in 0..3 {
                    self.skip(depth)?
                }
                return Ok(());
            }
            21 => return Err(Stop::Why(CODE)),
            // A pointer, with two items.
            22 => {
                self.remember(None)?;
                self.skip(depth)?;
                self.skip(depth)?
            }
            23 => self.remember(None)?,
            CHARS => {
                let len = self.int()?;
                self.skip_bytes(len.max(0) as u64)?
            }
            7 | 8 | 24 => {
                let len = self.len()?;
                self.skip_bytes(len)?
            }
            LOGICAL | INT => {
                let len = self.len()?;
                self.skip_bytes(len * 4)?
            }
            REAL => {
                let len = self.len()?;
                self.skip_bytes(len * 8)?
            }
            15 => {
                let len = self.len()?;
                self.skip_bytes(len * 16)?
            }
            TEXTS | LIST | 20 => {
                for _ in 0..self.len()? {
                    self.skip(depth)?
                }
            }
            25 => {}
            _ => return Err(Stop::Why(DAMAGED)),
        }
        match item.attributes {
            true => self.skip(depth),
            false => Ok(()),
        }
    }
    /// Do something for every attribute, which has to go past its value.
    fn attributes(&mut self, mut each: impl FnMut(&mut Self, &str) -> Step<()>) -> Step<()> {
        loop {
            let item = self.item()?;
            if item.kind == NOTHING {
                return Ok(());
            }
            if item.kind != PAIRS || !item.tag {
                return Err(Stop::Why(DAMAGED));
            }
            if item.attributes {
                self.skip(0)?
            }
            let tag = self.item()?;
            if !matches!(tag.kind, SYMBOL | AGAIN) {
                return Err(Stop::Why(DAMAGED));
            }
            let name = self.name(tag)?.ok_or(Stop::Why(DAMAGED))?;
            each(self, &name)?
        }
    }
    /// The digest of an item, which this goes past.
    fn digest(&mut self) -> Step<[u8; 16]> {
        self.at.tap();
        self.skip(0)?;
        Ok(self.at.digest())
    }
    fn place(&mut self) -> Step<Option<Cursor>> {
        if self.at.packed() {
            self.marks += 1;
            if self.marks > SIDES {
                return Err(Stop::Why(WIDE));
            }
        }
        self.at.copy().map(Some)
    }
    fn column(&mut self) -> Step<Column> {
        self.vector(0)
    }
    fn vector(&mut self, depth: u32) -> Step<Column> {
        // If it is nested, its type is not in the digest, but all below it is.
        let item = self.item()?;
        let mut column = Column {
            name: Vec::new(),
            kind: Kind::Nested,
            stored: Stored::Nested,
            native: self.native,
            len: 0,
            mark: None,
            blocks: Vec::new(),
            levels: None,
            class: Vec::new(),
            others: BTreeMap::new(),
        };
        let numbers = |stored, size| Some((stored, size));
        let found = match item.kind {
            LOGICAL => numbers(Stored::Logical, 4),
            INT => numbers(Stored::Int, 4),
            REAL => numbers(Stored::Real, 8),
            _ => None,
        };
        if let Some((stored, size)) = found {
            column.stored = stored;
            column.len = self.len()?;
            column.mark = self.place()?;
            let mut left = column.len;
            while left != 0 {
                let some = left.min(ROWS);
                self.at.tap();
                self.skip_bytes(some * size)?;
                column.blocks.push(self.at.digest());
                left -= some
            }
        } else if item.kind == TEXTS {
            column.stored = Stored::Texts;
            column.len = self.len()?;
            column.mark = self.place()?;
            let mut left = column.len;
            while left != 0 {
                let some = left.min(ROWS);
                self.at.tap();
                for _ in 0..some {
                    let (_, len) = chars(&mut self.at, self.text)?;
                    self.skip_bytes(len.unwrap_or(0) as u64)?
                }
                column.blocks.push(self.at.digest());
                left -= some
            }
        } else if item.kind == ALTERNATIVE {
            self.alternative(&mut column, depth)?
        } else {
            self.at.tap();
            self.body(item, 0)?;
            column.blocks.push(self.at.digest());
            return Ok(column);
        }
        // They always follow the second kind, if only as nothing.
        if item.attributes || item.kind == ALTERNATIVE {
            self.attributes(|walk, name| {
                match name {
                    "class" => {
                        let class = walk.texts()?.ok_or(Stop::Why(DAMAGED))?;
                        column.class = words(class)
                    }
                    "levels" => column.levels = walk.texts()?.map(Arc::new),
                    _ => {
                        let digest = walk.digest()?;
                        column.others.insert(name.into(), digest);
                    }
                }
                Ok(())
            })?
        }
        let is = |name: &str| column.class.iter().any(|class| class == name);
        column.kind = match column.stored {
            Stored::Nested => Kind::Nested,
            Stored::Int if is("factor") => match column.levels {
                Some(_) => Kind::Factor,
                None => return Err(Stop::Why(LEVELS)),
            },
            Stored::Texts | Stored::IntTexts | Stored::StepTexts { .. } => Kind::Text,
            Stored::Logical => Kind::Logical,
            Stored::Real if is("integer64") => Kind::Long,
            _ if is("Date") => Kind::Date,
            _ if is("POSIXct") => Kind::Stamp,
            _ => Kind::Number,
        };
        Ok(column)
    }
    /// A vector that R keeps in another way than by its values. Its attributes follow.
    fn alternative(&mut self, column: &mut Column, depth: u32) -> Step<()> {
        if depth == 4 {
            return Err(Stop::Why(DEEP));
        }
        // What it is called, in which package, and its type.
        let pairs = self.item()?;
        let name = self.item()?;
        if pairs.kind != PAIRS
            || pairs.tag
            || pairs.attributes
            || !matches!(name.kind, SYMBOL | AGAIN)
        {
            return Err(Stop::Why(DAMAGED));
        }
        let name = self.name(name)?.ok_or(Stop::Why(DAMAGED))?;
        self.skip(0)?;
        let within = |walk: &mut Self| {
            let pairs = walk.item()?;
            if pairs.kind != PAIRS || pairs.tag || pairs.attributes {
                return Err(Stop::Why(DAMAGED));
            }
            let within = walk.vector(depth + 1)?;
            // Whether it is sorted, or how to write numbers.
            walk.skip(0)?;
            Ok(within)
        };
        match &*name {
            "compact_intseq" | "compact_realseq" => {
                let state = self.item()?;
                if state.kind != REAL || state.attributes || self.len()? != 3 {
                    return Err(Stop::Why(DAMAGED));
                }
                let mut next = || self.at.array(self.text).map(f64::from_be_bytes);
                let (len, first, step) = (next()?, next()?, next()?);
                if !(0.0..=(1u64 << 52) as f64).contains(&len) || len.fract() != 0.0 {
                    return Err(Stop::Why(DAMAGED));
                }
                column.len = len as u64;
                column.stored = Stored::Steps {
                    first,
                    step,
                    real: &*name == "compact_realseq",
                }
            }
            "wrap_integer" | "wrap_logical" | "wrap_real" | "wrap_string" => {
                *column = within(self)?
            }
            "deferred_string" => {
                let numbers = within(self)?;
                let whole = |v: f64| v.fract() == 0.0 && v.abs() <= f64::from(i32::MAX);
                column.stored = match numbers.stored {
                    Stored::Int => Stored::IntTexts,
                    // R writes a double as 1e+05 and an integer as 100000. Only for
                    // numbers below that this makes no difference.
                    Stored::Steps { first, step, .. }
                        if whole(first)
                            && whole(step)
                            && first.abs() + step.abs() * (numbers.len as f64) < 1e5 =>
                    {
                        Stored::StepTexts { first, step }
                    }
                    _ => Stored::Nested,
                };
                (column.len, column.mark, column.blocks) =
                    (numbers.len, numbers.mark, numbers.blocks)
            }
            _ => {
                self.at.tap();
                self.skip(0)?;
                column.blocks.push(self.at.digest())
            }
        }
        Ok(())
    }
    /// All texts of an attribute. None if they are too long or something else.
    fn texts(&mut self) -> Step<Option<Texts>> {
        let marks = self.marks;
        let column = self.vector(0)?;
        self.marks = marks;
        if column.kind != Kind::Text {
            return Ok(None);
        }
        let mut all = Vec::new();
        let mut size = 0;
        let mut active = None;
        let mut from = 0;
        while from < column.len && size <= TEXT {
            let to = column.len.min(from + ROWS);
            column.cells(&mut active, self.text, from..to, |_, _, text| {
                size += 32 + text.map_or(0, <[u8]>::len);
                if size <= TEXT {
                    all.push(text.map(<[u8]>::to_vec))
                }
            })?;
            from = to
        }
        Ok((size <= TEXT).then_some(all))
    }
}

impl<T: Text> Walk<'_, T> {
    pub(super) fn frame(mut self) -> Step<Frame> {
        let item = self.item()?;
        if item.kind != LIST || !item.attributes {
            return Err(Stop::Why(NO_FRAME));
        }
        let count = self.len()?;
        if count > super::super::layout::COLUMNS as u64 {
            return Err(Stop::Why(WIDE));
        }
        let mut columns = Vec::new();
        for _ in 0..count {
            columns.push(self.column()?)
        }
        let (mut names, mut class, mut rows) = (None, Vec::new(), None);
        let mut others = BTreeMap::new();
        self.attributes(|walk, name| {
            match name {
                "names" => names = walk.texts()?,
                "class" => class = walk.texts()?.map(words).unwrap_or_default(),
                "row.names" => rows = Some(walk.vector(0)?),
                _ => {
                    let digest = walk.digest()?;
                    others.insert(name.to_string(), digest);
                }
            }
            Ok(())
        })?;
        self.at.end(self.text)?;
        if !class.iter().any(|class| class == "data.frame") {
            return Err(Stop::Why(NO_FRAME));
        }
        let Some(names) = names else {
            return Err(Stop::Why(DAMAGED));
        };
        if names.len() != columns.len() {
            return Err(Stop::Why(DAMAGED));
        }
        for (column, name) in columns.iter_mut().zip(names) {
            column.name = name.unwrap_or_else(|| b"NA".into())
        }
        let Some(mut rows) = rows else {
            // pyreadr leaves out row.names when it writes an empty frame. Only
            // accept it when the columns themselves establish the row count.
            if columns.is_empty() || columns.iter().any(|c| c.len != 0) {
                return Err(Stop::Why(DAMAGED));
            }
            return Ok(Frame {
                rows: 0,
                columns,
                class,
                numbers: None,
                others,
            });
        };
        let mut count = rows.len;
        let mut numbers = None;
        match rows.stored {
            Stored::Int => {
                // Rows that are only counted have a missing number and their count.
                let mut first = Vec::new();
                if count == 2 {
                    rows.kind = Kind::Number;
                    rows.cells(&mut None, self.text, 0..2, |_, cell, _| {
                        first.push(match value(cell) {
                            Value::Real(v) => Some(v),
                            _ => None,
                        })
                    })?
                }
                match first[..] {
                    [None, Some(n)] => count = n.abs() as u64,
                    _ => {
                        let all: Vec<u8> = rows.blocks.concat();
                        let mut digest = [0; 16];
                        digest.copy_from_slice(&blake3::hash(&all).as_bytes()[..16]);
                        numbers = Some(digest)
                    }
                }
            }
            Stored::Steps { first, step, .. } if (first, step) != (1.0, 1.0) => {
                let mut digest = [0; 16];
                digest[..8].copy_from_slice(&first.to_le_bytes());
                digest[8..].copy_from_slice(&step.to_le_bytes());
                numbers = Some(digest)
            }
            Stored::Steps { .. } => {}
            _ if rows.kind == Kind::Text => {
                rows.name = b"row.names".into();
                rows.others.clear();
                columns.insert(0, rows)
            }
            _ => return Err(Stop::Why(DAMAGED)),
        }
        // No table of R is that long, and nobody waits for one that says so.
        if count > 1 << 40 {
            return Err(Stop::Why(DAMAGED));
        }
        for column in &mut columns {
            // A matrix, for example, has more values than there are rows.
            if column.len != count {
                (column.kind, column.stored, column.mark) = (Kind::Nested, Stored::Nested, None)
            }
        }
        Ok(Frame {
            rows: count,
            columns,
            class,
            numbers,
            others,
        })
    }
}
