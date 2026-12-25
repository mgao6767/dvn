use crate::{Error, Result, bad};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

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
pub fn frame(kind: u8, data: &[u8]) -> Result<Vec<u8>> {
    if data.len() > LIMIT {
        return Err(Error::unsupported(
            "metadata exceeds experimental 64 MiB record limit",
        ));
    }
    let mut out = MAGIC.to_vec();
    out.extend([kind, 0, 0]);
    out.extend((data.len() as u64).to_le_bytes());
    out.extend(data);
    out.extend(id(kind, data));
    Ok(out)
}
pub fn unframe(raw: &[u8], kind: u8, expected: Option<Id>) -> Result<&[u8]> {
    let mut r = Reader(raw);
    if r.take(5)? != MAGIC || r.take(3)? != [kind, 0, 0] {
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
/// Open an ordinary file without following a link in its last component. Checking the
/// open handle costs one lookup and leaves no gap between the check and the read.
pub fn open_record(path: &Path) -> Result<File> {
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
    let ordinary = || {
        bad(format!(
            "expected an ordinary repository record: {}",
            path.display()
        ))
    };
    let file = opts.open(path).map_err(|e| {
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
    Ok(file)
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
    let mut f = open_record(path)?;
    let len = f.metadata()?.len();
    if len > (LIMIT + 48) as u64 {
        return Err(bad("oversize record"));
    }
    // Records are immutable, so the length is final and one read collects them.
    let mut v = vec![0; len as usize];
    f.read_exact(&mut v)?;
    Ok(v)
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
// All callers publish within one filesystem. Windows requests write-through and
// chooses replacement explicitly; Unix syncs affected parent directories.
/// Move a file within its volume. Both paths must be absolute and in verbatim form.
#[cfg(windows)]
fn move_file(from: &Path, to: &Path, replace: bool) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let (a, b) = (wide(from), wide(to));
    // SAFETY: source and destination remain NUL-terminated UTF-16 buffers throughout the call.
    if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), 8 | u32::from(replace)) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
/// Give a finished record its final name and wait until the drive has the rename. Unix
/// needs the directory synced after that. The paths must already be in verbatim form.
fn rename_record(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    return move_file(from, to, true);
    #[cfg(unix)]
    rename_entry(from, to, true)
}
pub fn rename_entry(from: &Path, to: &Path, replace: bool) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let verbatim = |path: &Path| -> std::io::Result<PathBuf> {
            let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
            let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
            Ok(parent.canonicalize()?.join(name))
        };
        move_file(&verbatim(from)?, &verbatim(to)?, replace)
    }
    #[cfg(unix)]
    {
        if !replace {
            match rename_exclusive(from, to) {
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)
                    ) => {}
                other => return other,
            }
            // This filesystem has no exclusive rename. Check first and accept the window.
            match fs::symlink_metadata(to) {
                Ok(_) => return Err(std::io::ErrorKind::AlreadyExists.into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        fs::rename(from, to)
    }
}
#[cfg(unix)]
fn rename_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both paths are NUL-terminated strings that outlive the call.
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    // SAFETY: as above.
    #[cfg(target_os = "macos")]
    let status = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    return Err(std::io::Error::from_raw_os_error(libc::ENOSYS));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if status == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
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
pub fn synced_new(path: &Path, data: &[u8]) -> Result<()> {
    let mut f = File::create_new(path)?;
    f.write_all(data)?;
    f.sync_all()?;
    Ok(())
}
pub fn publish(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap();
    let tmp = parent.join(format!("tmp-{}", unique()));
    let result = (|| {
        synced_new(&tmp, data)?;
        rename_entry(&tmp, path, true)?;
        if path.file_name().is_some_and(|n| n == "HEAD") {
            io_fault("head-sync")?;
        }
        sync_dir(parent)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
pub fn put(dir: &Path, kind: u8, data: &[u8]) -> Result<Id> {
    let key = id(kind, data);
    let p = dir.join(hex(&key));
    if p.try_exists()? {
        unframe(&read_small(&p)?, kind, Some(key))?;
    } else if let Err(e) = publish(&p, &frame(kind, data)?)
        && !present(&p)
    {
        return Err(e);
    }
    Ok(key)
}
/// Whether the record that this path names is there and whole.
///
/// A record is named by the ID of what it holds, so two writers of one name write the same
/// bytes. In a folder that several repositories send to, both may do so at one moment, and
/// the system may then refuse the second one its name: on Windows a file cannot take the
/// name of one that somebody has open. The record is there all the same. The other writer
/// may hold it for a moment longer, so this waits a little before it says no.
pub fn present(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    let Some(key) = name.and_then(|name| parse(name).ok()) else {
        return false;
    };
    for turn in 0..40 {
        if turn != 0 {
            std::thread::sleep(std::time::Duration::from_millis(25))
        }
        match read_small(path) {
            Ok(raw) => {
                return raw
                    .get(5)
                    .is_some_and(|kind| unframe(&raw, *kind, Some(key)).is_ok());
            }
            Err(_) if !path.exists() => return false,
            Err(_) => {}
        }
    }
    false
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
    tmp: PathBuf,
    path: PathBuf,
}
/// Write a record under a temporary name, unless a sound copy of it is already there.
fn create(dir: &Path, record: &Waiting) -> Result<Option<Unsynced>> {
    let path = dir.join(hex(&record.key));
    if path.try_exists()? {
        unframe(&read_small(&path)?, record.kind, Some(record.key))?;
        return Ok(None);
    }
    let tmp = dir.join(format!("tmp-{}", unique()));
    let mut file = File::create_new(&tmp)?;
    if let Err(error) = file.write_all(&record.framed) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(error.into());
    }
    Ok(Some(Unsynced { file, tmp, path }))
}
#[derive(Default)]
struct Queue {
    ids: BTreeSet<Id>,
    waiting: Vec<Waiting>,
}
/// Writes many small records while sharing the cost of device flushes. A record gets
/// its final name only after its own sync, so an existing name always means complete
/// bytes. Call `flush` before publishing anything that refers to the records.
pub struct Records {
    dir: PathBuf,
    queue: RefCell<Queue>,
}
impl Records {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            queue: RefCell::default(),
        }
    }
    pub fn put(&self, kind: u8, data: &[u8]) -> Result<Id> {
        let key = id(kind, data);
        let mut queue = self.queue.borrow_mut();
        if !queue.ids.insert(key) {
            return Ok(key);
        }
        let framed = frame(kind, data)?;
        queue.waiting.push(Waiting { kind, key, framed });
        let full = queue.waiting.len() == BATCH;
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
            let mut result = batch.iter().try_for_each(|record| {
                files.extend(create(&dir, record)?);
                Ok(())
            });
            if result.is_ok() {
                let publish = |item: &Unsynced| -> Result<()> {
                    item.file.sync_all()?;
                    if let Err(e) = rename_record(&item.tmp, &item.path) {
                        // Somebody else may have put the same record there just now.
                        if !present(&item.path) {
                            return Err(e.into());
                        }
                        let _ = fs::remove_file(&item.tmp);
                    }
                    stop("record-renamed");
                    Ok(())
                };
                result = crate::parallel::map(WRITERS, &files, publish)
                    .into_iter()
                    .collect();
            }
            if result.is_err() {
                // The renamed ones no longer have this name and stay as complete records.
                for item in files {
                    drop(item.file);
                    let _ = fs::remove_file(item.tmp);
                }
            }
            result?;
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
    // Only opt-in instrumented test builds interrupt processes.
    if cfg!(feature = "fault-injection") && std::env::var("DVN_TEST_STOP").as_deref() == Ok(point) {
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
