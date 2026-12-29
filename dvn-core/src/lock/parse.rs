use super::{Lock, Locked, is_lock, itself, limited};
use crate::{
    Error, Result,
    format::*,
    model::{Tree, tree_id},
    paths,
};
use std::{
    collections::BTreeMap,
    fmt::{self, Display, Formatter},
    path::Path,
};
use toml::de::{DeTable, DeValue};

impl Lock {
    /// The ID of these files alone, as `dvn log` shows it for a commit: it follows from
    /// their names and their contents, and from nothing else.
    pub fn data_id(&self) -> Result<String> {
        Ok(hex(&tree_id(&self.tree()?)?))
    }
}

/// The only name of a file that would be taken for something else.
const VERSION: &str = "version";
const COMMIT: &str = "# dvn commit ";

/// The same in a lock that keeps the IDs of tables: there it says by which definition.
const TABLES: &str = "tables";
const SCHEME: &str = crate::table::diff::ident::SCHEME;

/// Whether this is written as the ID of a table of that definition.
fn table_id_like(id: &str) -> bool {
    let digits = id
        .strip_prefix(SCHEME)
        .and_then(|rest| rest.strip_prefix(':'));
    digits
        .is_some_and(|d| d.len() == 64 && d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}
pub(super) fn wrong(why: impl Display) -> Error {
    let name = Lock::NAME;
    let loss = "Taking one side drops the data files that only the other side added. They stay in the history";
    Error::invalid(format!("{name} {why}. {loss}"))
        .named("bad-lock")
        .about(Lock::NAME)
        .next("take theirs", "git checkout --theirs -- dvn.lock")
        .next("take ours", "git checkout --ours -- dvn.lock")
}

/// The error for a lock that is in order and that this program is too old for. Taking a
/// side of a merge would not help.
fn later(why: &str) -> Error {
    let name = Lock::NAME;
    let message = format!("{name} {why}. A later version of dvn wrote it: install that one");
    Error::invalid(message).named("bad-lock").about(name)
}
fn number(value: &DeValue<'_>) -> Option<u64> {
    let n = value.as_integer()?;
    u64::from_str_radix(n.as_str(), n.radix()).ok()
}

impl Lock {
    pub const NAME: &'static str = "dvn.lock";
    /// Read the text of a lock.
    pub fn parse(text: &str) -> Result<Self> {
        let mark = |line: &str| line.starts_with("<<<<<<<") || line.starts_with(">>>>>>>");
        if text.lines().any(mark) {
            return Err(wrong("has a conflict that is not resolved"));
        }
        let table = DeTable::parse(text).map_err(|e| {
            let start = e.span().map_or(0, |span| span.start).min(text.len());
            let line = text.as_bytes()[..start].split(|b| *b == b'\n').count();
            let what = e.message().lines().next().unwrap_or_default();
            wrong(format!("cannot be read. Line {line}: {what}"))
        })?;
        let mut version = None;
        let mut tables = None;
        let mut files = BTreeMap::new();
        for (name, value) in table.get_ref() {
            let name = &**name.get_ref();
            match value.get_ref() {
                DeValue::Table(file) => {
                    let path = match name.strip_prefix("./") {
                        Some(VERSION) => VERSION,
                        Some(TABLES) => TABLES,
                        _ => name,
                    };
                    files.insert(path.to_string(), Self::file(path, file)?);
                }
                value if name == VERSION => version = Some(number(value)),
                value if name == TABLES => tables = Some(value.as_str() == Some(SCHEME)),
                _ => return Err(wrong(format!("has the unknown entry {name:?}"))),
            }
        }
        // The second version is the first with the IDs of tables, and it says which.
        let tables = match (version, tables) {
            (Some(Some(1)), None) => false,
            (Some(Some(2)), Some(true)) => true,
            (None, _) => return Err(wrong("does not say its version")),
            (Some(Some(1)), Some(_)) => {
                return Err(wrong(format!("has the unknown entry {TABLES:?}")));
            }
            (Some(Some(2)), _) => {
                return Err(later(
                    "has IDs of tables of a kind that this dvn does not know",
                ));
            }
            (Some(Some(3..)), _) => {
                return Err(later(
                    "has another version than 1 or 2, which this dvn does not know",
                ));
            }
            _ => return Err(wrong("has a version that is no number from 1 on")),
        };
        for (path, file) in &mut files {
            let file: &mut Locked = file;
            match &file.table {
                // The first version has no such IDs, and whatever a file says more there
                // is passed over.
                Some(_) if !tables => file.table = None,
                Some(table) if !table_id_like(table) => {
                    return Err(wrong(format!("has no valid ID of a table for {path:?}")));
                }
                _ => {}
            }
        }
        let mut ids = text.lines().filter_map(|line| line.strip_prefix(COMMIT));
        let commit = ids.next().map(str::to_string);
        if ids.next().is_some() || commit.as_ref().is_some_and(|id| parse(id).is_err()) {
            return Err(wrong("has no single valid commit ID"));
        }
        let lock = Self {
            files,
            tables,
            commit,
        };
        lock.check()
            .map_err(|e| wrong(format!("names a path that cannot be used: {e}")))?;
        Ok(lock)
    }
    fn file(path: &str, table: &DeTable<'_>) -> Result<Locked> {
        let (mut id, mut bytes, mut table_id) = (None, None, None);
        for (name, value) in table {
            match &**name.get_ref() {
                "id" => id = value.get_ref().as_str().and_then(|id| parse(id).ok()),
                "bytes" => bytes = number(value.get_ref()),
                // Whether it is one is known with the version of the lock.
                "table" => table_id = Some(value.get_ref().as_str().unwrap_or("").to_string()),
                // A later version may say more.
                _ => {}
            }
        }
        match (id, bytes) {
            (Some(id), Some(bytes)) => Ok(Locked {
                id: hex(&id),
                bytes,
                table: table_id,
            }),
            (None, _) => Err(wrong(format!("has no valid ID for {path:?}"))),
            (_, None) => Err(wrong(format!("has no size for {path:?}"))),
        }
    }
    /// Whether all paths can be used, and none leads out of the folder or to the lock.
    pub(super) fn check(&self) -> Result<()> {
        paths::names(self.files.keys())?;
        for path in self.files.keys() {
            paths::outside_git(path)?
        }
        match self.files.keys().find(|p| is_lock(p)) {
            Some(p) => Err(itself(p)),
            None => Ok(()),
        }
    }
    /// Read a lock from the disk.
    pub fn read(path: &Path) -> Result<Self> {
        let raw = limited(path).map_err(|e| {
            let name = path.display();
            Error::from(e)
                .told(|message| format!("{name}: {message}"))
                .about(name.to_string())
        })?;
        Self::decode(&raw)
    }
    pub(super) fn decode(raw: &[u8]) -> Result<Self> {
        Self::parse(std::str::from_utf8(raw).map_err(|_| wrong("is not UTF-8"))?)
    }
    pub(crate) fn tree(&self) -> Result<Tree> {
        let file = |(p, file): (&String, &Locked)| {
            let id = parse(&file.id).map_err(|_| wrong(format!("has no valid ID for {p:?}")))?;
            Ok((p.clone(), id))
        };
        self.files.iter().map(file).collect()
    }
}

impl Display for Lock {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self.tables {
            true => writeln!(f, "{VERSION} = 2\n{TABLES} = \"{SCHEME}\"")?,
            false => writeln!(f, "{VERSION} = 1")?,
        }
        if let Some(id) = &self.commit {
            writeln!(f, "{COMMIT}{id}")?
        }
        for (path, Locked { id, bytes, table }) in &self.files {
            // Paths have no characters that would have to be escaped.
            let dot = match path == VERSION || self.tables && path == TABLES {
                true => "./",
                false => "",
            };
            write!(f, "\n[\"{dot}{path}\"]\nid = \"{id}\"\nbytes = {bytes}\n")?;
            if let Some(table) = table.as_ref().filter(|_| self.tables) {
                writeln!(f, "table = \"{table}\"")?
            }
        }
        Ok(())
    }
}
