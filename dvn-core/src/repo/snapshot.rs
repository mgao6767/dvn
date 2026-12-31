//! Store a set of working files without publishing an index or a commit.
//! The caller decides which paths belong in the tree. Before it can use
//! the result, the packs and manifests must be sealed and the files rechecked.
use super::{CommitProgress, Repo};
use crate::{
    Error, Result, bad,
    buffer::Buffer,
    device::Gpu,
    format::*,
    limits::Shares,
    map::{self, Chunks, Look, Map, Near, Old},
    model::{Tree, save_tree},
    pack::{Encoded, Store, Tables, Writer},
    pages::{self, Builder, Profile},
    scan,
    table::{Samples, Shape, layout::Layout},
};
use std::{
    cell::Cell,
    fs::File,
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub(super) enum Check {
    Reused,
    /// A stash verifies the index and working files together before publication.
    WithStash,
}

pub(super) struct Snapshot<'a> {
    pub tree: Tree,
    pub id: Id,
    pub stamps: Vec<(&'a String, scan::Stamp)>,
    pub packs: Vec<Id>,
    pub total: u64,
    pub payload: u64,
    pub reused: u64,
    pub pending: u64,
    pub base_bytes: u64,
}

impl Repo {
    pub(super) fn snapshot<'a>(
        &self,
        names: &'a [(String, u64)],
        old: &Tree,
        mut tree: Tree,
        check: Check,
        progress: &mut dyn FnMut(CommitProgress<'_>) -> ControlFlow<()>,
    ) -> Result<Snapshot<'a>> {
        let gpu = Gpu::open(self.device)?;
        let history = self.store()?;
        let mut view = history.share();
        let packs = self.db.join("packs");
        let tmp = self.db.join("tmp");
        // Work on dense chunks waits for one of a few places, so the buffers of all other
        // workers can stay as many as without such chunks.
        self.limits.apply(false);
        let shares = self.limits.writing(&packs).aside(history.bench_cost());
        let workers = shares.workers;
        let mut writer = Writer::new(&packs, &tmp, &mut view, shares.both(), shares.into());
        let manifests = self.db.join("manifests");
        let records = Records::new(&manifests, self.limits);
        let source = Source {
            repo: self,
            history: &history,
            manifests: &manifests,
            old,
            shares,
        };
        let mut stamps = Vec::with_capacity(names.len());
        let mut total = 0u64;
        let mut rest = names;
        while !rest.is_empty() {
            let (group, tail) = rest.split_at(source.group_size(rest));
            rest = tail;
            let mut ready = if group.len() > 1 {
                crate::parallel::map(workers, group, |(p, len)| source.small(p, *len))
            } else {
                Vec::new()
            }
            .into_iter();
            for (p, _) in group {
                let small = ready.next().transpose()?;
                let (id, size, stamp) = source.save(
                    p,
                    small,
                    gpu.as_ref(),
                    &records,
                    &mut writer,
                    |offset, payload| {
                        let logical_bytes = total
                            .checked_add(offset)
                            .ok_or_else(|| bad("tracked byte count overflow"))?;
                        if progress(CommitProgress {
                            path: p,
                            file_bytes: offset,
                            logical_bytes,
                            new_payload_bytes: payload,
                        })
                        .is_break()
                        {
                            return Err(crate::watch::cancelled());
                        }
                        Ok(())
                    },
                )?;
                total = total
                    .checked_add(size)
                    .ok_or_else(|| Error::unsupported("tracked byte count overflow"))?;
                tree.insert(p.clone(), id);
                stamps.push((p, stamp));
            }
        }
        let id = seal(&mut writer, &records, &manifests, &tree)?;
        let saved = Snapshot {
            tree,
            id,
            stamps,
            packs: std::mem::take(&mut writer.packs),
            total,
            payload: writer.payload,
            reused: writer.reused_history,
            pending: writer.reused_pending,
            base_bytes: writer.base_bytes,
        };
        drop(writer);
        if saved.reused != 0 && matches!(check, Check::Reused) {
            let files = names.iter().map(|(p, _)| (p.as_str(), saved.tree[p]));
            self.check_saved(&view, files)?;
        }
        crate::parallel::map(workers, &saved.stamps, |(p, stamp)| {
            if scan::stamp(&self.root, p)?.as_ref() == Some(stamp) {
                return Ok(());
            }
            Err(scan::changed(p))
        })
        .into_iter()
        .collect::<Result<()>>()?;
        Ok(saved)
    }
}

// Packs and manifests are independent until the caller publishes the new state.
fn seal(writer: &mut Writer<'_>, records: &Records, manifests: &Path, tree: &Tree) -> Result<Id> {
    let lists = || records.flush().and_then(|()| save_tree(manifests, tree));
    let (tree_id, sealed) = if writer.seals_alongside() {
        std::thread::scope(|scope| {
            let watch = crate::watch::current();
            let sealing = scope.spawn(|| crate::watch::within(watch, || writer.seal()));
            let tree_id = lists();
            let sealed = sealing.join();
            (
                tree_id,
                sealed.unwrap_or_else(|e| std::panic::resume_unwind(e)),
            )
        })
    } else {
        (Ok(lists()?), writer.seal())
    };
    sealed?;
    tree_id
}

struct Source<'a> {
    repo: &'a Repo,
    history: &'a Store,
    manifests: &'a Path,
    old: &'a Tree,
    shares: Shares,
}
impl Source<'_> {
    fn base(&self, p: &str) -> Option<Id> {
        self.old.get(p).copied().filter(|_| self.repo.compact)
    }
    fn versions(&self, p: &str, threads: usize) -> Versions<'_> {
        Versions::new(
            (self.history, self.manifests),
            self.repo.root.join(p),
            self.base(p),
            self.repo.dense,
            threads,
        )
    }
    /// Workers share a group of small files, or the chunks of one larger file.
    fn group_size(&self, rest: &[(String, u64)]) -> usize {
        if self.shares.workers == 1 {
            return 1;
        }
        let mut held = 0;
        let mut small = |&&(_, len): &&(String, u64)| {
            held += crate::buffer::footprint(len.min(scan::SMALL) as usize);
            // Each file waits with its chunks and their compressed forms.
            len < scan::SMALL && held <= self.shares.room / 3
        };
        rest.iter().take(512).take_while(&mut small).count().max(1)
    }
    fn encode(
        &self,
        versions: &Versions<'_>,
        key: Id,
        base: Option<Id>,
        offset: u64,
        bytes: &[u8],
    ) -> Result<Encoded> {
        let near = || match self.repo.profile == Profile::Gear {
            true => versions.near(offset, bytes),
            // A fixed block builds on the one that was there before.
            false => Ok(base.map(|id| Near::one(id, offset))),
        };
        self.history.encode(
            &key,
            bytes,
            offset,
            near,
            &|| versions.tables(),
            self.repo.delta_depth,
        )
    }
    fn small(&self, p: &str, limit: u64) -> Result<SmallFile> {
        let repo = self.repo;
        let mut parts = Vec::new();
        let mut held = 0;
        let (size, stamp) = scan::scan_with(
            &repo.root,
            p,
            repo.profile,
            (1, 0),
            None,
            None,
            |_| Ok(None),
            |_, _, _, _| Ok(()),
            |key, (), bytes| {
                held += bytes.len() as u64;
                if held > limit {
                    return Err(scan::changed(p));
                }
                parts.push((key, bytes));
                Ok(())
            },
        )?;
        // A matching ID lets us reuse the manifest. Its chunks trigger
        // check_saved. An empty file has no chunks, so the manifest writer
        // must check its file record and leaf just as in a serial scan.
        let reused_manifest = if let Some(&old) = self.old.get(p)
            && !parts.is_empty()
        {
            let mut builder = Builder::new(repo.profile, None);
            for (key, bytes) in &parts {
                builder.push(*key, bytes.len() as u32)?;
            }
            (builder.finish()? == old).then_some(old)
        } else {
            None
        };
        let mut bases = match reused_manifest {
            Some(_) => None,
            None => Some(Bases::new(self.manifests, repo.profile, self.base(p))?),
        };
        let versions = self.versions(p, 1);
        let mut offset = 0;
        let chunks = parts
            .into_iter()
            .map(|(key, bytes)| {
                let encoded = match &mut bases {
                    Some(bases) => {
                        let base = bases.next(bytes.len())?;
                        self.encode(&versions, key, base, offset, &bytes)?
                    }
                    None => Encoded::known(),
                };
                offset += bytes.len() as u64;
                Ok((key, bytes, encoded))
            })
            .collect::<Result<_>>()?;
        Ok(SmallFile {
            chunks,
            reused_manifest,
            size,
            stamp,
        })
    }
    /// Both scan paths feed the same writer, manifest builder and progress callback.
    fn save(
        &self,
        p: &str,
        small: Option<SmallFile>,
        gpu: Option<&Gpu>,
        records: &Records,
        writer: &mut Writer<'_>,
        mut progress: impl FnMut(u64, u64) -> Result<()>,
    ) -> Result<(Id, u64, scan::Stamp)> {
        let repo = self.repo;
        let reused_manifest = small.as_ref().and_then(|file| file.reused_manifest);
        let mut builder = Builder::new(repo.profile, Some(records));
        let mut offset = 0u64;
        let budget = BaseBudget::default();
        let mut accept = |key: Id, encoded: Encoded, bytes: Buffer| {
            budget.record(encoded.delta);
            let len = bytes.len();
            writer.add(key, bytes, encoded)?;
            if reused_manifest.is_none() {
                builder.push(key, len as u32)?;
            }
            offset = offset
                .checked_add(len as u64)
                .ok_or_else(|| bad("file length overflow"))?;
            progress(offset, writer.payload)
        };
        let (size, stamp) = if let Some(file) = small {
            for (key, bytes, encoded) in file.chunks {
                accept(key, encoded, bytes)?;
            }
            (file.size, file.stamp)
        } else {
            let mut bases = Bases::new(self.manifests, repo.profile, self.base(p))?;
            let versions = self.versions(p, repo.limits.benches());
            let place = |at| {
                let (start, _) = versions.map.get()?.as_ref()?.span(at, 0)?;
                u64::try_from(start).ok()
            };
            scan::scan_with(
                &repo.root,
                p,
                repo.profile,
                self.shares.both(),
                gpu,
                self.old.get(p).map(|&file| scan::Earlier {
                    manifests: self.manifests,
                    file,
                    place: Some(&place),
                }),
                |len| match repo.profile == Profile::Gear {
                    true => Ok(None),
                    false => Ok(budget.filter(bases.next(len)?)),
                },
                |key, base, offset, bytes| self.encode(&versions, key, base, offset, bytes),
                accept,
            )?
        };
        let id = match reused_manifest {
            Some(id) => id,
            None => builder.finish()?,
        };
        Ok((id, size, stamp))
    }
}

struct SmallFile {
    chunks: Vec<(Id, Buffer, Encoded)>,
    /// The existing manifest to keep in place of writing one.
    reused_manifest: Option<Id>,
    size: u64,
    stamp: scan::Stamp,
}
// Walks the previous manifest beside a new scan to find the old chunk at the same offset.
// One of another length helps where content was inserted or removed after its start.
struct Bases<'a> {
    cursor: Option<pages::Cursor<'a>>,
    old_offset: u64,
    offset: u64,
}
impl<'a> Bases<'a> {
    fn new(dir: &'a Path, profile: Profile, previous: Option<Id>) -> Result<Self> {
        Ok(Self {
            cursor: previous
                .map(|id| pages::Cursor::open(dir, profile, id))
                .transpose()?,
            old_offset: 0,
            offset: 0,
        })
    }
    fn next(&mut self, len: usize) -> Result<Option<Id>> {
        let mut base = None;
        while self.old_offset <= self.offset
            && let Some(cursor) = &mut self.cursor
        {
            let Some((id, old_len)) = cursor.next(|_| {})? else {
                self.cursor = None;
                break;
            };
            if self.old_offset == self.offset {
                base = Some(id)
            }
            self.old_offset += u64::from(old_len);
        }
        self.offset = self
            .offset
            .checked_add(len as u64)
            .ok_or_else(|| bad("file length overflow"))?;
        Ok(base)
    }
}
// Stop reading bases for a while once several in a row produce no useful delta.
#[derive(Default)]
struct BaseBudget {
    misses: Cell<u8>,
    skip: Cell<u8>,
}
impl BaseBudget {
    fn filter(&self, base: Option<Id>) -> Option<Id> {
        if base.is_some() && self.skip.get() > 0 {
            self.skip.set(self.skip.get() - 1);
            return None;
        }
        base
    }
    fn record(&self, delta: Option<bool>) {
        match delta {
            Some(true) => self.misses.set(0),
            Some(false) if self.misses.get() == 3 => {
                self.misses.set(0);
                self.skip.set(31)
            }
            Some(false) => self.misses.set(self.misses.get() + 1),
            None => {}
        }
    }
}
/// What both versions of a large file say about each other. All of this only helps to store
/// the new one well, so where that cannot be read while looking for places, it is as if it were not there. An old
/// chunk that is then built on has to be sound, as everywhere.
struct Versions<'a> {
    history: &'a Store,
    manifests: &'a Path,
    path: PathBuf,
    /// The old version, if chunks may build on it.
    file: Option<Id>,
    /// Whether a chunk may build on others of another length.
    dense: bool,
    threads: usize,
    // Most commits find most files as they were, and then nobody asks for any of these.
    chunks: OnceLock<Chunks>,
    layouts: OnceLock<(Option<Layout>, Option<Layout>)>,
    map: OnceLock<Option<Map>>,
}
impl<'a> Versions<'a> {
    fn new(
        (history, manifests): (&'a Store, &'a Path),
        path: PathBuf,
        file: Option<Id>,
        dense: bool,
        threads: usize,
    ) -> Self {
        Self {
            history,
            manifests,
            path,
            file,
            dense,
            threads,
            chunks: OnceLock::new(),
            layouts: OnceLock::new(),
            map: OnceLock::new(),
        }
    }
    fn tables(&self) -> Tables<'_> {
        let (new, old) = self.layouts.get_or_init(|| self.read().unwrap_or_default());
        Tables {
            new: new.as_ref(),
            old: old.as_ref(),
        }
    }
    /// The same for looking for places. Samples of columns are only in columns, so where one
    /// version is no table, as after a download that broke off, both are taken as bytes.
    fn both(&self) -> Tables<'_> {
        let tables = self.tables();
        match tables.new.is_some() && tables.old.is_some() {
            true => tables,
            false => Tables::default(),
        }
    }
    fn read(&self) -> Result<(Option<Layout>, Option<Layout>)> {
        let file = File::open(&self.path)?;
        let size = file.metadata()?.len();
        if size < scan::SMALL {
            return Ok((None, None));
        }
        let new = Layout::read(size, |bytes, at| read_at(&file, bytes, at));
        let old = match self.file.filter(|_| new.is_some()) {
            Some(old) => {
                let mut old = Stored::open(self.history, self.manifests, old)?;
                Layout::read(old.size, |bytes, at| old.read(bytes, at))
            }
            None => None,
        };
        Ok((new, old))
    }
    fn chunks(&self) -> &Chunks {
        self.chunks.get_or_init(|| {
            let mut start = 0;
            let profile = self.history.profile();
            // There can be millions, and a list that grows takes up to three times as much.
            let count = self.file.and_then(|file| {
                let old = pages::Cursor::open(self.manifests, profile, file);
                usize::try_from(old.ok()?.count()).ok()
            });
            let mut all = Vec::with_capacity(count.unwrap_or(0).min(1 << 24));
            if let Some(file) = self.file {
                let read = pages::visit(
                    self.manifests,
                    profile,
                    file,
                    None,
                    |_| {},
                    |id, len| {
                        all.push(Old { start, id, len });
                        start += u64::from(len);
                        Ok(())
                    },
                );
                if read.is_err() {
                    all.clear()
                }
            }
            Chunks(all)
        })
    }
    fn map(&self) -> Option<&Map> {
        let make = || {
            let file = File::open(&self.path).ok()?;
            let size = file.metadata().ok()?.len();
            let old = self.chunks();
            let tables = self.tables();
            let (start, ratio) = match (tables.new, tables.old) {
                (Some(new), Some(old)) => new.beside(old),
                _ => ((0, 0), self.lines(&file).unwrap_or((1, 1))),
            };
            Map::new(&Look {
                threads: self.threads,
                old,
                size,
                start,
                ratio,
                samples: &|starts, count| {
                    let mut samples = Samples::new();
                    for &at in starts {
                        let bytes = map::stretch(&file, at)?;
                        self.sample(&mut samples, count, at, &bytes)
                    }
                    Ok(samples.ready())
                },
                find: &|samples, old| self.history.find_in(old, samples, self.both().old),
            })
        };
        self.map.get_or_init(make).as_ref()
    }
    fn sample(&self, samples: &mut Samples, count: usize, at: u64, bytes: &[u8]) {
        let shape = Tables::shape(self.both().new, at, bytes).unwrap_or(Shape::Plain);
        samples.take(count, at, bytes, &shape, &shape.split(bytes))
    }
    /// How many old bytes hold a line for how many new ones. Lines have no fixed length,
    /// but their average hardly varies along a file. Both are taken from equally many
    /// bytes, so that equal files have equal averages.
    fn lines(&self, file: &File) -> Option<map::Ratio> {
        let mut old = Stored::open(self.history, self.manifests, self.file?).ok()?;
        let len = scan::SMALL.min(old.size) as usize;
        let (mut a, mut b) = (vec![0; len], vec![0; len]);
        read_at(file, &mut b, 0).ok()?;
        old.read(&mut a, 0).ok()?;
        crate::table::text::detect(&a).and(crate::table::text::detect(&b))?;
        let lines = |bytes: &[u8]| bytes.iter().filter(|b| **b == b'\n').count().max(1) as u64;
        Some((lines(&b), lines(&a)))
    }
    /// The old chunks that most likely hold the content of a new one. This depends on
    /// nothing but the two versions, or equal commits could store different bytes. Only a
    /// failure to read one of them while looking changes it.
    fn near(&self, offset: u64, bytes: &[u8]) -> Result<Option<Near>> {
        const SAMPLES: usize = 256;
        let len = bytes.len();
        let whole = |old: Old| Near::one(old.id, old.start);
        let same = self.chunks().starting(offset);
        if let Some(old) = same.filter(|old| old.len as usize == len) {
            return Ok(Some(whole(old)));
        }
        // This also learns the layouts, which must not happen at a bench.
        let map = if self.dense { self.map() } else { None };
        let span = map.and_then(|map| map.span(offset, len));
        let around = span.and_then(|(start, end)| {
            let middle = start + (end - start) / 2;
            self.chunks().holding(u64::try_from(middle).ok()?)
        });
        let (Some(span), Some(around)) = (span, around) else {
            return Ok(same.map(whole));
        };
        if let Some(gap) = map.and_then(|map| map.gap(offset, len)) {
            return Ok(self.chunks().around_gap(gap, len));
        }
        // The place is known to a part of a chunk. The one that is there tells the rest.
        let samples = self.history.at_bench(|| {
            let mut samples = Samples::new();
            self.sample(&mut samples, SAMPLES, offset, bytes);
            samples.ready()
        });
        let find = self.history.find_in(around, &samples, self.both().old);
        let span = Map::exact((offset, len), span, find?);
        Ok(self.chunks().between(span))
    }
}
/// A committed file, for a few reads that mostly go forward.
struct Stored<'a> {
    history: &'a Store,
    manifests: &'a Path,
    file: Id,
    size: u64,
    /// What follows the chunk held here.
    rest: pages::Cursor<'a>,
    /// A chunk and where it starts.
    held: (u64, Buffer),
}
impl<'a> Stored<'a> {
    fn open(history: &'a Store, manifests: &'a Path, file: Id) -> Result<Self> {
        let rest = pages::Cursor::open(manifests, history.profile(), file)?;
        Ok(Self {
            history,
            manifests,
            file,
            size: rest.size,
            rest,
            held: (0, Buffer::default()),
        })
    }
    fn read(&mut self, mut bytes: &mut [u8], mut at: u64) -> Result<()> {
        while !bytes.is_empty() {
            if at < self.held.0 {
                self.rest = pages::Cursor::open(self.manifests, self.history.profile(), self.file)?;
                self.held = (0, Buffer::default())
            }
            let end = self.held.0 + self.held.1.len() as u64;
            if at >= end {
                let mut skip = at - end;
                let found = self.rest.after(&mut skip)?;
                let (id, len) = found.ok_or_else(|| bad("read outside a file"))?;
                self.held = (at - skip, self.history.read(id, len)?)
            }
            let from = &self.held.1[(at - self.held.0) as usize..];
            let take = from.len().min(bytes.len());
            bytes[..take].copy_from_slice(&from[..take]);
            bytes = &mut bytes[take..];
            at += take as u64
        }
        Ok(())
    }
}
