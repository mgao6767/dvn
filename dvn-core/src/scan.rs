use crate::{
    Error, Profile, Result, buffer::Buffer, device::Gpu, format::*, gear::TABLE, paths, reuse::Cuts,
};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
#[derive(Debug, PartialEq)]
pub struct Stamp {
    pub(crate) len: u64,
    modified: SystemTime,
    born: Option<SystemTime>,
    identity: (u64, u64),
    #[cfg(unix)]
    change_time: (i64, i64),
}
impl Stamp {
    pub fn from_file(f: &File) -> Result<Self> {
        let m = f.metadata()?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            len: m.len(),
            modified: m.modified()?,
            born: m.created().ok(),
            #[cfg(windows)]
            identity: windows_identity(f)?,
            #[cfg(unix)]
            identity: (m.dev(), m.ino()),
            #[cfg(unix)]
            change_time: (m.ctime(), m.ctime_nsec()),
        })
    }
    pub fn hint(&self) -> Option<crate::model::Hint> {
        Some((
            self.len,
            self.modified
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_nanos()
                .try_into()
                .ok()?,
            self.identity.0,
            self.identity.1,
        ))
    }
}
/// Directory contents can change while the handle stays open. Compare
/// only the device and file ID, never size or timestamps.
pub(crate) fn same_file(a: &File, b: &File) -> Result<bool> {
    let id = Stamp::from_file(a)?.identity;
    Ok(id.1 != 0 && id == Stamp::from_file(b)?.identity)
}

#[cfg(windows)]
fn windows_identity(file: &File) -> Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    // BY_HANDLE_FILE_INFORMATION consists of thirteen DWORDs, including three FILETIMEs.
    #[repr(C)]
    struct Info {
        attributes: u32,
        times: [u32; 6],
        volume: u32,
        size: [u32; 2],
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(handle: *mut std::ffi::c_void, info: *mut Info) -> i32;
    }
    let mut info = std::mem::MaybeUninit::<Info>::uninit();
    // SAFETY: the file owns a live handle and info has the Windows API's required size and alignment.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: a successful call initialized the complete output record.
    let info = unsafe { info.assume_init() };
    Ok((
        u64::from(info.volume),
        u64::from(info.index_high) << 32 | u64::from(info.index_low),
    ))
}
#[cfg(test)]
pub fn chunk_stream(
    input: impl Read,
    mut chunk: impl FnMut(Id, &[u8]) -> Result<()>,
) -> Result<crate::model::Manifest> {
    let mut m = crate::model::Manifest::default();
    m.size = stream(input, Profile::Fixed, |i, bytes| {
        chunk(i, bytes)?;
        m.chunks.push((i, bytes.len() as u32));
        Ok(())
    })?;
    Ok(m)
}
pub fn stream(
    input: impl Read,
    profile: Profile,
    mut chunk: impl FnMut(Id, &[u8]) -> Result<()>,
) -> Result<u64> {
    boundaries(input, profile, |bytes| chunk(id(b'B', bytes), bytes))
}
/// Read until the buffer is full or the input ends.
fn read_full(input: &mut impl Read, buf: &mut [u8]) -> Result<usize> {
    let mut used = 0;
    while used < buf.len() {
        match input.read(&mut buf[used..]) {
            Ok(0) => break,
            Ok(n) => used += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(used)
}
pub fn boundaries(
    mut input: impl Read,
    profile: Profile,
    mut chunk: impl FnMut(&[u8]) -> Result<()>,
) -> Result<u64> {
    if profile == Profile::Gear {
        return gear_boundaries(input, BLOCK, chunk);
    }
    let mut size = 0u64;
    let mut buf = vec![0; BLOCK];
    loop {
        let used = read_full(&mut input, &mut buf)?;
        if used == 0 {
            break;
        }
        let bytes = &buf[..used];
        chunk(bytes)?;
        size = size
            .checked_add(used as u64)
            .ok_or_else(|| Error::unsupported("file too large"))?;
        if used < BLOCK {
            break;
        }
    }
    Ok(size)
}
/// Gear scan around a power-of-two target, with minimum target/4 and maximum target*4.
/// Repositories always use 256 KiB. Other targets exist for chunk-size experiments.
#[doc(hidden)]
pub fn gear_boundaries(
    mut input: impl Read,
    target: usize,
    mut emit: impl FnMut(&[u8]) -> Result<()>,
) -> Result<u64> {
    assert!(target.is_power_of_two() && target >= 1024);
    let (min, max) = (target / 4, target * 4);
    let (early, late) = (target as u64 * 2 - 1, target as u64 / 2 - 1);
    let table = &*TABLE;
    let mut slab = vec![0; 64 * 1024];
    let mut bytes = Vec::with_capacity(max);
    let mut h = 0u64;
    let mut total = 0u64;
    loop {
        let n = match input.read(&mut slab) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        total = total
            .checked_add(n as u64)
            .ok_or_else(|| Error::unsupported("file too large"))?;
        let mut pos = 0;
        while pos < n {
            if bytes.len() < min {
                let skip = (min - bytes.len()).min(n - pos);
                bytes.extend_from_slice(&slab[pos..pos + skip]);
                pos += skip;
                continue;
            }
            // The mask is constant up to the next threshold, so test it in a tight loop.
            let length = bytes.len();
            let (limit, mask) = if length + 1 < target {
                (target - 1, early)
            } else {
                (max, late)
            };
            let start = pos;
            let window = &slab[pos..n.min(pos + limit - length)];
            let mut hash = h;
            let hit = window.iter().position(|&b| {
                hash = hash.wrapping_shl(1).wrapping_add(table[b as usize]);
                hash & mask == 0
            });
            h = hash;
            pos += hit.map_or(window.len(), |k| k + 1);
            let cut = hit.is_some() || length + pos - start == max;
            bytes.extend_from_slice(&slab[start..pos]);
            if cut {
                emit(&bytes)?;
                bytes.clear();
                h = 0
            }
        }
    }
    if !bytes.is_empty() {
        emit(&bytes)?
    }
    Ok(total)
}
pub fn stamp(root: &Path, p: &str) -> Result<Option<Stamp>> {
    if paths::inspect(root, p)?.is_none() {
        return Ok(None);
    }
    Ok(Some(Stamp::from_file(&File::open(root.join(p))?)?))
}
/// The chunks of a file's last committed version, used to speed up a new scan.
#[derive(Clone, Copy)]
pub struct Earlier<'a> {
    pub manifests: &'a Path,
    pub file: Id,
    /// Tells where an offset of the new version was in it, if that is known already.
    pub place: Option<&'a dyn Fn(u64) -> Option<u64>>,
}
/// Read a stable file as canonical chunks without storing them.
pub fn scan(
    root: &Path,
    p: &str,
    profile: Profile,
    threads: (usize, usize),
    earlier: Option<Earlier<'_>>,
    mut chunk: impl FnMut(Id, &[u8]) -> Result<()>,
) -> Result<(u64, Stamp)> {
    let (size, before) = scan_with(
        root,
        p,
        profile,
        threads,
        None,
        earlier,
        |_| Ok(None),
        |_, _, _, _| Ok(()),
        |key, (), bytes| chunk(key, &bytes),
    )?;
    if stamp(root, p)?.as_ref() != Some(&before) {
        return Err(changed(p));
    }
    Ok((size, before))
}
/// The ID of a file, and what it was like while it was read. None if there is no such file.
pub(crate) fn file_id(
    root: &Path,
    p: &str,
    profile: Profile,
    threads: (usize, usize),
    earlier: Option<Earlier<'_>>,
) -> Result<Option<(Id, Stamp)>> {
    if paths::inspect(root, p)?.is_none() {
        return Ok(None);
    }
    let mut builder = crate::pages::Builder::new(profile, None);
    let (_, stamp) = scan(root, p, profile, threads, earlier, |i, b| {
        builder.push(i, b.len() as u32)
    })?;
    Ok(Some((builder.finish()?, stamp)))
}
/// The error for a file that another program writes to.
pub(crate) fn changed(p: &str) -> Error {
    Error::conflict(format!(
        "{p} changed while it was read. Close what writes to it"
    ))
    .named("file-changed-during-read")
    .about(p)
}
/// The error for a tracked file that is not there.
pub(crate) fn missing(p: &str) -> Error {
    Error::conflict(format!("{p} is missing"))
        .named("file-not-found")
        .about(p)
}
/// Read a file as canonical chunks. The open file must stay the same, and the caller still
/// has to compare [`stamp`] with the result, in case the path now leads elsewhere.
/// `advance` sees each chunk's length in file order and may name a base. `emit` also runs in
/// file order, and both on the calling thread. `work` gets the offset of its chunk and may
/// run on several workers at once.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scan_with<R: Send>(
    root: &Path,
    p: &str,
    profile: Profile,
    (threads, room): (usize, usize),
    gpu: Option<&Gpu>,
    earlier: Option<Earlier<'_>>,
    mut advance: impl FnMut(usize) -> Result<Option<Id>>,
    work: impl Fn(Id, Option<Id>, u64, &[u8]) -> Result<R> + Sync,
    mut emit: impl FnMut(Id, R, Buffer) -> Result<()>,
) -> Result<(u64, Stamp)> {
    let mut emit = |key, result, bytes: Buffer| {
        crate::watch::read(bytes.len())?;
        emit(key, result, bytes)
    };
    let unstable = || changed(p);
    if paths::inspect(root, p)?.is_none() {
        return Err(missing(p));
    }
    let open = || -> Result<File> {
        let mut opts = File::options();
        opts.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(1);
        }
        Ok(opts.open(root.join(p))?)
    };
    let f = open()?;
    let before = Stamp::from_file(&f)?;
    let open = || {
        let another = open()?;
        if Stamp::from_file(&another)? != before {
            return Err(unstable());
        }
        Ok(another)
    };
    let size = if before.len < SMALL {
        let mut offset = 0;
        boundaries(&f, profile, |bytes| {
            let key = id(b'B', bytes);
            let result = work(key, advance(bytes.len())?, offset, bytes)?;
            offset += bytes.len() as u64;
            emit(key, result, Buffer::copy(bytes))
        })?
    } else {
        // Windows serialises requests on one handle, so workers get their own.
        let extra = (threads.min(HANDLES))
            .min((before.len / HANDLE_SPAN) as usize)
            .max(1)
            - 1;
        let handles = std::iter::repeat_with(open)
            .take(extra)
            .collect::<Result<Vec<_>>>()?;
        let read = |worker: usize, buf: &mut [u8], offset: u64| {
            let n = worker % (handles.len() + 1);
            let handle = n.checked_sub(1).map_or(&f, |n| &handles[n]);
            read_some_at(handle, buf, offset)
        };
        // The old manifest is only a hint, so an unreadable one just ends the reuse. For a
        // small file, opening it costs more than looking for the chunks again.
        let place = earlier.as_ref().and_then(|e| e.place);
        let mut old = earlier
            .filter(|_| profile == Profile::Gear && before.len >= SMALL)
            .and_then(|e| crate::pages::Cursor::open(e.manifests, profile, e.file).ok());
        let cuts = if profile == Profile::Gear {
            Cuts::Gear(BLOCK)
        } else {
            Cuts::Fixed(BLOCK)
        };
        let old = || Ok(old.as_mut().and_then(|c| c.next(|_| {}).ok()?));
        let size = before.len;
        match gpu {
            #[cfg(not(feature = "cuda"))]
            Some(gpu) => match *gpu {},
            #[cfg(feature = "cuda")]
            Some(gpu) => {
                crate::device::scan(gpu, read, size, cuts, threads, old, advance, work, emit)?
            }
            None => crate::reuse::scan(
                read,
                size,
                cuts,
                (threads, room),
                old,
                |at| place.and_then(|place| place(at)),
                advance,
                work,
                emit,
            )?,
        }
    };
    if size != before.len || Stamp::from_file(&f)? != before {
        return Err(unstable());
    }
    Ok((size, before))
}

/// Files below this size gain nothing from splitting their chunks across workers.
pub const SMALL: u64 = 2 * BLOCK as u64;
/// Handles to one input at once. Some systems allow a process only 256 open files.
const HANDLES: usize = 32;
/// Bytes of input that justify opening one more handle.
const HANDLE_SPAN: u64 = 8 << 20;
