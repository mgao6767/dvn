//! The history of one row. A merge that takes the row from a parent
//! leaves that change with its author. The row and its columns can move.
use crate::{
    Error, Paint, Repo, Result, ShowOptions, Tone, Value,
    format::{Id, hex},
    json,
    model::Tree,
    pack::Store,
    rows,
    table::lookup,
};
use std::collections::{BTreeMap, BTreeSet};

type Values = BTreeMap<String, Value>;

/// One change to the row with this key. None means that the row was absent,
/// which is different from a missing value in a row.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Observation {
    pub path: String,
    pub key: BTreeMap<String, String>,
    pub old: Option<Values>,
    pub new: Option<Values>,
}

impl Observation {
    pub(crate) fn text(&self, paint: Paint) -> String {
        let show = |s: &str| rows::spelled(s.as_bytes());
        let key: Vec<_> = self
            .key
            .iter()
            .map(|(k, v)| format!("{}={}", show(k), show(v)))
            .collect();
        let mut parts = vec![show(&self.path), key.join(", ")];
        let get = |side: &Option<Values>, name: &str| match side.as_ref().and_then(|v| v.get(name))
        {
            None => "(absent)".into(),
            Some(Value::Missing) => "(missing)".into(),
            Some(Value::Text(v)) if v.is_empty() => "\"\"".into(),
            Some(Value::Text(v)) => rows::spelled(v),
            Some(Value::NotRead(why)) => format!("({why})"),
        };
        let names: BTreeSet<_> = self
            .old
            .iter()
            .chain(&self.new)
            .flat_map(|v| v.keys())
            .collect();
        for name in names {
            if self.old.as_ref().and_then(|v| v.get(name))
                != self.new.as_ref().and_then(|v| v.get(name))
            {
                let old = paint.tone(Tone::Bad, &get(&self.old, name));
                let new = paint.tone(Tone::Good, &get(&self.new, name));
                parts.push(format!("{}: {old} -> {new}", show(name)));
            }
        }
        if self.old.is_none() {
            parts.push(paint.tone(Tone::Good, "added"));
        } else if self.new.is_none() {
            parts.push(paint.tone(Tone::Bad, "removed"));
        }
        parts.join("  ")
    }
    pub(crate) fn json(&self) -> String {
        fn object(fields: impl Iterator<Item = String>) -> String {
            format!("{{{}}}", fields.collect::<Vec<_>>().join(","))
        }
        let key = object(
            self.key
                .iter()
                .map(|(k, v)| format!("{}:{}", json::quote(k), json::quote(v))),
        );
        let side = |values: &Option<Values>| match values {
            None => "null".into(),
            Some(values) => object(values.iter().map(|(k, v)| {
                let mut field = format!("{}:", json::quote(k));
                v.held().write(&mut field);
                field
            })),
        };
        format!(
            "{{\"path\":{},\"key\":{key},\"old\":{},\"new\":{}}}",
            json::quote(&self.path),
            side(&self.old),
            side(&self.new)
        )
    }
}

pub(crate) struct Search {
    path: String,
    key: BTreeMap<String, String>,
    columns: Vec<String>,
    opts: ShowOptions,
    store: Option<Store>,
    blocks: lookup::Blocks,
    // In a linear history the parent just read is the next commit.
    last: Option<(Id, Option<Values>)>,
}
impl Search {
    pub fn new(path: &str, options: ShowOptions, pairs: &[String], room: usize) -> Result<Self> {
        let mut key = BTreeMap::new();
        let columns = options.columns;
        for pair in pairs {
            let Some((name, value)) = pair.split_once('=').filter(|(n, _)| !n.is_empty()) else {
                return Err(Error::invalid(
                    "give the key as COLUMN=VALUE, such as --key loan=2",
                ));
            };
            if key.insert(name.to_string(), value.to_string()).is_some() {
                return Err(Error::invalid(format!("the key names {name} twice")));
            }
        }
        if key.is_empty() {
            return Err(Error::invalid("name a key, such as --key loan=2"));
        }
        // Even a request for the last change needs every row to rule
        // out a second occurrence of the same key.
        let opts = ShowOptions {
            columns: key.keys().chain(&columns).cloned().collect(),
            sheet: options.sheet,
            json: true,
            ..ShowOptions::default()
        };
        Ok(Self {
            path: path.into(),
            key,
            columns,
            opts,
            store: None,
            blocks: lookup::Blocks::new(room),
            last: None,
        })
    }
    /// Compare the selected values with the first parent. The history
    /// walk owns the order in which other parents are considered.
    pub fn change(
        &mut self,
        repo: &Repo,
        commit: Id,
        parent: Option<Id>,
        old: &Tree,
        new: &Tree,
    ) -> Result<Option<Observation>> {
        let after = self.read(repo, commit, new.get(&self.path).copied())?;
        let before = self.read(repo, parent.unwrap_or(commit), old.get(&self.path).copied())?;
        if before == after {
            return Ok(None);
        }
        Ok(Some(Observation {
            path: self.path.clone(),
            key: self.key.clone(),
            old: before,
            new: after,
        }))
    }
    /// A merge often takes the whole file. Otherwise compare just the
    /// requested values in the two versions.
    pub fn inherited(
        &mut self,
        repo: &Repo,
        parent: Id,
        files: &Tree,
        new: &Tree,
        change: &Observation,
    ) -> Result<bool> {
        let file = files.get(&self.path).copied();
        Ok(file == new.get(&self.path).copied() || self.read(repo, parent, file)? == change.new)
    }
    fn read(&mut self, repo: &Repo, commit: Id, file: Option<Id>) -> Result<Option<Values>> {
        let Some(file) = file else { return Ok(None) };
        if let Some((id, found)) = self.last.take()
            && id == file
        {
            return Ok(found);
        }
        let rev = hex(&commit);
        if repo.forgotten.contains(&file) {
            return Err(repo.lacking(Some(file), &self.path, &rev));
        }
        let store = match &self.store {
            Some(store) => store,
            None => self.store.insert(repo.store()?),
        };
        let mut query = lookup::Query {
            blocks: &mut self.blocks,
            path: &self.path,
            key: &self.key,
            columns: &self.columns,
            found: None,
        };
        repo.read_table(file, store, &self.opts, &mut query)
            .map_err(|e| e.told(|m| format!("{} at {}: {m}", self.path, &rev[..12])))?;
        let found = query.found;
        self.last = Some((file, found.clone()));
        Ok(found)
    }
}
