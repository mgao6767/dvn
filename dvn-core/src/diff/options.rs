use crate::{
    Error, Result, json,
    paint::{Paint, Tone},
    report::PAGE,
};
use std::io::Write;

/// What happened to a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Change {
    Added = 0,
    Removed = 1,
    Changed = 2,
}

/// How a comparison is shown. What is left out is always counted.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct DiffOptions {
    /// One line for each file, from what the repository records about it. No content is
    /// read.
    pub stat: bool,
    pub regions: bool,
    pub bytes: bool,
    /// One object of JSON to a line, for programs.
    pub json: bool,
    /// Count the rows before each row shown, however much of the file that reads.
    pub numbers: bool,
    /// How many changes of a file to show. If not given, all of them in JSON and in a
    /// range that has an end, and 100 otherwise.
    pub limit: Option<u64>,
    /// The first and the last change to show, counted from 1.
    pub changes: Option<(u64, u64)>,
    /// Show only this kind of change.
    pub only: Option<Change>,
    /// Show only rows that changed in one of these columns.
    pub changed_in: Vec<String>,
    /// Show only these columns.
    pub columns: Vec<String>,
    /// Pair rows by the values of these columns, wherever they stand, and not by their
    /// order. No two rows of a version may agree in all of them.
    pub key: Vec<String>,
    /// Take two values of a key for the same if they are the same number, however it is
    /// written: 7, 007 and 7.0.
    pub key_numbers: bool,
    /// Compare a column of the old version with one of the new version that has another
    /// name.
    pub rename: Vec<(String, String)>,
    /// Take two numbers for equal if they differ by no more than this.
    pub tolerance: Option<f64>,
    /// The sheet of an Excel workbook to compare. If not given, the first one that is not
    /// hidden.
    pub sheet: Option<String>,
    /// Show every change with a line for each column, and shorten nothing.
    pub full: bool,
    /// Characters that a line of the table of rows may take.
    pub width: usize,
    /// Whether text is coloured, with the codes that terminals know.
    pub color: bool,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            stat: false,
            regions: false,
            bytes: false,
            json: false,
            numbers: false,
            limit: None,
            changes: None,
            only: None,
            changed_in: Vec::new(),
            columns: Vec::new(),
            key: Vec::new(),
            key_numbers: false,
            rename: Vec::new(),
            tolerance: None,
            sheet: None,
            full: false,
            width: 120,
            color: false,
        }
    }
}

impl DiffOptions {
    /// Whether the rows that differ are shown, and none of the other views.
    pub fn plain(&self) -> bool {
        !(self.stat || self.regions || self.bytes)
    }
    /// Whether something says how rows or columns belong together, or what is equal.
    pub(crate) fn pairs(&self) -> bool {
        !(self.key.is_empty() && self.rename.is_empty() && self.tolerance.is_none())
    }
    /// These options for a command, after a blank.
    pub(crate) fn how(&self) -> String {
        let mut out = String::new();
        if !self.key.is_empty() {
            let key = crate::report::join(&self.key);
            out.push_str(&format!(" --key {}", crate::word(&key)))
        }
        if self.key_numbers {
            out.push_str(" --key-numbers")
        }
        for (old, new) in &self.rename {
            out.push_str(&format!(
                " --rename {} {}",
                crate::word(old),
                crate::word(new)
            ))
        }
        if let Some(tolerance) = self.tolerance {
            out.push_str(&format!(" --tolerance {tolerance}"))
        }
        out
    }
    /// How many changes to show.
    pub(crate) fn most(&self) -> u64 {
        match (self.limit, self.changes) {
            (Some(limit), _) => limit,
            (None, Some((_, to))) if to != u64::MAX => u64::MAX,
            _ if self.json && self.plain() => u64::MAX,
            _ => PAGE,
        }
    }
    /// Whether nothing says which changes to show or how.
    pub(crate) fn usual(&self) -> bool {
        !(self.json || self.full)
            && self.limit.is_none()
            && self.changes.is_none()
            && self.only.is_none()
            && self.changed_in.is_empty()
            && self.columns.is_empty()
    }
    /// The same for a program that gets the rows one by one.
    pub(super) fn items(&self) -> Result<Self> {
        if !self.plain() {
            return Err(Error::invalid("stat, regions and bytes are only written"));
        }
        Ok(Self {
            json: true,
            full: false,
            ..self.clone()
        })
    }
    pub(super) fn check(&self) -> Result<()> {
        let picks = self.changes.is_some()
            || self.only.is_some()
            || self.full
            || self.pairs()
            || !(self.changed_in.is_empty() && self.columns.is_empty());
        if picks && !self.plain() {
            return Err(Error::invalid(
                "--stat, --regions and --bytes show no rows, so options that choose or pair rows or columns cannot be used with them",
            ));
        }
        if self.tolerance.is_some_and(|t| !t.is_finite() || t < 0.0) {
            return Err(Error::invalid("a tolerance is a number from 0 on"));
        }
        match self.changes {
            Some((from, to)) if from == 0 || to < from => Err(Error::invalid(
                "changes are counted from 1, and a range starts with the smaller number",
            )),
            _ => Ok(()),
        }
    }
}

/// What a comparison found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Outcome {
    pub compared: u64,
    pub different: u64,
    /// Whether every change was shown.
    pub complete: bool,
}

impl Outcome {
    /// Write the end of the answer. `same` says what was compared if nothing differs.
    pub(super) fn finish(&self, opts: &DiffOptions, same: &str, out: &mut dyn Write) -> Result<()> {
        if opts.json {
            let mut end = json::end();
            end.number("files", self.different)
                .number("compared", self.compared)
                .flag("different", self.different != 0)
                .flag("complete", self.complete);
            writeln!(out, "{}", end.line())?
        } else if self.different == 0 {
            let head = Paint(opts.color).head(Tone::Good, "identical:");
            writeln!(out, "{head} {same}")?
        }
        Ok(())
    }
}
