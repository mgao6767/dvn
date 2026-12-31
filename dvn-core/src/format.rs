mod rename;

use crate::{Error, Limits, Result, bad};
use rename::rename_record;
pub(crate) use rename::{install_file, move_exclusive};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
pub(crate) use tempfile::TempPath;

pub type Id = [u8; 32];
pub const BLOCK: usize = 256 * 1024;
pub const LIMIT: usize = 64 * 1024 * 1024;
/// What every record and every hashed message starts with: the name, a zero byte and
/// the version of the framing.
// RDV is from rdv, the name that dvn had up to 0.3.0. These bytes are in every record and
// in every ID, so they stay.
const MAGIC: [u8; 5] = *b"RDV\0\x01";
/// What precedes the data in every hashed message.
pub fn domain(kind: u8, len: u64) -> [u8; 14] {
    let mut prefix = [0; 14];
    prefix[..5].copy_from_slice(&MAGIC);
    prefix[5] = kind;
    prefix[6..].copy_from_slice(&len.to_le_bytes());
    prefix
}
pub fn id(kind: u8, data: &[u8]) -> Id {
    let mut h = blake3::Hasher::new();
    h.update(&domain(kind, data.len() as u64));
    h.update(data);
    *h.finalize().as_bytes()
}
pub fn hex(id: &Id) -> String {
    blake3::Hash::from_bytes(*id).to_hex().to_string()
}
pub fn parse(s: &str) -> Result<Id> {
    blake3::Hash::from_hex(s)
        .map(|h| *h.as_bytes())
        .map_err(|_| bad("invalid object ID"))
}
/// The header and the ID at the end of every record.
const OVERHEAD: usize = 16 + size_of::<Id>();
fn record_id(kind: u8, data: &[u8]) -> Result<Id> {
    if data.len() > LIMIT {
        return Err(Error::unsupported(
            "metadata exceeds experimental 64 MiB record limit",
        ));
    }
    Ok(id(kind, data))
}
pub fn frame(kind: u8, data: &[u8]) -> Result<Vec<u8>> {
    Ok(framed(kind, data, record_id(kind, data)?))
}
fn framed(kind: u8, data: &[u8], key: Id) -> Vec<u8> {
    let mut out = Vec::with_capacity(OVERHEAD + data.len());
    out.extend(MAGIC);
    out.extend([kind, 0, 0]);
    out.extend((data.len() as u64).to_le_bytes());
    out.extend(data);
    out.extend(key);
    out
}
pub fn unframe(raw: &[u8], kind: u8, expected: Option<Id>) -> Result<&[u8]> {
    let mut r = Reader(raw);
    if r.take(MAGIC.len())? != MAGIC || r.take(3)? != [kind, 0, 0] {
        return Err(bad("unsupported or corrupt record header"));
    }
    let n = usize::try_from(r.u64()?).map_err(|_| bad("record too large"))?;
    let data = r.take(n)?;
    let stored = r.id()?;
    r.end()?;
    if id(kind, data) != stored || expected.is_some_and(|v| v != stored) {
        return Err(bad("record ID mismatch"));
    }
    Ok(data)
}
/// The requested ID can name one of several record kinds, for
/// example an ordinary commit or a merge. Check both before use.
pub(crate) fn unframe_any<'a>(raw: &'a [u8], kinds: &[u8], expected: Id) -> Result<(u8, &'a [u8])> {
    let kind = *raw
        .get(MAGIC.len())
        .ok_or_else(|| bad("a record is cut short"))?;
    if !kinds.contains(&kind) {
        return Err(bad("a record is of another kind than its place says"));
    }
    Ok((kind, unframe(raw, kind, Some(expected))?))
}
/// Open an ordinary file without following a link in its last component. Checking the
/// open handle costs one lookup and leaves no gap between the check and the read.
pub fn open_record(path: &Path) -> Result<File> {
    Ok(record(path)?.0)
}
fn no_follow() -> fs::OpenOptions {
    let mut opts = File::options();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        opts.custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Nonblocking keeps a planted FIFO from hanging the open.
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    opts
}

/// Hold the directory itself while an operation owns its contents.
/// Opening a replacement link must never redirect cleanup.
pub(crate) fn open_directory(path: &Path) -> Result<File> {
    let dir = no_follow().open(path)?;
    let m = dir.metadata()?;
    if !m.is_dir() || crate::paths::link(&m) {
        return Err(bad(format!(
            "expected a repository directory: {}",
            path.display()
        )));
    }
    Ok(dir)
}

fn record(path: &Path) -> Result<(File, fs::Metadata)> {
    let ordinary = || {
        bad(format!(
            "expected an ordinary repository record: {}",
            path.display()
        ))
    };
    let file = no_follow().open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return ordinary();
        }
        if e.kind() == std::io::ErrorKind::NotFound {
            bad(format!("missing repository record {}", path.display()))
        } else {
            e.into()
        }
    })?;
    let m = file.metadata()?;
    if !m.is_file() || crate::paths::link(&m) {
        return Err(ordinary());
    }
    Ok((file, m))
}
/// Read from an absolute offset until the buffer is full or the file ends. Works
/// independently of the file cursor.
pub fn read_some_at(f: &File, buf: &mut [u8], offset: u64) -> Result<usize> {
    let mut used = 0;
    while used < buf.len() {
        let at = offset + used as u64;
        #[cfg(unix)]
        let result = std::os::unix::fs::FileExt::read_at(f, &mut buf[used..], at);
        #[cfg(windows)]
        let result = std::os::windows::fs::FileExt::seek_read(f, &mut buf[used..], at);
        match result {
            Ok(0) => break,
            Ok(n) => used += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(used)
}
/// Fill the whole buffer from an absolute offset in a pack.
pub fn read_at(f: &File, buf: &mut [u8], offset: u64) -> Result<()> {
    if read_some_at(f, buf, offset)? < buf.len() {
        return Err(bad("truncated pack"));
    }
    Ok(())
}
pub fn read_small(path: &Path) -> Result<Vec<u8>> {
    Ok(read_record(path, LIMIT + 48)?.0)
}
pub fn read_record(path: &Path, limit: usize) -> Result<(Vec<u8>, fs::Metadata)> {
    let (mut f, metadata) = record(path)?;
    let len = metadata.len();
    if len > limit.min(LIMIT + 48) as u64 {
        return Err(bad("oversize record"));
    }
    // Records are immutable, so the length is final and one read collects them.
    let mut v = vec![0; len as usize];
    f.read_exact(&mut v)?;
    Ok((v, metadata))
}
pub struct Reader<'a>(pub &'a [u8]);
impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self
            .0
            .split_at_checked(n)
            .ok_or_else(|| bad("truncated record"))?;
        self.0 = b;
        Ok(a)
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub fn id(&mut self) -> Result<Id> {
        Ok(self.take(32)?.try_into().unwrap())
    }
    pub fn opt(&mut self) -> Result<Option<Id>> {
        match self.take(1)?[0] {
            0 => Ok(None),
            1 => Ok(Some(self.id()?)),
            _ => Err(bad("invalid presence flag")),
        }
    }
    pub fn string(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| bad("invalid UTF-8"))
    }
    pub fn end(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(bad("trailing data"))
        }
    }
}
pub fn opt(v: &mut Vec<u8>, x: Option<Id>) {
    v.push(x.is_some() as u8);
    if let Some(i) = x {
        v.extend(i)
    }
}
pub fn string(v: &mut Vec<u8>, s: &str) -> Result<()> {
    let n = u32::try_from(s.len()).map_err(|_| bad("string too long"))?;
    v.extend(n.to_le_bytes());
    v.extend(s.as_bytes());
    Ok(())
}
pub fn sync_dir(p: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(p)?.sync_all()?;
    let _ = p;
    Ok(())
}
static SEQ: AtomicU64 = AtomicU64::new(0);
pub fn unique() -> String {
    format!(
        "{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}
fn write_synced(mut file: File, data: &[u8]) -> std::io::Result<()> {
    file.write_all(data)?;
    file.sync_all()
}

pub fn synced_new(path: &Path, data: &[u8]) -> Result<()> {
    Ok(write_synced(File::create_new(path)?, data)?)
}

/// Claim the path before taking responsibility for its cleanup. Keep
/// create_new's permissions and file attributes when publishing it.
pub(crate) fn temporary(path: PathBuf) -> std::io::Result<(File, TempPath)> {
    let path = if path.is_absolute() {
        path
    } else {
        std::path::absolute(path)?
    };
    let file = File::create_new(&path)?;
    Ok((file, TempPath::try_from_path(path)?))
}

/// A successful installation releases the old name immediately, even
/// if syncing the directory or writing an index later fails.
pub(crate) fn install_temporary(
    tmp: &mut TempPath,
    path: &Path,
    replace: bool,
) -> std::io::Result<()> {
    install_file(tmp, path, replace)?;
    tmp.disable_cleanup(true);
    Ok(())
}

/// The caller syncs the destination directory.
pub(crate) fn install_bytes(tmp: &Path, path: &Path, data: &[u8], replace: bool) -> Result<()> {
    let (file, mut tmp) = temporary(tmp.to_owned())?;
    write_synced(file, data)?;
    Ok(install_temporary(&mut tmp, path, replace)?)
}

/// Sync the file before renaming it. The caller decides when the
/// directory is ready to sync, including retries that reuse a record.
pub(crate) fn install_record(path: &Path, data: &[u8], replace: bool) -> Result<()> {
    let tmp = path.parent().unwrap().join(format!("tmp-{}", unique()));
    install_bytes(&tmp, path, data, replace)
}

pub fn publish(path: &Path, data: &[u8]) -> Result<()> {
    install_record(path, data, true)?;
    if path.file_name().is_some_and(|n| n == "HEAD") {
        io_fault("head-sync")?;
    }
    sync_dir(path.parent().unwrap())
}
pub fn put(dir: &Path, kind: u8, data: &[u8]) -> Result<Id> {
    let key = put_with(dir, kind, data, |path, bytes| {
        install_record(path, bytes, false)
    })?;
    // An interrupted writer may have renamed this record without
    // syncing its directory. Even a verified record needs this barrier.
    io_fault("record-dir-sync")?;
    sync_dir(dir)?;
    Ok(key)
}

pub(crate) fn put_with(
    dir: &Path,
    kind: u8,
    data: &[u8],
    write: impl FnOnce(&Path, &[u8]) -> Result<()>,
) -> Result<Id> {
    let key = record_id(kind, data)?;
    let p = dir.join(hex(&key));
    if p.try_exists()? {
        unframe(&read_small(&p)?, kind, Some(key))?;
    } else {
        write(&p, &framed(kind, data, key))?;
    }
    Ok(key)
}
/// Records waiting to be written together.
const BATCH: usize = 512;
pub(crate) const WRITERS: usize = 16;
/// Files open at once, small enough for the default descriptor limit of every system.
pub(crate) const OPEN: usize = 128;
struct Waiting {
    kind: u8,
    key: Id,
    framed: Vec<u8>,
}
struct Unsynced {
    file: File,
    tmp: TempPath,
    path: PathBuf,
    published: AtomicBool,
}
impl Drop for Unsynced {
    fn drop(&mut self) {
        // Each worker publishes independently. All have joined before
        // cleanup, even if one failed or panicked.
        self.tmp.disable_cleanup(*self.published.get_mut());
    }
}
/// Write a record under a temporary name, unless a sound copy of it is already there.
fn create(dir: &Path, record: &Waiting) -> Result<Option<Unsynced>> {
    let path = dir.join(hex(&record.key));
    if path.try_exists()? {
        unframe(&read_small(&path)?, record.kind, Some(record.key))?;
        return Ok(None);
    }
    let (mut file, tmp) = temporary(dir.join(format!("tmp-{}", unique())))?;
    file.write_all(&record.framed)?;
    Ok(Some(Unsynced {
        file,
        tmp,
        path,
        published: AtomicBool::new(false),
    }))
}
#[derive(Default)]
struct Queue {
    bytes: usize,
    ids: BTreeSet<Id>,
    waiting: Vec<Waiting>,
}
/// Writes many small records while sharing the cost of device flushes. A record gets
/// its final name only after its own sync, so an existing name always means complete
/// bytes. Call `flush` before publishing anything that refers to the records.
pub struct Records {
    dir: PathBuf,
    room: usize,
    queue: RefCell<Queue>,
}
impl Records {
    pub fn new(dir: &Path, limits: Limits) -> Self {
        Self::with_room(dir, limits.ahead())
    }
    pub(crate) fn with_room(dir: &Path, room: usize) -> Self {
        Self {
            dir: dir.to_owned(),
            room,
            queue: RefCell::default(),
        }
    }
    pub fn put(&self, kind: u8, data: &[u8]) -> Result<Id> {
        let key = record_id(kind, data)?;
        let mut queue = self.queue.borrow_mut();
        if queue.ids.contains(&key) {
            return Ok(key);
        }
        // A single large tree may need more than the record budget. Give
        // it a batch of its own instead of queuing hundreds of such trees.
        if queue.bytes != 0 && queue.bytes + data.len() + OVERHEAD > self.room {
            drop(queue);
            self.flush()?;
            queue = self.queue.borrow_mut();
        }
        let framed = framed(kind, data, key);
        queue.bytes += framed.len();
        queue.ids.insert(key);
        queue.waiting.push(Waiting { kind, key, framed });
        let full = queue.waiting.len() == BATCH || queue.bytes >= self.room;
        drop(queue);
        if full {
            self.flush()?;
        }
        Ok(key)
    }
    pub fn flush(&self) -> Result<()> {
        let waiting = std::mem::take(&mut *self.queue.borrow_mut()).waiting;
        if waiting.is_empty() {
            return Ok(());
        }
        // Resolved once here, since every rename on Windows needs the verbatim form.
        #[cfg(windows)]
        let dir = self.dir.canonicalize()?;
        #[cfg(unix)]
        let dir = self.dir.clone();
        for batch in waiting.chunks(OPEN) {
            // Creating every file before syncing the first keeps a hard disk from moving
            // back and forth for each one. The files stay open, since a virus scanner may
            // look at each file that is opened again.
            let mut files = Vec::new();
            for record in batch {
                files.extend(create(&dir, record)?);
            }
            let publish = |item: &Unsynced| -> Result<()> {
                #[cfg(feature = "fault-injection")]
                if std::ptr::eq(item, &files[0]) {
                    io_fault("first-record-sync")?;
                }
                item.file.sync_all()?;
                rename_record(&item.tmp, &item.path)?;
                item.published.store(true, Ordering::Relaxed);
                stop_at("record-renamed", Some(&item.tmp));
                Ok(())
            };
            crate::parallel::map(WRITERS, &files, publish)
                .into_iter()
                .collect::<Result<()>>()?;
        }
        // Also after finding every record present: a commit that stopped early may have
        // renamed them without getting this far.
        sync_dir(&self.dir)
    }
}
pub fn get(dir: &Path, kind: u8, key: Id) -> Result<Vec<u8>> {
    let v = read_small(&dir.join(hex(&key)))?;
    Ok(unframe(&v, kind, Some(key))?.to_vec())
}
pub fn stop(point: &str) {
    stop_at(point, None)
}
pub(crate) fn stop_at(point: &str, temporary: Option<&Path>) {
    // Only opt-in instrumented test builds interrupt processes.
    if cfg!(feature = "fault-injection") && std::env::var("DVN_TEST_STOP").as_deref() == Ok(point) {
        // A competing process can try the lock at this exact boundary.
        if std::env::var_os("DVN_TEST_WAIT").is_some() {
            if let Some(name) = temporary.and_then(Path::file_name) {
                eprintln!("{point} {}", name.to_string_lossy());
            } else {
                eprintln!("{point}");
            }
            let mut reply = [0];
            if std::io::stdin().read_exact(&mut reply).is_ok() && reply == *b"+" {
                return;
            }
        }
        std::process::exit(86)
    }
}
pub fn io_fault(point: &str) -> Result<()> {
    if cfg!(feature = "fault-injection") && std::env::var("DVN_TEST_IO").as_deref() == Ok(point) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            format!("injected I/O failure at {point}"),
        )
        .into());
    }
    Ok(())
}

#[test]
fn a_transferred_record_must_match_its_kind_and_requested_id() {
    let payload = b"contents";
    let raw = frame(b'M', payload).unwrap();
    let key = id(b'M', payload);
    assert_eq!(unframe_any(&raw, b"CM", key).unwrap(), (b'M', &payload[..]));
    assert!(unframe_any(&raw, b"FLN", key).is_err());
    assert!(unframe_any(&raw, b"CM", id(b'C', payload)).is_err());
    for end in 0..raw.len() {
        assert!(unframe_any(&raw[..end], b"CM", key).is_err());
    }
}

#[test]
fn installation_cleans_up_only_what_it_created() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().join("tmp");
    let path = dir.path().join("published");
    fs::write(&path, b"before").unwrap();
    fs::write(&tmp, b"keep").unwrap();
    assert!(install_bytes(&tmp, &path, b"after", true).is_err());
    assert_eq!(fs::read(&tmp).unwrap(), b"keep");
    assert_eq!(fs::read(&path).unwrap(), b"before");

    fs::remove_file(&tmp).unwrap();
    assert!(install_bytes(&tmp, &path, b"after", false).is_err());
    assert!(!tmp.exists());
    assert_eq!(fs::read(&path).unwrap(), b"before");
    install_bytes(&tmp, &path, b"after", true).unwrap();
    assert!(!tmp.exists());
    assert_eq!(fs::read(&path).unwrap(), b"after");
}
