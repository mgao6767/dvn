use super::{Called, Names};
use crate::{DiffOptions, Error, Result};
use std::borrow::Cow;

impl Names {
    /// Note the columns of the old and of the new version of a file, by their places.
    pub(super) fn see(
        &mut self,
        opts: &DiffOptions,
        file: &str,
        (old, new): (&[String], &[String]),
    ) {
        if old.is_empty() && new.is_empty() {
            return;
        }
        self.file.get_or_insert_with(|| {
            let gone = old.iter().filter(|name| !new.contains(name));
            (file.into(), new.iter().chain(gone).cloned().collect())
        });
        for (n, (was, now)) in opts.rename.iter().enumerate() {
            let has = [!named(was, old).is_empty(), !named(now, new).is_empty()];
            let found = self.renamed.entry(n).or_default();
            found[0] |= has[0];
            found[1] |= has[1];
            found[2] |= has[0] && has[1]
        }
    }
    /// Say if a name was not found in any of the files.
    pub fn check(&self, opts: &DiffOptions) -> Result<()> {
        let Some((file, all)) = &self.file else {
            return Ok(());
        };
        let mut wanted = opts.changed_in.iter().chain(&opts.columns).chain(&opts.key);
        if let Some(name) = wanted.find(|name| !self.found.contains(*name)) {
            return Err(unknown(name, file, all));
        }
        for (n, (was, now)) in opts.rename.iter().enumerate() {
            match self.renamed.get(&n).copied().unwrap_or_default() {
                [_, _, true] => {}
                [false, ..] => return Err(unknown(was, file, all)),
                [_, false, _] => return Err(unknown(now, file, all)),
                _ => {
                    return Err(Error::invalid(format!(
                        "no file has the column {was:?} in its old version and {now:?} in the new one"
                    ))
                    .named("unknown-column"));
                }
            }
        }
        Ok(())
    }
}

/// That no table has such a column. `all` are the columns of `file`.
pub(crate) fn unknown(name: &str, file: &str, all: &[String]) -> Error {
    let mut text = format!("no table has a column {name:?}");
    let near = all.iter().find(|other| plain(other) == plain(name));
    // A name with a comma that was taken for several.
    let within = all.iter().find(|other| resembles(name, other));
    if let Some(near) = near {
        text.push_str(&format!(". There is {:?}", bare(near)))
    } else if let Some(name) = within {
        text.push_str(&format!(
            ". A name with a comma goes between double quotes: {}",
            join(&[bare(name).into_owned()])
        ))
    }
    Error::invalid(text).named("unknown-column").next(
        "list the columns",
        format!("dvn show --limit 0 --full -- {}", crate::word(file)),
    )
}
pub(super) fn plain(name: &str) -> String {
    bare(name).trim().to_lowercase()
}

/// Whether someone who asks for a column most likely means this one: they look the same, or
/// one is part of the other, which has a comma.
fn resembles(wanted: &str, name: &str) -> bool {
    let (wanted, name) = (plain(wanted), plain(name));
    wanted == name || name.contains(',') && name.split(',').any(|part| part.trim() == wanted)
}

/// Whether these values of a first line are names, because one that is asked for is among
/// them. A number stands for a column and is no name, unless there are not that many.
pub(crate) fn names_among<'a>(
    mut wanted: impl Iterator<Item = &'a String>,
    line: &[Vec<u8>],
) -> bool {
    let line = line.iter().map(|value| String::from_utf8_lossy(value));
    let line: Vec<_> = line.collect();
    wanted.any(|name| {
        !name.parse().is_ok_and(|n: usize| n <= line.len())
            && line.iter().any(|value| resembles(name, value))
    })
}

/// A name without the quotes that a file of text may have around it.
pub(crate) fn bare(name: &str) -> Cow<'_, str> {
    let inner = name.strip_prefix('"').and_then(|n| n.strip_suffix('"'));
    match inner {
        Some(inner) if inner.contains("\"\"") => inner.replace("\"\"", "\"").into(),
        Some(inner) => inner.into(),
        None => name.into(),
    }
}

/// The names in a list as an option takes it: a comma is between two of them, and one that
/// holds a comma or starts with a quote is between double quotes, as in a CSV file.
#[doc(hidden)]
pub fn split_names(text: &str) -> std::result::Result<Vec<String>, String> {
    let mut names = Vec::new();
    let mut rest = text;
    loop {
        let name = match rest.strip_prefix('"') {
            None => {
                let name = rest.split(',').next().unwrap_or_default();
                rest = &rest[name.len()..];
                if name.is_empty() {
                    return Err("a name is missing beside a comma".into());
                }
                name.to_string()
            }
            Some(quoted) => {
                let mut name = String::new();
                rest = quoted;
                loop {
                    let Some((part, after)) = rest.split_once('"') else {
                        return Err("a double quote is not closed".into());
                    };
                    name.push_str(part);
                    rest = after;
                    match after.strip_prefix('"') {
                        Some(after) => {
                            name.push('"');
                            rest = after
                        }
                        None => break,
                    }
                }
                name
            }
        };
        names.push(name);
        match rest.strip_prefix(',') {
            Some(after) => rest = after,
            None if rest.is_empty() => return Ok(names),
            None => return Err("a comma is missing after a double quote".into()),
        }
    }
}

/// The same list as one text.
pub(crate) fn join(names: &[String]) -> String {
    let quoted =
        |name: &String| match name.contains(',') || name.starts_with('"') || name.is_empty() {
            true => format!("\"{}\"", name.replace('"', "\"\"")),
            false => name.clone(),
        };
    names.iter().map(quoted).collect::<Vec<_>>().join(",")
}
fn exact<S: AsRef<str>>(wanted: &str, names: &[S]) -> Vec<usize> {
    let is = |name: &str| name == wanted || bare(name) == wanted;
    (0..names.len())
        .filter(|&n| is(names[n].as_ref()))
        .collect()
}
fn numbered(wanted: &str, count: usize) -> Vec<usize> {
    let n = wanted.parse().ok().filter(|n| (1..=count).contains(n));
    n.map(|n| n - 1).into_iter().collect()
}

/// The places of the columns with this name or, where it is no name, this number.
pub(crate) fn named<S: AsRef<str>>(wanted: &str, names: &[S]) -> Vec<usize> {
    match exact(wanted, names) {
        found if found.is_empty() => numbered(wanted, names.len()),
        found => found,
    }
}

/// The same among the columns of two versions, where a column also goes by its old name.
pub(crate) fn find(wanted: &str, columns: &[Called]) -> Vec<usize> {
    for old in [false, true] {
        let name = |c: &Called| if old { &c.old } else { &c.name }.clone();
        let (places, names): (Vec<usize>, Vec<String>) = columns
            .iter()
            .enumerate()
            .filter_map(|(n, c)| Some((n, name(c)?)))
            .unzip();
        let found = exact(wanted, &names);
        if !found.is_empty() {
            return found.into_iter().map(|n| places[n]).collect();
        }
    }
    numbered(wanted, columns.len())
}

/// The columns that `DiffOptions::rename` pairs, by their places in the old and in the new
/// version, or why it cannot.
pub(crate) fn renames(
    opts: &DiffOptions,
    old: &[String],
    new: &[String],
) -> std::result::Result<Vec<(usize, usize)>, String> {
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (was, now) in &opts.rename {
        let (i, j) = (named(was, old), named(now, new));
        for (name, found) in [(was, &i), (now, &j)] {
            if found.len() > 1 {
                return Err(several(name));
            }
        }
        let (&[i], &[j]) = (&i[..], &j[..]) else {
            continue;
        };
        if let Some(pair) = pairs.iter().find(|pair| pair.0 == i || pair.1 == j) {
            let name = if pair.0 == i { was } else { now };
            return Err(format!("--rename takes the column {name:?} twice"));
        }
        pairs.push((i, j))
    }
    Ok(pairs)
}

/// Why a name does not do.
pub(crate) fn several(name: &str) -> String {
    format!("several columns are called {name:?}, so give the number of one")
}

/// How to compare a column that came with one that went, given their names, as they are
/// shown, and numbers. The number stands for a name that is hard to type or was escaped.
pub(crate) fn hint(old: (&str, usize), new: (&str, usize)) -> String {
    let word = |(name, n): (&str, usize)| {
        let name = bare(name);
        let hard = ['\\', '"', char::REPLACEMENT_CHARACTER];
        match name.is_empty() || name.starts_with('-') || name.contains(hard) {
            true => (n + 1).to_string(),
            false => crate::word(&name),
        }
    };
    format!(
        "to compare them as one column: --rename {} {}",
        word(old),
        word(new)
    )
}
