//! What `diff` says about one file: a line that names it with all counts, then the rows
//! that were asked for, then what was left out and how to see it.
use crate::{
    DiffOptions, Error, FileState, Profile, Result,
    diff::Change,
    format::{Id, hex},
    found::{ColumnDiff, DiffItem, FileDiff, RowCounts, RowDiff, Sink, give},
    json::Object,
    list::Kept,
    paint::Paint,
    rows::group,
    table::show::{self, Column, Left, Look, Table},
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

/// Two versions of a file, or two files.
pub(crate) struct Head {
    pub kind: &'static str,
    /// What to call them. A file with versions has one name, the second.
    pub names: (Option<String>, String),
    pub ids: (Option<Id>, Option<Id>),
    pub profiles: (Profile, Profile),
    pub sizes: (u64, u64),
    /// Which side is not held here: `old`, `new` or `both`.
    pub not_held: Option<&'static str>,
}
impl Head {
    fn bytes(&self) -> String {
        let (old, new) = self.sizes;
        match self.kind {
            "added" => format!("{} bytes", group(new)),
            "removed" => format!("{} bytes", group(old)),
            _ => format!("{} -> {} bytes", group(old), group(new)),
        }
    }
}
/// What a column is, for a program.
#[derive(Default)]
pub(crate) struct About {
    /// None if the file does not name its columns.
    pub name: Option<String>,
    /// Its name in the old version, if it was given as another one.
    pub old_name: Option<String>,
    /// Its type in the old and in the new version, if the format has types.
    pub types: (Option<&'static str>, Option<&'static str>),
    /// Rows in which it changed, if both versions have it and it was compared.
    pub changed: Option<u64>,
    /// With a tolerance: rows in which it differs by no more than that, and its largest
    /// difference if there is any.
    pub within: Option<u64>,
    pub largest: Option<f64>,
}
impl About {
    fn called(&self) -> Called {
        Called {
            name: self.name.clone(),
            old: self.old_name.clone(),
        }
    }
}
/// What a column is called.
pub(crate) struct Called {
    pub name: Option<String>,
    /// As in `About`.
    pub old: Option<String>,
}
pub(crate) struct Counts {
    pub added: u64,
    pub removed: u64,
    pub changed: u64,
}
/// What is known before the first row is shown.
#[derive(Default)]
pub(crate) struct Summary {
    /// The format of both versions, or of the new one.
    pub format: &'static str,
    /// How the versions were compared: `rows`, `columns`, `bytes` or `none`.
    pub compared: &'static str,
    /// The line that names the file, after its name.
    pub told: String,
    pub counts: Option<Counts>,
    /// Rows of both versions, if they are known.
    pub rows: Option<(u64, u64)>,
    pub columns: Vec<(Column, About)>,
    /// Which columns changed how often, for a person.
    pub changed_in: Option<String>,
    pub notes: Vec<String>,
}
/// Which columns were found under the names that were asked for.
#[derive(Default)]
pub(crate) struct Names {
    /// The first file with columns, and those.
    file: Option<(String, Vec<String>)>,
    found: BTreeSet<String>,
    /// For each pair of `DiffOptions::rename` whether a file had the old name, the new one,
    /// and both.
    renamed: BTreeMap<usize, [bool; 3]>,
}
impl Names {
    /// Note the columns of the old and of the new version of a file, by their places.
    fn see(&mut self, opts: &DiffOptions, file: &str, (old, new): (&[String], &[String])) {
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
fn plain(name: &str) -> String {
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

/// One file of a comparison, and where to write what is found.
pub(crate) struct Report<'a> {
    pub out: &'a mut dyn Sink<DiffItem>,
    pub opts: &'a DiffOptions,
    pub look: Look,
    pub head: Head,
    pub names: &'a mut Names,
    /// Whether changes were left out.
    pub partial: bool,
    /// Why rows are not compared, if the reason names something in the file.
    pub refused: Option<String>,
    /// Memory that may be used.
    pub room: usize,
}
impl Report<'_> {
    /// The columns of which one has to differ. None if any change will do.
    pub fn within(opts: &DiffOptions, columns: &[Called]) -> Option<Vec<usize>> {
        let all = opts.changed_in.iter().flat_map(|name| find(name, columns));
        (!opts.changed_in.is_empty()).then(|| all.collect())
    }
    /// The columns to show, out of all.
    pub fn choose(&mut self, columns: &[(Column, About)]) -> Vec<usize> {
        let opts = self.opts;
        let side = |new: bool| -> Vec<String> {
            let name = |(place, c): &(Column, About)| {
                let old = c.old_name.as_ref().filter(|_| !new);
                let name = old.or(c.name.as_ref()).cloned().unwrap_or_default();
                Some((if new { place.new } else { place.old }?, name))
            };
            let mut all: Vec<_> = columns.iter().filter_map(name).collect();
            all.sort_unstable();
            all.into_iter().map(|(_, name)| name).collect()
        };
        self.names
            .see(opts, &self.head.names.1, (&side(false), &side(true)));
        let names: Vec<_> = columns.iter().map(|(_, c)| c.called()).collect();
        for name in opts.changed_in.iter().chain(&opts.columns).chain(&opts.key) {
            if !find(name, &names).is_empty() {
                self.names.found.insert(name.clone());
            }
        }
        if opts.columns.is_empty() {
            return (0..columns.len()).collect();
        }
        let wanted = opts.columns.iter().flat_map(|name| find(name, &names));
        let mut chosen: Vec<usize> = wanted.collect();
        chosen.sort_unstable();
        chosen.dedup();
        chosen
    }
    /// Note what the columns of a file are called whose rows are then not compared.
    pub fn refuse(&mut self, columns: &[Called], sides: (&[String], &[String]), why: String) {
        let opts = self.opts;
        self.names.see(opts, &self.head.names.1, sides);
        for name in opts.changed_in.iter().chain(&opts.columns).chain(&opts.key) {
            if !find(name, columns).is_empty() {
                self.names.found.insert(name.clone());
            }
        }
        self.refused = Some(why)
    }
    pub fn label(&self) -> String {
        let show = |name: &str| crate::rows::show(name.as_bytes(), usize::MAX);
        match &self.head.names {
            (Some(old), new) => format!("{} -> {}", show(old), show(new)),
            (None, name) => show(name),
        }
    }
    /// The line that names the file, for a person.
    pub fn title(&mut self, what: &str) -> Result<()> {
        let kind = self.head.kind;
        let line = format!("{kind}  {}  {what}", self.label());
        Ok(writeln!(
            self.out,
            "{}",
            Paint(self.look.color).title(kind, &line)
        )?)
    }
    /// The same for a program that wants no rows, to which more can be added.
    pub fn object(&self) -> Object {
        let mut line = Object::new("file");
        line.text("path", &self.head.names.1);
        if let Some(old) = &self.head.names.0 {
            line.text("old_path", old);
        }
        line.text("change", self.head.kind);
        let ids = (
            self.head.ids.0.map(|i| hex(&i)),
            self.head.ids.1.map(|i| hex(&i)),
        );
        line.maybe("old_id", ids.0.as_deref())
            .maybe("new_id", ids.1.as_deref());
        if self.head.profiles.0 == Profile::Fixed {
            line.text("old_id_profile", "fixed");
        }
        if self.head.profiles.1 == Profile::Fixed {
            line.text("new_id_profile", "fixed");
        }
        line.number("old_bytes", self.head.sizes.0)
            .number("new_bytes", self.head.sizes.1);
        if let Some(side) = self.head.not_held {
            line.text("not_held", side);
        }
        line
    }
    /// Say that a side is not held here, instead of what differs.
    pub fn absent(&mut self) -> Result<()> {
        let told = "not held here";
        if self.opts.plain() {
            let summary = Summary {
                compared: "none",
                told: told.into(),
                ..Summary::default()
            };
            return self.begin(&summary, &[], (0, 0));
        }
        match self.opts.json {
            true => Ok(writeln!(self.out, "{}", self.object().line())?),
            false => self.title(&format!("{told} ({})", self.head.bytes())),
        }
    }
    /// Say all that is known before the rows. `chosen` are the columns that are shown.
    pub fn begin(
        &mut self,
        summary: &Summary,
        chosen: &[usize],
        (matching, shown): (u64, u64),
    ) -> Result<()> {
        if !self.opts.json {
            let sizes = self.head.bytes();
            self.title(&match summary.told.is_empty() {
                true => sizes,
                false => format!("{} ({sizes})", summary.told),
            })?;
            let changed = summary.changed_in.iter();
            for text in changed.chain(&summary.notes) {
                self.look.note(self.out, text)?
            }
            return Ok(());
        }
        let columns: Vec<Column> = chosen.iter().map(|&c| summary.columns[c].0).collect();
        let places = (show::order(&columns, false), show::order(&columns, true));
        let columns = chosen.iter().map(|&c| {
            let (column, about) = &summary.columns[c];
            // Where its value is in the lists of the rows below.
            let place = |at: Option<usize>, places: &[usize]| places.binary_search(&at?).ok();
            ColumnDiff {
                name: about.name.clone(),
                old: place(column.old, &places.0),
                new: place(column.new, &places.1),
                moved: column.moved,
                old_type: about.types.0,
                new_type: about.types.1,
                changed: about.changed,
                old_name: about.old_name.clone(),
                within: about.within,
                largest: about.largest.map(|n| n.to_string()),
            }
        });
        let Head {
            kind,
            names,
            ids,
            profiles,
            sizes,
            not_held,
        } = &self.head;
        let file = FileDiff {
            path: names.1.clone(),
            old_path: names.0.clone(),
            state: match *kind {
                "added" => FileState::Added,
                "removed" => FileState::Removed,
                _ => FileState::Modified,
            },
            old_id: ids.0.map(|id| hex(&id)),
            new_id: ids.1.map(|id| hex(&id)),
            old_id_profile: ids.0.map(|_| profiles.0),
            new_id_profile: ids.1.map(|_| profiles.1),
            old_bytes: sizes.0,
            new_bytes: sizes.1,
            not_held: *not_held,
            format: Some(summary.format).filter(|format| !format.is_empty()),
            compared: summary.compared,
            rows: summary.rows,
            counts: summary.counts.as_ref().map(|c| RowCounts {
                added: c.added,
                removed: c.removed,
                changed: c.changed,
                matching,
                shown,
            }),
            columns: columns.collect(),
            notes: summary.notes.clone(),
        };
        if let Some(each) = self.out.each() {
            return give(each, DiffItem::File(file));
        }
        Ok(writeln!(self.out, "{}", file.json())?)
    }
    /// How rows leave this report, if not as a table that fits the width.
    pub fn form(&mut self) -> Form {
        match self.out.each().is_some() {
            true => Form::Items,
            false if self.opts.json => Form::Json,
            false => Form::Full,
        }
    }
    /// Say what was left out, and how to see it. `rows` are all changes of the file, of
    /// which `shown` were listed from `first` to `last`, and `more` are still to come.
    /// `silent` changes are not listed because only their line break differs.
    pub fn finish(&mut self, rows: u64, listed: Listed, left: Left) -> Result<()> {
        let Listed {
            shown,
            matching,
            ends,
            more,
            silent,
            condensed,
        } = listed;
        self.partial |= shown < rows;
        if self.opts.json {
            return Ok(());
        }
        let mut say = |text: String| self.look.note(self.out, &text);
        let opts = self.opts;
        let filter = [
            opts.only.map(|only| format!("--only {}", only.name())),
            (!opts.changed_in.is_empty())
                .then(|| format!("--changed-in {}", crate::word(&join(&opts.changed_in)))),
        ];
        let filter: Vec<String> = filter.into_iter().flatten().collect();
        let filter = filter.join(" ");
        // The numbers of the changes hold only for rows that are paired in the same way.
        let how = opts.how();
        if !filter.is_empty() {
            let (matching, rows) = (group(matching), group(rows));
            say(format!("{matching} of {rows} changes match {filter}"))?
        }
        let after = ends.map_or(opts.changes.map_or(1, |c| c.0), |(_, last)| last + 1);
        let next = match (more, &filter[..]) {
            (0, _) => String::new(),
            (_, "") => {
                let size = match opts.changes {
                    Some((from, to)) if to < rows => to.saturating_sub(from) + 1,
                    _ if condensed || shown == 0 => PAGE,
                    _ => shown,
                };
                let to = rows.min((after - 1).saturating_add(size));
                format!(". Next: --changes {}{how}", range(after, to))
            }
            _ => format!(". Next: --changes {after}: {filter}{how}"),
        };
        match ends {
            Some((first, last)) if shown + silent < rows && filter.is_empty() => {
                let (span, rows) = (span("change", first, last), group(rows));
                say(format!("{span} of {rows}{next}"))?
            }
            Some(_) if !next.is_empty() => say(format!("{} of them shown{next}", group(shown)))?,
            None if more != 0 && rows == 1 => say(format!("0 of 1 change shown{next}"))?,
            None if more != 0 => say(format!("0 of {} changes shown{next}", group(rows)))?,
            None if matching != 0 && opts.changes.is_some() => say(format!(
                "no change in this range; there are {}",
                group(rows)
            ))?,
            _ => {}
        }
        if silent != 0 {
            let s = if silent == 1 { " is" } else { "s are" };
            say(format!(
                "{} change{s} of the line break only and not listed: --full",
                group(silent)
            ))?
        }
        let mut parts = Vec::new();
        if left.values != 0 {
            let s = if left.values == 1 { "" } else { "s" };
            parts.push(format!("{} value{s} shortened", group(left.values)))
        }
        let (columns, changed) = left.columns;
        if columns != 0 {
            let s = if columns == 1 { "" } else { "s" };
            let mut text = format!("{} column{s} left out", group(columns as u64));
            if changed != 0 {
                text.push_str(&format!(", {} with changes", group(changed as u64)))
            }
            parts.push(text)
        }
        if !parts.is_empty() {
            say(format!("{}: --full", parts.join(", ")))?
        }
        if more > MANY {
            say("to search all changes, write them to a file once: --json > changes.jsonl".into())?
        }
        Ok(())
    }
}
/// A number of files.
pub(crate) fn files(count: u64) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{} file{s}", group(count))
}
/// A range as an option takes it.
pub(crate) fn range(first: u64, last: u64) -> String {
    match first == last {
        true => first.to_string(),
        false => format!("{first}:{last}"),
    }
}
/// A range for a person.
pub(crate) fn span(what: &str, first: u64, last: u64) -> String {
    match first == last {
        true => format!("{what} {}", group(first)),
        false => format!("{what}s {} to {}", group(first), group(last)),
    }
}
/// Changes on a page, if nothing else is asked for.
pub(crate) const PAGE: u64 = 100;
/// So many changes are not read page by page.
const MANY: u64 = 10_000;
/// How much of the changes of a file was listed.
pub(crate) struct Listed {
    pub shown: u64,
    pub matching: u64,
    /// The first and the last number.
    pub ends: Option<(u64, u64)>,
    pub more: u64,
    pub silent: u64,
    pub condensed: bool,
}
impl Listed {
    pub fn new(kept: &Kept, silent: u64) -> Self {
        Self {
            shown: 0,
            matching: kept.matching,
            ends: None,
            more: kept.after(),
            silent,
            condensed: false,
        }
    }
    /// Note that these changes were listed.
    pub fn add(&mut self, entries: &[crate::list::Entry]) {
        if let (Some(first), Some(last)) = (entries.first(), entries.last()) {
            self.shown += entries.len() as u64;
            self.ends = Some((self.ends.map_or(first.n, |ends| ends.0), last.n))
        }
    }
}
/// Changes that are read and shown at a time, and those that one worker writes in full.
pub(crate) const BATCH: usize = 1 << 16;
const JOB: usize = 1024;
/// Bytes of rows that one worker writes at a time.
const BYTES: u64 = 1 << 20;
/// Parts of a batch for the workers. `bytes` tells how long the rows of a change are.
pub(crate) fn jobs(count: usize, bytes: impl Fn(usize) -> u64) -> Vec<std::ops::Range<usize>> {
    let mut jobs = Vec::new();
    let (mut from, mut size) = (0, 0);
    for n in 0..count {
        size += bytes(n);
        if n + 1 - from == JOB || size >= BYTES || n + 1 == count {
            jobs.push(from..n + 1);
            (from, size) = (n + 1, 0)
        }
    }
    jobs
}
/// Write rows in full, or for a program.
pub(crate) fn write(
    table: &mut impl Table,
    label: &str,
    (form, look): (Form, &Look),
) -> Result<Made> {
    let mut out = Vec::new();
    match form {
        Form::Items => return Ok(Made::Items(show::changes(table)?)),
        Form::Json => show::print_json(table, label, &mut out)?,
        Form::Full => show::print_full(table, label, look, &mut out)?,
    }
    Ok(Made::Text(out))
}
#[derive(Clone, Copy)]
pub(crate) enum Form {
    Full,
    Json,
    Items,
}
/// Some rows on their way out.
pub(crate) enum Made {
    Text(Vec<u8>),
    Items(Vec<RowDiff>),
}
pub(crate) fn put(out: &mut dyn Sink<DiffItem>, made: Made) -> Result<()> {
    match (made, out.each()) {
        (Made::Items(rows), Some(each)) => rows
            .into_iter()
            .try_for_each(|row| give(each, DiffItem::Row(row))),
        (Made::Items(_), None) => Ok(()),
        (Made::Text(text), _) => Ok(out.write_all(&text)?),
    }
}
impl Change {
    pub fn name(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Changed => "changed",
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    /// What is said about a file, for tests of what the rows and the notes are: the line
    /// that names it without its name and sizes, and then the table without the numbers of
    /// the changes, followed by the notes. Which columns changed is only said where changes
    /// were left out. That all of it is printed as it should be is tested by the command.
    pub fn told<R>(
        limit: u64,
        width: usize,
        job: impl FnOnce(&mut Report<'_>) -> R,
    ) -> (R, String, String) {
        let opts = DiffOptions {
            limit: (limit != PAGE).then_some(limit),
            width,
            ..DiffOptions::default()
        };
        let mut out = Vec::new();
        let done = job(&mut Report {
            out: &mut crate::found::Written(&mut out),
            opts: &opts,
            look: Look {
                width,
                color: false,
            },
            head: Head {
                kind: "modified",
                names: (None, "t".into()),
                ids: (None, None),
                profiles: (Profile::Gear, Profile::Gear),
                sizes: (0, 0),
                not_held: None,
            },
            names: &mut Names::default(),
            partial: false,
            refused: None,
            room: 0,
        });
        let out = String::from_utf8(out).unwrap();
        let mut lines: Vec<&str> = out.lines().collect();
        if lines.is_empty() {
            return (done, String::new(), String::new());
        }
        let line = lines.remove(0).strip_prefix("modified  t  ").unwrap();
        let line = line.strip_suffix(" (0 -> 0 bytes)").unwrap().to_string();
        if !out.contains("Next:") {
            lines.retain(|line| !line.starts_with("  changed in: "))
        }
        let mut below = String::new();
        let head = lines
            .iter()
            .position(|line| line.trim_start().starts_with("#  "));
        let mut notes = Vec::new();
        if let Some(head) = head {
            let cut = lines[head].find('#').unwrap() + 1;
            let marked = head > 0 && lines[head - 1].trim_start().starts_with("!  ");
            let start = head - usize::from(marked);
            let row = |line: &&&str| {
                let number = line.get(..cut).unwrap_or("x").trim();
                line.is_char_boundary(cut)
                    && number.replace(',', "").parse::<u64>().is_ok()
                    && line[cut..].starts_with("  ")
            };
            let end = head + 1 + lines[head + 1..].iter().take_while(row).count();
            for line in &lines[start..end] {
                below.push_str(&format!("{}\n", &line[cut..]))
            }
            notes.extend_from_slice(&lines[..start]);
            notes.extend_from_slice(&lines[end..])
        } else {
            notes = lines
        }
        notes
            .iter()
            .for_each(|note| below.push_str(&format!("{note}\n")));
        (done, line, below)
    }
    #[test]
    fn lists_of_names_come_back_as_they_were() {
        let names = [
            "a", " b ", "x, y", "\"", "\"q\"", "5\" pipe", "", "a=b", "é,", "-1",
        ];
        let names = names.map(String::from).to_vec();
        assert_eq!(split_names(&join(&names)).unwrap(), names);
        assert_eq!(split_names("a, b").unwrap(), ["a", " b"]);
        for wrong in ["", ",", "a,", "\"a", "\"a\"b,c"] {
            assert!(split_names(wrong).is_err(), "{wrong}")
        }
    }
    #[test]
    fn a_name_wins_over_a_number() {
        let names = ["3", "\"b, \"\"c\"\"\"", "2", "x"];
        assert_eq!(named("3", &names), [0]);
        assert_eq!(named("2", &names), [2]);
        assert_eq!(named("4", &names), [3]);
        assert_eq!(named("b, \"c\"", &names), [1]);
        assert!(named("5", &names).is_empty() && named("0", &names).is_empty())
    }
}
