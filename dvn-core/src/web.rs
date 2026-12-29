//! A repository that a web server gives out.
//!
//! Nothing of dvn runs on the server: it gives out the files of the repository by their
//! names, as it gives out any file, and that is all it has to do. So this side can only
//! read. It asks for the records by the names that their IDs are, and for the parts of a
//! pack that hold the chunks it lacks, and it believes nothing that it has not compared
//! with an ID.
//!
//! The requests themselves are here too, for a server that starts a dvn for each
//! (`http.rs`): what goes wrong on the way, and the login that a server asks for.
//!
//! docs/protocol.md says what is asked for, and in which order.

mod client;

use crate::{
    Error, Limits, Result, bad,
    buffer::Buffer,
    codec::{self, Form},
    format::*,
    model::{Commit, HEADS, State, load_tree},
    pack::Store,
    pages::Profile,
    remote::{Have, Info, Source},
};
use client::Found;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

pub(crate) use client::{Advert, Client, Sent};

/// The longest record of metadata that is taken, as between two machines.
const MOST: u64 = (64 << 20) + 4096;

/// The longest index of a pack: its frame, the checksum of the pack, the count and
/// 65,536 entries.
const INDEX: u64 = 16 + 32 + 8 + 48 * 65536 + 32;

/// Records of one pack that lie this close are asked for in one request.
const GAP: u64 = 64 << 10;

/// The most that one request asks for, unless one record is longer.
const SPAN: u64 = 8 << 20;

/// The stored bytes that are taken over in one turn, before the next are asked for.
const TURN: u64 = 256 << 20;

/// How often a request is made before it has failed.
const TRIES: u32 = 3;

/// Requests that are on their way at a time.
const WORKERS: usize = 8;

/// The indices that are read at once at most, from the newest pack back.
const WINDOW: usize = 8;

/// How long the answer of a dvn that the server started may take to begin or to go on:
/// it may wait for the repository and then check all that it was sent.
const PATIENCE: Duration = Duration::from_secs(600);

/// An address that a web server answers: `https://HOST/PATH` or `http://HOST/PATH`.
/// Returns the machine and the path.
pub(crate) fn address(address: &str) -> Result<(&str, &str)> {
    let rest = address
        .strip_prefix("https://")
        .or_else(|| address.strip_prefix("http://"))
        .ok_or_else(|| Error::invalid(format!("{address} is no address of a web server")))?;
    let (host, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    if host.is_empty() || host.starts_with(':') {
        return Err(Error::invalid(format!("{address} names no machine")));
    }
    if host.contains('@') {
        return Err(Error::invalid(format!(
            "{address} has a login in it. dvn sends none to a web server: it reads there only what anyone may read"
        )));
    }
    if address.contains(['?', '#']) || address.chars().any(char::is_whitespace) {
        return Err(Error::invalid(format!(
            "{address} is no address of a repository: https://HOST/PATH, without ? and # and spaces"
        )));
    }
    Ok((host, path))
}

/// Where the record of a chunk lies at the server.
#[derive(Clone, Copy)]
struct Place {
    /// Which pack of the state.
    pack: u32,
    offset: u64,
    stored: u32,
    len: u32,
}

/// Records of one pack that one request brings, with the bytes between them.
struct Span {
    pack: u32,
    from: u64,
    to: u64,
    records: Vec<(Id, Place)>,
}

/// Packs that the server gave whole, because it gives no parts.
#[derive(Default)]
struct Whole {
    files: HashMap<u32, (PathBuf, Arc<File>)>,
}

/// A repository at a web server, as the receiving side reads it: what it asks for is
/// filed in a folder of its own under the IDs that this side computes.
pub(crate) struct Web {
    client: Client,
    address: String,
    pub(crate) info: Info,
    limits: Limits,
    threads: usize,
    /// What the state there names: its packs, from the oldest to the newest.
    packs: Vec<Id>,
    tip: Option<Id>,
    staged: Vec<Id>,
    forgotten: BTreeSet<Id>,
    /// Whether what a branch holds was taken off the forgotten list yet.
    settled: bool,
    dir: PathBuf,
    commits: PathBuf,
    manifests: PathBuf,
    /// The commits that are here already.
    /// The records that were filed.
    filed: HashSet<Id>,
    /// The chunks of the packs whose indices were read, which are the newest `read`.
    index: HashMap<Id, Place>,
    read: usize,
    /// How long each pack is whose index was read, by its number.
    lengths: HashMap<u32, u64>,
    whole: Mutex<Whole>,
}

impl Web {
    /// Find the repository that an address names and read what it says of itself.
    /// `client` has asked there before, and no dvn answered it.
    pub(crate) fn open(mut client: Client, address: &str, limits: Limits) -> Result<Self> {
        let none = || {
            Error::invalid(format!("{address} holds no repository of dvn"))
                .named("not-a-repository")
                .about(address)
        };
        // A bare repository is the folder itself, and one with working files has its
        // history in `.dvn`. A server may answer for what is not there with a page of
        // its own, which is no header.
        let header = |found: &Found| match found {
            Found::Body(body) if body.starts_with(b"RDV ") => Some(body.clone()),
            _ => None,
        };
        let first = client.maybe("FORMAT", 4096)?;
        let format = match header(&first) {
            Some(format) => format,
            None => {
                client.base += "/.dvn";
                let second = client.maybe("FORMAT", 4096)?;
                match (header(&second), &first, &second) {
                    (Some(format), _, _) => format,
                    (None, Found::Refused, _) | (None, _, Found::Refused) => {
                        return Err(client.refused(address));
                    }
                    _ => return Err(none()),
                }
            }
        };
        let (profile, compact, _) = Profile::from_header(&format)?;
        // The state may be replaced between the two requests, and the one before it stays.
        let mut state = None;
        for _ in 0..TRIES {
            let head = client.needed("HEAD", 4096)?;
            let id = std::str::from_utf8(&head).ok().and_then(|s| parse(s).ok());
            let id = id.ok_or_else(|| bad(format!("{address} has a HEAD that names no state")))?;
            if let Found::Body(raw) = client.maybe(&format!("states/{}", hex(&id)), MOST)? {
                state = Some(State::decode(unframe(&raw, b'S', Some(id))?)?);
                break;
            }
        }
        let state = state.ok_or_else(|| client.gone("states"))?;
        let tags = match client.maybe(crate::tags::LIST, MOST)? {
            Found::Body(raw) => crate::tags::listed(&raw).map_err(|e| {
                e.told(|message| format!("{message}: {}", client.url(crate::tags::LIST)))
            })?,
            _ => Vec::new(),
        };
        let forgotten = match client.maybe("forgotten", MOST)? {
            Found::Body(raw) => crate::forget::parse(&raw)?,
            _ => BTreeSet::new(),
        };
        let heads = state.refs.iter();
        let heads =
            heads.filter_map(|(name, id)| Some((name.strip_prefix(HEADS)?.to_string(), *id)));
        let info = Info {
            profile,
            compact,
            bare: state.settings.bare,
            follows_git: false,
            head: state.head.clone(),
            heads: heads.collect(),
            tags,
        };
        let dir = crate::wire::scratch()?;
        Ok(Self {
            client,
            address: address.to_string(),
            info,
            limits,
            threads: limits.threads.clamp(1, WORKERS),
            packs: state.packs.clone(),
            tip: state.tip,
            staged: state.staged.values().copied().collect(),
            settled: forgotten.is_empty(),
            forgotten,
            commits: dir.join("commits"),
            manifests: dir.join("manifests"),
            dir,
            filed: HashSet::new(),
            index: HashMap::new(),
            read: 0,
            lengths: HashMap::new(),
            whole: Mutex::default(),
        })
    }
    /// Bring records of one folder there and file them here. Each is compared with the ID
    /// that it was asked for by. Returns the kind and the content of each that is new.
    fn records(&mut self, folder: &str, ids: &[Id], kinds: &[u8]) -> Result<Vec<(u8, Vec<u8>)>> {
        let mut asked = HashSet::new();
        let ids: Vec<Id> = ids
            .iter()
            .copied()
            .filter(|id| !self.filed.contains(id) && asked.insert(*id))
            .collect();
        let client = &self.client;
        let got = crate::parallel::map(self.threads, &ids, |id| -> Result<(u8, Vec<u8>)> {
            let path = format!("{folder}/{}", hex(id));
            let raw = client.needed(&path, MOST)?;
            let about = |e: Error| e.told(|message| format!("{message}: {}", client.url(&path)));
            let kind = *raw
                .get(5)
                .ok_or_else(|| about(bad("a record is cut short")))?;
            if !kinds.contains(&kind) {
                return Err(about(bad(
                    "a record is of another kind than its place says",
                )));
            }
            let payload = unframe(&raw, kind, Some(*id)).map_err(about)?.to_vec();
            Ok((kind, payload))
        });
        let dir = match folder {
            "commits" => &self.commits,
            _ => &self.manifests,
        };
        let records = Records::new(dir, self.limits);
        let mut all = Vec::with_capacity(got.len());
        for (id, got) in ids.iter().zip(got) {
            let (kind, payload) = got?;
            records.put(kind, &payload)?;
            self.filed.insert(*id);
            all.push((kind, payload))
        }
        records.flush()?;
        Ok(all)
    }
    /// What the last commit of a branch there holds is not forgotten, whatever the list
    /// says: a repository reads its own list so.
    fn settle(&mut self) -> Result<()> {
        if std::mem::replace(&mut self.settled, true) {
            return Ok(());
        }
        let mut tips: Vec<Id> = self.info.heads.iter().map(|(_, id)| *id).collect();
        tips.extend(self.tip);
        self.records("commits", &tips, b"CM")?;
        let mut trees = Vec::new();
        for tip in &tips {
            trees.push(Commit::load(&self.commits, *tip)?.tree)
        }
        self.records("manifests", &trees, b"T")?;
        for tree in trees {
            for file in load_tree(&self.manifests, tree)?.into_values() {
                self.forgotten.remove(&file);
            }
        }
        for file in &self.staged {
            self.forgotten.remove(file);
        }
        Ok(())
    }
    /// Know where each of these chunks lies. The indices are read from the newest pack
    /// back, as far as it takes: what a repository lacks is mostly in the newest.
    fn find(&mut self, ids: &[Id]) -> Result<()> {
        let mut window = 1;
        loop {
            let missing = ids.iter().find(|id| !self.index.contains_key(*id));
            let Some(missing) = missing else {
                return Ok(());
            };
            let left = self.packs.len() - self.read;
            if left == 0 {
                return Err(bad(format!(
                    "{} has no chunk {} in its packs",
                    self.address,
                    hex(missing)
                )));
            }
            let take = window.min(left);
            let first = left - take;
            let numbers: Vec<usize> = (first..left).rev().collect();
            let (client, packs) = (&self.client, &self.packs);
            let (profile, compact) = (self.info.profile, self.info.compact);
            let read = crate::parallel::map(self.threads, &numbers, |number| {
                let pack = packs[*number];
                let path = format!("packs/{}.idx", hex(&pack));
                let raw = client.needed(&path, INDEX)?;
                Store::listed(&raw, pack, profile, compact)
                    .map_err(|e| e.told(|message| format!("{message}: {}", client.url(&path))))
            });
            // The newest pack that has a chunk is the one that a reader there finds it in.
            for (number, entries) in numbers.iter().zip(read) {
                let entries = entries?;
                // The eight bytes that a pack starts with, its records, and its footer.
                let records: u64 = entries.iter().map(|e| 36 + u64::from(e.2)).sum();
                self.lengths.insert(*number as u32, 8 + records + 48);
                for (id, offset, stored, len) in entries {
                    self.index.entry(id).or_insert(Place {
                        pack: *number as u32,
                        offset,
                        stored,
                        len,
                    });
                }
            }
            self.read += take;
            window = (window * 2).min(WINDOW)
        }
    }
    /// The requests that bring the records of these chunks, each of which is known.
    fn spans(&self, ids: &[Id]) -> Vec<Span> {
        let mut records: Vec<(Id, Place)> = ids.iter().map(|id| (*id, self.index[id])).collect();
        records.sort_unstable_by_key(|(_, place)| (place.pack, place.offset));
        let mut spans: Vec<Span> = Vec::new();
        for (id, place) in records {
            let end = place.offset + 36 + u64::from(place.stored);
            match spans.last_mut() {
                Some(span)
                    if span.pack == place.pack
                        && place.offset <= span.to + GAP
                        && end - span.from <= SPAN =>
                {
                    span.to = end;
                    span.records.push((id, place))
                }
                _ => spans.push(Span {
                    pack: place.pack,
                    from: place.offset,
                    to: end,
                    records: vec![(id, place)],
                }),
            }
        }
        spans
    }
    /// The bytes of a span. A server that gives no parts gives the whole pack once, into a
    /// file in `tmp`, and the spans of that pack are read from there.
    fn fetch(
        client: &Client,
        whole: &Mutex<Whole>,
        tmp: &Path,
        (pack, length): (Id, u64),
        span: &Span,
    ) -> Result<Buffer> {
        let mut bytes = Buffer::new((span.to - span.from) as usize);
        let local = |whole: &Whole| whole.files.get(&span.pack).map(|(_, file)| file.clone());
        let mut file = local(&whole.lock().unwrap());
        let path = format!("packs/{}.pack", hex(&pack));
        if file.is_none() {
            if client.part(&path, span.from, &mut bytes)? {
                return Ok(bytes);
            }
            // One at a time: whoever waited here finds the pack that another brought.
            let mut whole = whole.lock().unwrap();
            file = local(&whole);
            if file.is_none() {
                let to = tmp.join(unique());
                if let Err(e) = client.whole(&path, &to, length) {
                    let _ = fs::remove_file(&to);
                    return Err(e);
                }
                let opened = Arc::new(File::open(&to)?);
                whole.files.insert(span.pack, (to, opened.clone()));
                file = Some(opened)
            }
        }
        let file = file.expect("the pack was brought");
        read_at(&file, &mut bytes, span.from).map_err(|_| {
            bad(format!(
                "the pack {} is shorter than its index says",
                client.url(&path)
            ))
        })?;
        Ok(bytes)
    }
    /// Bring some chunks, none of which is in `store`, into new packs of it. The records
    /// are gathered in a pack in `tmp` first, with those that they build on and that are
    /// not here, and `store` takes over from there what it can read back.
    fn turn(
        &mut self,
        store: &mut Store,
        part: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        let form = (self.info.profile, self.info.compact);
        let mut asked: HashSet<Id> = part.iter().copied().collect();
        let mut round: Vec<Id> = part.to_vec();
        let gathered = Store::gather(tmp, tmp, form, self.limits, |take| {
            while !round.is_empty() {
                self.find(&round)?;
                let spans = self.spans(&round);
                let mut next = Vec::new();
                let (client, whole, packs) = (&self.client, &self.whole, &self.packs);
                let lengths = &self.lengths;
                for group in spans.chunks(self.threads) {
                    let bodies = crate::parallel::map(self.threads, group, |span| {
                        let pack = (packs[span.pack as usize], lengths[&span.pack]);
                        Self::fetch(client, whole, tmp, pack, span)
                    });
                    for (span, body) in group.iter().zip(bodies) {
                        let body = body?;
                        for (id, place) in &span.records {
                            let start = (place.offset - span.from) as usize;
                            let record = &body[start..start + 36 + place.stored as usize];
                            if record[..32] != *id || record[32..36] != place.len.to_le_bytes() {
                                return Err(bad(format!(
                                    "a pack and its index disagree on a chunk at {}",
                                    self.address
                                )));
                            }
                            let payload = &record[36..];
                            let form = match place.stored == place.len {
                                true => Form::Alone,
                                false => codec::form(&payload[..payload.len().min(codec::START)])?,
                            };
                            let bases: &[Id] = match &form {
                                Form::Alone => &[],
                                Form::Delta(base) => std::slice::from_ref(base),
                                Form::Dense(bases) => bases,
                            };
                            for base in bases {
                                if !asked.contains(base) && !store.contains(base)? {
                                    asked.insert(*base);
                                    next.push(*base)
                                }
                            }
                            take(*id, place.len, Buffer::copy(payload))?
                        }
                    }
                }
                round = next
            }
            Ok(())
        })?;
        let taken = store.adopt(&gathered, part, dir, tmp);
        gathered.discard();
        taken
    }
    /// Let go of the packs that were brought whole, but for those that `keep` names.
    fn release(&self, keep: &HashSet<u32>) {
        let mut whole = self.whole.lock().unwrap();
        let gone: Vec<u32> = whole
            .files
            .keys()
            .copied()
            .filter(|pack| !keep.contains(pack))
            .collect();
        for pack in gone {
            if let Some((path, file)) = whole.files.remove(&pack) {
                drop(file);
                let _ = fs::remove_file(path);
            }
        }
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        self.release(&HashSet::new());
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// The pages that a page of a file names, if it names pages and not chunks.
fn children(kind: u8, payload: &[u8]) -> Result<Vec<Id>> {
    if kind != b'N' {
        return Ok(Vec::new());
    }
    let mut r = Reader(payload);
    let count = r.u64()?;
    if count.checked_mul(48) != Some(r.0.len() as u64) {
        return Err(bad("a page of a file is not as long as it says"));
    }
    let mut all = Vec::with_capacity(count as usize);
    for _ in 0..count {
        all.push(r.id()?);
        r.take(16)?;
    }
    Ok(all)
}

impl Source for Web {
    fn commits(&self) -> &Path {
        &self.commits
    }
    fn manifests(&self) -> &Path {
        &self.manifests
    }
    /// The commits are asked for one after another, since each says which came before
    /// it, and those of several branches side by side.
    fn history(&mut self, tips: &[Id], have: &mut Have<'_>) -> Result<()> {
        let mut seen = BTreeSet::new();
        let mut open: Vec<Id> = tips.to_vec();
        while !open.is_empty() {
            let mut round = Vec::new();
            for id in open.drain(..) {
                if seen.insert(id) && !have.contains(&id)? {
                    round.push(id);
                }
            }
            // One that was filed before is read from where it is.
            for id in round.iter().filter(|id| self.filed.contains(*id)) {
                open.extend(Commit::load(&self.commits, *id)?.parents())
            }
            for (kind, payload) in self.records("commits", &round, b"CM")? {
                open.extend(Commit::parse(&payload, kind == b'M')?.parents())
            }
        }
        Ok(())
    }
    fn trees(&mut self, ids: &[Id]) -> Result<()> {
        self.records("manifests", ids, b"T").map(drop)
    }
    fn files(&mut self, ids: &[(Id, bool)]) -> Result<()> {
        self.settle()?;
        let all: Vec<Id> = ids.iter().map(|(id, _)| *id).collect();
        self.records("manifests", &all, b"F")?;
        // The pages of the files that are wanted whole, level by level: a page says which
        // pages are below it. A page that was filed before came with all below it.
        let mut round = Vec::new();
        for (id, whole) in ids {
            if *whole && !self.forgotten.contains(id) {
                let raw = get(&self.manifests, b'F', *id)?;
                let mut r = Reader(&raw);
                r.take(20)?;
                round.push(r.id()?)
            }
        }
        while !round.is_empty() {
            let mut next = Vec::new();
            for (kind, payload) in self.records("manifests", &round, b"LN")? {
                next.extend(children(kind, &payload)?)
            }
            round = next
        }
        Ok(())
    }
    fn forgotten(&self, id: &Id) -> bool {
        self.forgotten.contains(id)
    }
    fn chunks(
        &mut self,
        store: &mut Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        self.find(wanted)?;
        let mut todo: Vec<(Place, Id)> = wanted.iter().map(|id| (self.index[id], *id)).collect();
        todo.sort_unstable_by_key(|(place, _)| (place.pack, place.offset));
        let (mut packs, mut chunks, mut bytes) = (Vec::new(), 0, 0);
        let mut at = 0;
        while at < todo.len() {
            let (start, mut size) = (at, 0u64);
            while at < todo.len() && (size < TURN || at == start) {
                size += 36 + u64::from(todo[at].0.stored);
                at += 1
            }
            let part: Vec<Id> = todo[start..at].iter().map(|(_, id)| *id).collect();
            let got = self.turn(store, &part, dir, tmp);
            // A pack that came whole stays for as long as a later turn reads from it.
            let later: HashSet<u32> = match got.is_ok() {
                true => todo[at..].iter().map(|(place, _)| place.pack).collect(),
                false => HashSet::new(),
            };
            self.release(&later);
            let got = got?;
            packs.extend(got.0);
            chunks += got.1;
            bytes += got.2
        }
        Ok((packs, chunks, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A login goes over https, and over http to this machine alone.
    #[test]
    fn a_login_goes_only_where_nobody_reads_it() {
        let safe = |address: &str| Client::new(address).unwrap().safe;
        for address in [
            "https://example.org/data.dvn",
            "https://example.org:8443/data.dvn",
            "http://localhost/data.dvn",
            "http://localhost:8080/data.dvn",
            "http://127.0.0.1:8080/data.dvn",
            "http://[::1]:8080/data.dvn",
            "http://[::1]/data.dvn",
        ] {
            assert!(safe(address), "{address}")
        }
        for address in [
            "http://example.org/data.dvn",
            "http://example.org:80/data.dvn",
            "http://localhost.example.org/data.dvn",
            "http://127.0.0.1.example.org/data.dvn",
            "http://10.0.0.1/data.dvn",
            "http://[2001:db8::1]/data.dvn",
        ] {
            assert!(!safe(address), "{address}")
        }
        // Without Git's word for it, an answer 401 has no login to send.
        let client = Client::new("http://example.org/data.dvn").unwrap();
        let error = client.asked(None).unwrap_err();
        assert_eq!((error.name, error.code), ("login-required", 5));
        assert!(error.message.contains("401") && error.message.contains("https"));
    }
}
