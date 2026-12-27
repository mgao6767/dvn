//! Put the values of a leaf back into their rows. A list or a map has one
//! repetition level. A missing list, an empty list and a list with a missing
//! element have three different definition levels.
use super::{Answer, Cells, DAMAGED, Kind, LARGE, NESTED, Node, Place, Raw, Values, guarded};
use crate::json::{push_bytes, push_quoted, quote};

#[derive(Clone, PartialEq)]
pub(super) enum Shape {
    Member(i16, String),
    List(i16),
}

impl Shape {
    pub(super) fn of(path: &[Node<'_>]) -> Answer<Option<Self>> {
        let repeated = |n: &Node<'_>| n.says[2] == Some(2);
        let single = |n: &Node<'_>| matches!(n.says[2], None | Some(0 | 1));
        let level = |n: &Node<'_>| i16::from(n.says[2] == Some(1));
        match path {
            [leaf] if single(leaf) => Ok(None),
            [leaf] if repeated(leaf) => Ok(Some(Self::List(0))),
            [parent, leaf] if single(parent) && repeated(leaf) => {
                Ok(Some(Self::List(level(parent))))
            }
            [parent, group, leaf] if single(parent) && repeated(group) && single(leaf) => {
                Ok(Some(Self::List(level(parent))))
            }
            [parent, leaf] if single(parent) && single(leaf) => {
                let name = std::str::from_utf8(leaf.name).map_err(|_| DAMAGED)?;
                Ok(Some(Self::Member(level(parent), quote(name))))
            }
            _ => Err(NESTED),
        }
    }
}

/// The complete rows of a page. In version one the last list may go on in
/// the next page. Hold it back until its end is known.
pub(super) struct Batch {
    first: u64,
    // Empty slices are missing. Even an empty list has two bytes.
    text: String,
    ends: Vec<u32>,
    pending: Option<String>,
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
            + self.pending.as_ref().map_or(0, String::capacity)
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
        let list = matches!(shape, Shape::List(_));
        let parent = match *shape {
            Shape::List(level) | Shape::Member(level, _) => level,
        };
        if !values.bytes(c.length).1
            || open.count.is_some_and(|count| count != n)
            || defined.len() != if max == 0 { 0 } else { count }
            || repeated.len() != if list { count } else { 0 }
            || head
                .second
                .is_some_and(|(nulls, _, _)| n as u64 + nulls != head.values)
        {
            return Err(DAMAGED);
        }
        let mut ends = Vec::with_capacity(count + 2);
        ends.push(0);
        let mut text = String::new();
        if let Some(pending) = self.batch.take().and_then(|b| b.pending) {
            text = pending;
            ends.push(text.len() as u32)
        }
        let before = ends.len();
        let mut at = 0;
        for i in 0..count {
            let level = defined.get(i).copied().unwrap_or(0);
            let again = repeated.get(i).copied().unwrap_or(0);
            if !(0..=max).contains(&level) || !(0..=1).contains(&again) {
                return Err(DAMAGED);
            }
            if again == 0 && level < parent {
                ends.push(text.len() as u32);
                continue;
            }
            match shape {
                Shape::List(_) if again == 1 => {
                    ends.pop();
                    let start = *ends.last().ok_or(DAMAGED)? as usize;
                    if level <= parent || text.len() - start <= 2 || text.pop() != Some(']') {
                        return Err(DAMAGED);
                    }
                    text.push(',')
                }
                Shape::List(_) => text.push('['),
                Shape::Member(_, name) => {
                    text.push('{');
                    text.push_str(name);
                    text.push(':')
                }
            }
            if level == max {
                if at >= n {
                    return Err(DAMAGED);
                }
                values.at(at).append(c.kind, &mut text);
                at += 1
            } else if !list || level > parent {
                text.push_str("null")
            }
            text.push(if list { ']' } else { '}' });
            ends.push(text.len() as u32);
            if text.len() > limit {
                return Err(LARGE);
            }
        }
        if at != n
            || head
                .rows
                .is_some_and(|rows| rows != (ends.len() - before) as u64)
        {
            return Err(DAMAGED);
        }
        let last = self.at == self.end;
        let pending = if list && head.second.is_none() && !last && ends.len() > 1 {
            ends.pop();
            Some(text.split_off(*ends.last().ok_or(DAMAGED)? as usize))
        } else {
            None
        };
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
