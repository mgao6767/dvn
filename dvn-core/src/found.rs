//! What `diff` and `show` find, as data. `--json` says the same in lines.
use crate::{Change, FileState, Profile, json};
use std::{io::Write, ops::ControlFlow};

/// One exact value of a table.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Value {
    Missing,
    /// Text in the encoding of the file, or a number or a date written out. A value of
    /// delimited text is what stands between the delimiters, with its quotes.
    Text(Vec<u8>),
    /// It was not read, for this reason, such as `nested`.
    NotRead(&'static str),
}
/// The same without a copy.
pub(crate) enum Held<'a> {
    Missing,
    Text(&'a [u8]),
    NotRead(&'static str),
}
impl Held<'_> {
    pub fn write(&self, out: &mut String) {
        match self {
            Self::Missing => out.push_str("null"),
            Self::Text(bytes) => json::push_bytes(out, bytes),
            Self::NotRead(why) => {
                out.push_str("{\"not_read\":");
                json::push_quoted(out, why);
                out.push('}')
            }
        }
    }
    pub fn keep(&self) -> Value {
        match self {
            Self::Missing => Value::Missing,
            Self::Text(bytes) => Value::Text(bytes.to_vec()),
            Self::NotRead(why) => Value::NotRead(why),
        }
    }
}
impl Value {
    pub(crate) fn held(&self) -> Held<'_> {
        match self {
            Self::Missing => Held::Missing,
            Self::Text(bytes) => Held::Text(bytes),
            Self::NotRead(why) => Held::NotRead(why),
        }
    }
}

/// A part of what a comparison finds: a file that differs, followed by its rows.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DiffItem {
    File(FileDiff),
    Row(RowDiff),
    /// A file that both sides of an open merge changed and that is not settled. It comes
    /// before the files, when the working files or the index are compared.
    Unmerged {
        path: String,
        how: crate::Unmerged,
    },
}
/// Two versions of a file, or two files, that differ.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileDiff {
    pub path: String,
    /// The first file, if two files with their own names were compared.
    pub old_path: Option<String>,
    /// `Added`, `Removed` or `Modified`.
    pub state: FileState,
    /// Equal contents have equal IDs within each profile.
    pub old_id: Option<String>,
    pub new_id: Option<String>,
    /// Gear unless a forgotten file left too little to recover its Gear ID.
    pub old_id_profile: Option<Profile>,
    pub new_id_profile: Option<Profile>,
    pub old_bytes: u64,
    pub new_bytes: u64,
    /// `old`, `new` or `both`, if this repository does not hold the content of that side, so
    /// that nothing is known about its rows. This can happen with a named version
    /// or when the content was forgotten with [`Repo::forget`](crate::Repo::forget).
    pub not_held: Option<&'static str>,
    /// `csv`, `tsv`, `text`, `sas`, `stata`, `rds`, `parquet`, or None if it is not known.
    pub format: Option<&'static str>,
    /// `rows`, `columns` or `bytes` if rows could not be compared, or `none` if there is
    /// only one version.
    pub compared: &'static str,
    /// Rows of both versions, if they were counted.
    pub rows: Option<(u64, u64)>,
    /// None if rows were not compared.
    pub counts: Option<RowCounts>,
    /// The columns of the rows that follow.
    pub columns: Vec<ColumnDiff>,
    /// What was not compared and why, for a person.
    pub notes: Vec<String>,
}
/// Exact counts of the rows that differ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RowCounts {
    pub added: u64,
    pub removed: u64,
    pub changed: u64,
    /// Changes that the filters let through, and how many of them follow.
    pub matching: u64,
    pub shown: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ColumnDiff {
    /// None if the file does not name its columns.
    pub name: Option<String>,
    /// Where its values are in the rows that follow, if that version has the column.
    pub old: Option<usize>,
    pub new: Option<usize>,
    /// Whether it stands among other columns than before.
    pub moved: bool,
    /// Its type in each version, such as `number`, if the format has types.
    pub old_type: Option<&'static str>,
    pub new_type: Option<&'static str>,
    /// Rows in which it changed, if both versions have it.
    pub changed: Option<u64>,
    /// Its name in the old version, if [`DiffOptions::rename`](crate::DiffOptions::rename)
    /// gives it another one.
    pub old_name: Option<String>,
    /// With a tolerance, rows in which it differs by no more than that. They are not in
    /// `changed`.
    pub within: Option<u64>,
    /// With a tolerance, its largest difference in any row, as a decimal number.
    pub largest: Option<String>,
}
impl FileDiff {
    pub(crate) fn json(&self) -> String {
        let mut line = json::Object::new("file");
        line.text("path", &self.path);
        if let Some(old) = &self.old_path {
            line.text("old_path", old);
        }
        line.text("change", self.state.name())
            .maybe("old_id", self.old_id.as_deref())
            .maybe("new_id", self.new_id.as_deref())
            .number("old_bytes", self.old_bytes)
            .number("new_bytes", self.new_bytes)
            .maybe("format", self.format)
            .text("compared", self.compared);
        // What is not known is null, so that every line has the same fields.
        let counts = self.counts;
        for (name, n) in [
            ("old_rows", self.rows.map(|r| r.0)),
            ("new_rows", self.rows.map(|r| r.1)),
            ("added", counts.map(|c| c.added)),
            ("removed", counts.map(|c| c.removed)),
            ("changed", counts.map(|c| c.changed)),
            ("matching", counts.map(|c| c.matching)),
            ("shown", counts.map(|c| c.shown)),
        ] {
            line.raw(name, &n.map_or("null".into(), |n| n.to_string()));
        }
        if let Some(side) = self.not_held {
            line.text("not_held", side);
        }
        if self.old_id_profile == Some(Profile::Fixed) {
            line.text("old_id_profile", "fixed");
        }
        if self.new_id_profile == Some(Profile::Fixed) {
            line.text("new_id_profile", "fixed");
        }
        line.raw("columns", &json::list(self.columns.iter().map(column)))
            .raw(
                "notes",
                &json::list(self.notes.iter().map(|n| json::quote(n))),
            );
        line.line()
    }
}
fn column(column: &ColumnDiff) -> String {
    let name = column.name.as_deref();
    let mut out = format!("{{\"name\":{}", name.map_or("null".into(), json::quote));
    for (what, at) in [("old", column.old), ("new", column.new)] {
        if let Some(n) = at {
            out.push_str(&format!(",\"{what}\":{n}"))
        }
    }
    if column.moved {
        out.push_str(",\"moved\":true")
    }
    let (old, new) = (column.old_type, column.new_type);
    if let Some(kind) = new.or(old) {
        out.push_str(&format!(",\"type\":\"{kind}\""))
    }
    if let (Some(old), Some(new)) = (old, new)
        && old != new
    {
        out.push_str(&format!(",\"old_type\":\"{old}\""))
    }
    if let Some(changed) = column.changed {
        out.push_str(&format!(",\"changed\":{changed}"))
    }
    if let Some(old) = &column.old_name {
        out.push_str(&format!(",\"old_name\":{}", json::quote(old)))
    }
    if let Some(within) = column.within {
        out.push_str(&format!(",\"within\":{within}"))
    }
    if let Some(largest) = &column.largest {
        out.push_str(&format!(",\"largest\":{largest}"))
    }
    out + "}"
}
/// One change.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RowDiff {
    /// Its place among all changes of the file, from 1.
    pub n: u64,
    pub change: Change,
    pub old: Option<Row>,
    pub new: Option<Row>,
    /// Places in the columns of the file where a changed row differs.
    pub differs: Vec<usize>,
    /// Whether a line does not have as many values as there are columns.
    pub irregular: bool,
    /// How the line ended before and ends now, if that differs.
    pub line_break: Option<(Vec<u8>, Vec<u8>)>,
}
/// A row of one version.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Row {
    /// Its number, from 1. In text files it is the number of the line.
    pub number: u64,
    pub values: Vec<Value>,
}

/// A part of what is shown of a file: what it is, followed by its rows.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ShowItem {
    File(FileInfo),
    Row {
        row: Row,
        /// Whether a line does not have as many values as there are columns.
        irregular: bool,
    },
    /// The ID of the table, with its scheme at the front, where that was asked for
    /// instead of rows.
    TableId(String),
}
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileInfo {
    pub path: String,
    /// `csv`, `tsv`, `text`, `sas`, `stata`, `rds`, `parquet`, or None if it is not known.
    pub format: Option<&'static str>,
    pub bytes: u64,
    /// Rows, or lines if it is text. None if counting them takes long.
    pub rows: Option<u64>,
    /// Whether the rows are numbered by their lines, which in text count the names as well.
    pub lines: bool,
    /// The columns of the rows that follow, with a name and a type where they have them.
    pub columns: Vec<(Option<String>, Option<&'static str>)>,
    /// Why no rows can be shown, for a person.
    pub notes: Vec<String>,
}
impl FileInfo {
    pub(crate) fn json(&self) -> String {
        let mut line = json::Object::new("file");
        line.text("path", &self.path)
            .maybe("format", self.format)
            .number("bytes", self.bytes);
        let count = if self.lines { "lines" } else { "rows" };
        line.raw(
            count,
            &self.rows.map_or("null".into(), |rows| rows.to_string()),
        );
        let columns = self.columns.iter().map(|(name, kind)| {
            let name = name.as_deref().map_or("null".into(), json::quote);
            match kind {
                Some(kind) => format!("{{\"name\":{name},\"type\":\"{kind}\"}}"),
                None => format!("{{\"name\":{name}}}"),
            }
        });
        line.raw("columns", &json::list(columns)).raw(
            "notes",
            &json::list(self.notes.iter().map(|n| json::quote(n))),
        );
        line.line()
    }
}
/// Who gets the parts. Break ends the work with an error of the kind `Cancelled`.
pub(crate) type Each<'a, T> = dyn FnMut(T) -> ControlFlow<()> + 'a;
/// Pass a part on.
pub(crate) fn give<T>(each: &mut Each<'_, T>, item: T) -> crate::Result<()> {
    match each(item) {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(()) => Err(crate::watch::cancelled()),
    }
}
/// Where an answer goes: written as text or lines of JSON, or handed over in parts.
pub(crate) trait Sink<T>: Write {
    /// Who gets the parts. None if they are written.
    fn each(&mut self) -> Option<&mut Each<'_, T>> {
        None
    }
}
pub(crate) struct Written<W>(pub W);
impl<W: Write> Write for Written<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}
impl<W: Write, T> Sink<T> for Written<W> {}
/// Nothing is written then.
pub(crate) struct Items<F>(pub F);
impl<F> Write for Items<F> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<T, F: FnMut(T) -> ControlFlow<()>> Sink<T> for Items<F> {
    fn each(&mut self) -> Option<&mut Each<'_, T>> {
        Some(&mut self.0)
    }
}
