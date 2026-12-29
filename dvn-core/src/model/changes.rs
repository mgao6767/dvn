//! Walk two sorted trees together. Emit each changed path once, in tree
//! order, without building a set of all paths or looking each one up again.
use super::{Id, Tree};
use std::cmp::Ordering;

pub(crate) fn changes<'a>(
    old: &'a Tree,
    new: &'a Tree,
) -> impl Iterator<Item = (&'a String, Option<Id>, Option<Id>)> {
    let mut old = old.iter().peekable();
    let mut new = new.iter().peekable();
    std::iter::from_fn(move || {
        loop {
            let order = match (old.peek(), new.peek()) {
                (Some((a, _)), Some((b, _))) => a.cmp(b),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => return None,
            };
            match order {
                Ordering::Less => {
                    let (path, id) = old.next()?;
                    return Some((path, Some(*id), None));
                }
                Ordering::Greater => {
                    let (path, id) = new.next()?;
                    return Some((path, None, Some(*id)));
                }
                Ordering::Equal => {
                    let (path, a) = old.next()?;
                    let (_, b) = new.next()?;
                    if a != b {
                        return Some((path, Some(*a), Some(*b)));
                    }
                }
            }
        }
    })
}

pub(crate) fn changed_paths<'a>(old: &'a Tree, new: &'a Tree) -> impl Iterator<Item = &'a String> {
    changes(old, new).map(|(path, _, _)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pair_of_small_trees_agrees_with_individual_lookups() {
        let paths = ["a", "a.csv", "b/c", "z"].map(String::from);
        // Each file is absent or has one of two IDs. Include duplicate contents.
        let trees: Vec<Tree> = (0..3usize.pow(paths.len() as u32))
            .map(|mut code| {
                let mut tree = Tree::new();
                for path in &paths {
                    let value = (code % 3) as u8;
                    code /= 3;
                    if value != 0 {
                        tree.insert(path.clone(), [value; 32]);
                    }
                }
                tree
            })
            .collect();
        for old in &trees {
            for new in &trees {
                let expected = paths.iter().filter_map(|path| {
                    let (a, b) = (old.get(path), new.get(path));
                    (a != b).then_some((path, a.copied(), b.copied()))
                });
                let mut counts = (0, 0, 0);
                for (_, a, b) in expected.clone() {
                    counts.0 += u64::from(a.is_none());
                    counts.1 += u64::from(a.is_some() && b.is_some());
                    counts.2 += u64::from(b.is_none());
                }
                assert_eq!(crate::repo::count(old, new), counts);
                assert!(changes(old, new).eq(expected));
            }
        }
    }
}
