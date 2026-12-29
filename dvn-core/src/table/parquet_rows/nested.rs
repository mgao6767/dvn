//! Put the values of a leaf back into their rows. Each list adds a repetition
//! level. A missing list, an empty list and a list with a missing element
//! have three different definition levels.
use super::{Answer, Cells, DAMAGED, Kind, LARGE, Place, Raw, Values, guarded};
use crate::json::{push_bytes, push_quoted};

/// The complete rows of a page. In version one the last list may go on in
/// the next page. Hold it back until its end is known.
pub(super) struct Batch {
    first: u64,
    // Empty slices are missing. Even an empty list has two bytes.
    text: String,
    ends: Vec<u32>,
    pending: Option<(String, usize)>,
}

impl Batch {
    pub(super) fn cell(&self, row: u64) -> Option<&str> {
        let n = (row - self.first) as usize;
        let text = &self.text[self.ends[n] as usize..self.ends[n + 1] as usize];
        (!text.is_empty()).then_some(text)
    }
    pub(super) fn size(&self) -> usize {
        self.text.capacity()
            + self.ends.capacity() * size_of::<u32>()
            + self.pending.as_ref().map_or(0, |(text, _)| text.capacity())
    }
}

impl Place {
    pub(super) fn collect(&mut self, c: &Cells, end: u64, limit: usize) -> Answer<()> {
        let open = self.open.as_mut().ok_or(DAMAGED)?;
        let (head, _) = self.page.as_ref().ok_or(DAMAGED)?;
        let shape = c.shape.as_ref().ok_or(DAMAGED)?;
        let count = head.values as usize;
        // The reader gives whole records, possibly a single list as long as the
        // page. Bound the levels, decoded values and row pointers before asking.
        if count > limit / 64 || head.encoding == 7 && count > open.step {
            return Err(LARGE);
        }
        let (mut defined, mut repeated) = (Vec::new(), Vec::new());
        let mut values = Values::new(c.stored);
        let (_, n) =
            guarded(|| values.read(&mut open.reader, count, &mut defined, Some(&mut repeated)))?;
        let max = c.say.max_def_level();
        let list = c.say.max_rep_level() > 0;
        if !values.bytes(c.length).1
            || open.count.is_some_and(|count| count != n)
            || defined.len() != if max == 0 { 0 } else { count }
            || repeated.len() != if list { count } else { 0 }
            || head
                .second
                .is_some_and(|(nulls, _, _)| !shape.counts(&defined, n as u64 + nulls, head.values))
        {
            return Err(DAMAGED);
        }
        let mut ends = Vec::with_capacity(count + 2);
        ends.push(0);
        let pending = self.batch.take().and_then(|b| b.pending);
        let mut started = pending.is_some();
        let (mut text, mut depth) = pending.unwrap_or_default();
        // A row carried over from the previous page started there.
        let mut rows = 0;
        let mut at = 0;
        for i in 0..count {
            let level = defined.get(i).copied().unwrap_or(0);
            let again = repeated.get(i).copied().unwrap_or(0) as usize;
            if !(0..=max).contains(&level) {
                return Err(DAMAGED);
            }
            shape.close(&mut text, &mut depth, again, level)?;
            if again == 0 {
                rows += 1;
                if started {
                    ends.push(text.len() as u32);
                }
                started = true;
            } else {
                text.push(',');
            }
            shape.open(&mut text, &mut depth, level, level == max);
            if level == max {
                if at >= n {
                    return Err(DAMAGED);
                }
                values.at(at).append(c.kind, &mut text);
                at += 1;
            }
            if text.len() + depth > limit {
                return Err(LARGE);
            }
        }
        let last = self.at == self.end;
        let pending = if list && head.second.is_none() && !last && started {
            Some((text.split_off(*ends.last().ok_or(DAMAGED)? as usize), depth))
        } else {
            if started {
                shape.close(&mut text, &mut depth, 0, 0)?;
                ends.push(text.len() as u32);
            }
            None
        };
        if at != n || head.rows.is_some_and(|count| count != rows) {
            return Err(DAMAGED);
        }
        let first = self.rows.end;
        self.rows = first..first + (ends.len() - 1) as u64;
        if self.rows.end > end || last && self.rows.end != end {
            return Err(DAMAGED);
        }
        self.batch = Some(Batch {
            first,
            text,
            ends,
            pending,
        });
        Ok(())
    }
}

impl Values {
    fn at(&self, i: usize) -> Raw<'_> {
        match self {
            Self::Bool(v) => Raw::Bool(v[i]),
            Self::Short(v) => Raw::Short(v[i]),
            Self::Long(v) => Raw::Long(v[i]),
            Self::Old(v) => Raw::Old(&v[i]),
            Self::Single(v) => Raw::Single(v[i]),
            Self::Double(v) => Raw::Double(v[i]),
            Self::Bytes(v) => Raw::Bytes(v[i].data()),
            Self::Fixed(v) => Raw::Bytes(v[i].data()),
        }
    }
}

impl Raw<'_> {
    fn append(&self, kind: Kind, out: &mut String) {
        match kind {
            Kind::Text | Kind::Bytes => push_bytes(out, self.bytes()),
            Kind::Bool | Kind::Int | Kind::Unsigned | Kind::Decimal { .. } => {
                out.push_str(&self.show(kind, false))
            }
            Kind::Single | Kind::Half | Kind::Double if self.real().is_finite() => {
                out.push_str(&super::plain(self.real(), self.real()))
            }
            _ => push_quoted(out, &self.show(kind, false)),
        }
    }
}
