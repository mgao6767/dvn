//! The path to one leaf of a Parquet schema. A list adds a repetition
//! level. An optional list or record adds a definition level.
use super::{Answer, DAMAGED, NESTED, Node, logical};
use crate::json::quote;

#[derive(Clone, PartialEq)]
pub(super) struct Shape {
    layers: Vec<Layer>,
    /// Position of the list at each repetition level, outermost first.
    lists: Vec<usize>,
}

#[derive(Clone, PartialEq)]
enum Layer {
    List { empty: i16 },
    Member { present: i16, name: String },
}

impl Shape {
    /// A record slot exists only above the innermost empty list.
    pub fn record_level(&self) -> Option<i16> {
        if let Layer::Member { .. } = self.layers.last()?
            && let Layer::List { empty } = self.layers[*self.lists.last()?]
        {
            return Some(empty + 1);
        }
        None
    }

    /// Some version two writers count null fields only where the list
    /// has an element. Check that count against the definition levels.
    pub fn counts(&self, defined: &[i16], slots: u64, total: u64) -> bool {
        slots == total
            || self.record_level().is_some_and(|record| {
                defined.iter().filter(|&&level| level >= record).count() as u64 == slots
            })
    }

    fn list(&mut self, empty: i16) {
        self.lists.push(self.layers.len());
        self.layers.push(Layer::List { empty });
    }

    pub fn of(path: &[Node<'_>]) -> Answer<Option<Self>> {
        let repeated = |n: &Node<'_>| n.says[2] == Some(2);
        let single = |n: &Node<'_>| matches!(n.says[2], None | Some(0 | 1));
        let level = |n: &Node<'_>| i16::from(n.says[2] == Some(1));
        let mut shape = Self {
            layers: Vec::new(),
            lists: Vec::new(),
        };
        let mut rest = match path {
            [leaf] if single(leaf) => return Ok(None),
            [leaf] if repeated(leaf) => {
                shape.list(0);
                return Ok(Some(shape));
            }
            [parent, leaf] if single(parent) && repeated(leaf) => {
                shape.list(level(parent));
                return Ok(Some(shape));
            }
            [.., leaf] if single(leaf) => path,
            _ => return Err(NESTED),
        };
        let mut defined = 0;
        while let [parent, child, ..] = rest {
            if !single(parent) {
                return Err(NESTED);
            }
            defined += level(parent);
            if repeated(child) {
                // A single repeated group may also be a map. Only
                // descend through groups explicitly marked as lists.
                if path.len() > 3
                    && parent.says[3] != Some(3)
                    && !matches!(logical(parent.logical), Some((3, _)))
                {
                    return Err(NESTED);
                }
                shape.list(defined);
                defined += 1;
                rest = &rest[2..];
            } else {
                if parent.says[3].is_some() || !parent.logical.is_empty() {
                    return Err(NESTED);
                }
                let name = quote(std::str::from_utf8(child.name).map_err(|_| DAMAGED)?);
                shape.layers.push(Layer::Member {
                    present: defined,
                    name,
                });
                rest = &rest[1..];
            }
        }
        Ok(Some(shape))
    }

    /// Close all layers except those through the list that continues.
    /// An empty or missing list cannot continue on the next value.
    pub fn close(
        &self,
        text: &mut String,
        depth: &mut usize,
        again: usize,
        level: i16,
    ) -> Answer<()> {
        let keep = if again == 0 {
            0
        } else {
            let i = *self.lists.get(again - 1).ok_or(DAMAGED)?;
            if i >= *depth || !matches!(self.layers[i], Layer::List { empty } if level > empty) {
                return Err(DAMAGED);
            }
            i + 1
        };
        for layer in self.layers[keep..*depth].iter().rev() {
            text.push(match layer {
                Layer::List { .. } => ']',
                Layer::Member { .. } => '}',
            });
        }
        *depth = keep;
        Ok(())
    }

    /// Open the rest of the path. A missing parent ends it early.
    /// At the top level an empty slice stands for a missing cell.
    pub fn open(&self, text: &mut String, depth: &mut usize, level: i16, has_value: bool) {
        for layer in &self.layers[*depth..] {
            match layer {
                Layer::List { empty } if level > *empty => text.push('['),
                Layer::List { empty } if level == *empty => {
                    text.push_str("[]");
                    return;
                }
                Layer::Member { present, name } if level >= *present => {
                    text.push('{');
                    text.push_str(name);
                    text.push(':');
                }
                _ => {
                    if *depth > 0 {
                        text.push_str("null");
                    }
                    return;
                }
            }
            *depth += 1;
        }
        if *depth > 0 && !has_value {
            text.push_str("null");
        }
    }
}
