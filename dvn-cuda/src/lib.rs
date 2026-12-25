//! Experimental batch BLAKE3 on an NVIDIA GPU.
//!
//! Nothing here links against CUDA. [`Hasher::open`] loads the installed driver and fails
//! with a readable message when there is none. A hasher stays on the thread that opened it.
mod driver;

use driver::{DevicePointer, Driver, Handle};
use std::{ffi::c_void, marker::PhantomData, ptr::null_mut, time::Instant};

/// Messages start on this boundary, padded with zeros up to the next one.
pub const ALIGN: usize = 64;
/// Staging bytes that a message of this length occupies. Even an empty one needs a block.
pub fn padded(length: usize) -> usize {
    length.max(1).next_multiple_of(ALIGN)
}
const LEAF: usize = 1024;
const DIGEST: usize = 32;
const THREADS: u32 = 128;
static KERNEL: &str = concat!(include_str!("kernel.ptx"), "\0");

/// A message within a slot's staging buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Span {
    offset: u64,
    length: u32,
    node: u32,
}
struct Slot {
    stream: Handle,
    staging: *mut u8,
    spans: *mut Span,
    digests: *mut u8,
    data: DevicePointer,
    device_spans: DevicePointer,
    nodes: [DevicePointer; 2],
    device_digests: DevicePointer,
    pending: usize,
}
impl Slot {
    fn empty() -> Self {
        Self {
            stream: null_mut(),
            staging: null_mut(),
            spans: null_mut(),
            digests: null_mut(),
            data: 0,
            device_spans: 0,
            nodes: [0; 2],
            device_digests: 0,
            pending: 0,
        }
    }
}
/// Milliseconds spent opening the device.
#[derive(Clone, Copy, Debug, Default)]
pub struct Startup {
    pub context: f64,
    pub module: f64,
    pub memory: f64,
}
pub struct Hasher {
    driver: Driver,
    device: i32,
    module: Handle,
    function: Handle,
    slots: Vec<Slot>,
    capacity: usize,
    messages: usize,
    name: String,
    startup: Startup,
    // Driver calls rely on the context that is current on the opening thread.
    _thread: PhantomData<*mut ()>,
}
impl Hasher {
    /// Prepare `slots` independent buffers of `capacity` bytes for up to `messages` messages.
    pub fn open(slots: usize, capacity: usize, messages: usize) -> Result<Self, String> {
        let limit = u32::MAX as usize / 2;
        if slots == 0 || capacity == 0 || messages == 0 || capacity > limit || messages > limit {
            return Err("invalid CUDA batch size".into());
        }
        let clock = Instant::now();
        let driver = Driver::load()?;
        let (mut count, mut device) = (0, 0);
        let mut context = null_mut();
        // SAFETY: every out pointer refers to a live local of the declared type.
        unsafe {
            driver.check("initialise", (driver.init)(0))?;
            driver.check("count devices", (driver.device_count)(&mut count))?;
            if count == 0 {
                return Err("no CUDA device found".into());
            }
            driver.check("select a device", (driver.device_get)(&mut device, 0))?;
            driver.check(
                "create a context",
                (driver.context_retain)(&mut context, device),
            )?;
        }
        // From here on, dropping the hasher releases whatever has been acquired.
        let mut hasher = Self {
            driver,
            device,
            module: null_mut(),
            function: null_mut(),
            slots: Vec::new(),
            capacity: capacity.next_multiple_of(ALIGN),
            messages,
            name: String::new(),
            startup: Startup::default(),
            _thread: PhantomData,
        };
        let ms = |clock: Instant| clock.elapsed().as_secs_f64() * 1000.;
        let d = &hasher.driver;
        let mut name = [0; 128];
        // SAFETY: the context is retained, the buffers outlive the calls and the PTX image
        // and function name are NUL-terminated.
        unsafe {
            d.check("use the context", (d.context_set)(context))?;
            d.check(
                "name the device",
                (d.device_name)(name.as_mut_ptr(), name.len() as i32, device),
            )?;
            hasher.name = std::ffi::CStr::from_ptr(name.as_ptr())
                .to_string_lossy()
                .into();
            hasher.startup.context = ms(clock);
            let clock = Instant::now();
            d.check(
                "load the kernel",
                (d.module_load)(
                    &mut hasher.module,
                    KERNEL.as_ptr().cast(),
                    0,
                    null_mut(),
                    null_mut(),
                ),
            )?;
            d.check(
                "find the kernel",
                (d.module_function)(&mut hasher.function, hasher.module, c"dvn_blake3".as_ptr()),
            )?;
            hasher.startup.module = ms(clock);
        }
        let clock = Instant::now();
        for _ in 0..slots {
            hasher.slots.push(Slot::empty());
            hasher.fill_slot()?;
        }
        hasher.startup.memory = ms(clock);
        Ok(hasher)
    }
    fn fill_slot(&mut self) -> Result<(), String> {
        let d = &self.driver;
        let slot = self.slots.last_mut().unwrap();
        // Every message may add one partly filled leaf.
        let nodes = (self.capacity / LEAF + self.messages) * DIGEST;
        let spans = self.messages * size_of::<Span>();
        let digests = self.messages * DIGEST;
        // SAFETY: each out pointer is a field of the slot. Null or zero fields stay unused
        // until their allocation succeeds.
        unsafe {
            d.check("create a stream", (d.stream_create)(&mut slot.stream, 0))?;
            for (to, bytes) in [
                (&raw mut slot.staging, self.capacity),
                ((&raw mut slot.spans).cast(), spans),
                (&raw mut slot.digests, digests),
            ] {
                // Plain pinned memory. Workers also read it, so it must not be write-combined.
                d.check(
                    "pin host memory",
                    (d.host_alloc)(to.cast::<*mut c_void>(), bytes, 0),
                )?;
                (*to).write_bytes(0, bytes);
            }
            let [a, b] = &mut slot.nodes;
            for (to, bytes) in [
                (&mut slot.data, self.capacity),
                (&mut slot.device_spans, spans),
                (a, nodes),
                (b, nodes),
                (&mut slot.device_digests, digests),
            ] {
                d.check("allocate device memory", (d.alloc)(to, bytes))?;
            }
        }
        Ok(())
    }
    pub fn device_name(&self) -> &str {
        &self.name
    }
    pub fn driver_version(&self) -> i32 {
        let mut version = 0;
        // SAFETY: the out pointer is a live local.
        unsafe { (self.driver.version)(&mut version) };
        version
    }
    pub fn startup(&self) -> Startup {
        self.startup
    }
    /// The pinned buffer in which the caller assembles a slot's messages.
    pub fn staging(&mut self, slot: usize) -> &mut [u8] {
        let slot = &self.slots[slot];
        assert_eq!(slot.pending, 0, "slot is in use by the device");
        // SAFETY: the allocation holds `capacity` initialized bytes, the exclusive borrow
        // prevents aliases and no transfer is pending.
        unsafe { std::slice::from_raw_parts_mut(slot.staging, self.capacity) }
    }
    /// What a slot's staging buffer holds. The device only reads it, so this is safe to use
    /// while a batch is in flight and after a failure.
    pub fn messages(&self, slot: usize) -> &[u8] {
        // SAFETY: the allocation holds `capacity` initialized bytes and writing them needs
        // an exclusive borrow.
        unsafe { std::slice::from_raw_parts(self.slots[slot].staging, self.capacity) }
    }
    /// Give up on whatever a slot is doing and make its buffer writable again.
    pub fn abandon(&mut self, slot: usize) {
        let slot = &mut self.slots[slot];
        slot.pending = 0;
        // SAFETY: the stream is live. Its result no longer matters.
        unsafe { (self.driver.stream_wait)(slot.stream) };
    }
    /// Start hashing messages given as (offset, length). Offsets are multiples of [`ALIGN`],
    /// and each message occupies [`padded`] bytes, zero beyond its length.
    pub fn submit(&mut self, slot: usize, messages: &[(usize, usize)]) -> Result<(), String> {
        let used = self.lay_out(slot, messages);
        if used == 0 {
            return Ok(());
        }
        self.slots[slot].pending = messages.len();
        let slot = &self.slots[slot];
        self.upload(slot, used, messages.len())?;
        self.launch(slot, messages.len())?;
        self.download(slot, messages.len())
    }
    /// Hash one batch with a wait after each stage. Returns the milliseconds spent on
    /// upload, kernel and return, and the digests. For measurement only.
    pub fn profile(
        &mut self,
        slot: usize,
        messages: &[(usize, usize)],
    ) -> Result<([f64; 3], Vec<[u8; DIGEST]>), String> {
        let used = self.lay_out(slot, messages);
        let mut stages = [0.; 3];
        for (n, ms) in stages.iter_mut().enumerate() {
            let clock = Instant::now();
            let buffers = &self.slots[slot];
            match n {
                0 => self.upload(buffers, used, messages.len()),
                1 => self.launch(buffers, messages.len()),
                _ => self.download(buffers, messages.len()),
            }?;
            // SAFETY: the stream is live.
            let status = unsafe { (self.driver.stream_wait)(buffers.stream) };
            self.driver.check("finish a stage", status)?;
            *ms = clock.elapsed().as_secs_f64() * 1000.;
        }
        self.slots[slot].pending = messages.len();
        Ok((stages, self.wait(slot)?))
    }
    /// Describe a batch to the device. Returns the staging bytes in use.
    fn lay_out(&mut self, slot: usize, messages: &[(usize, usize)]) -> usize {
        let slot = &mut self.slots[slot];
        assert_eq!(slot.pending, 0, "slot is in use by the device");
        assert!(messages.len() <= self.messages, "too many messages");
        let (mut node, mut used) = (0, 0);
        for (n, &(offset, length)) in messages.iter().enumerate() {
            assert!(offset >= used && offset.is_multiple_of(ALIGN));
            used = offset + padded(length);
            assert!(used <= self.capacity, "message outside the staging buffer");
            let span = Span {
                offset: offset as u64,
                length: length as u32,
                node: node as u32,
            };
            // SAFETY: n is below the allocated number of spans.
            unsafe { slot.spans.add(n).write(span) };
            node += length.div_ceil(LEAF).max(1);
        }
        used
    }
    // Commands in one stream run in order. `lay_out` checked that `used` and `count` lie
    // within the allocations, and node ranges sum to at most capacity / LEAF + messages.
    fn upload(&self, slot: &Slot, used: usize, count: usize) -> Result<(), String> {
        let d = &self.driver;
        // SAFETY: both ranges are allocated on each side and stay so until the stream is idle.
        unsafe {
            d.check(
                "upload data",
                (d.upload)(slot.data, slot.staging.cast(), used, slot.stream),
            )?;
            d.check(
                "upload the batch layout",
                (d.upload)(
                    slot.device_spans,
                    slot.spans.cast(),
                    count * size_of::<Span>(),
                    slot.stream,
                ),
            )
        }
    }
    fn launch(&self, slot: &Slot, count: usize) -> Result<(), String> {
        let mut args = [
            slot.data,
            slot.device_spans,
            slot.nodes[0],
            slot.nodes[1],
            slot.device_digests,
        ];
        let mut pointers = args.each_mut().map(|a| (a as *mut u64).cast::<c_void>());
        // SAFETY: the five arguments match the kernel's five pointers, and the launch call
        // copies them before it returns.
        let status = unsafe {
            (self.driver.launch)(
                self.function,
                count as u32,
                1,
                1,
                THREADS,
                1,
                1,
                0,
                slot.stream,
                pointers.as_mut_ptr(),
                null_mut(),
            )
        };
        self.driver.check("start the kernel", status)
    }
    fn download(&self, slot: &Slot, count: usize) -> Result<(), String> {
        // SAFETY: both digest buffers hold at least `count` digests.
        let status = unsafe {
            (self.driver.download)(
                slot.digests.cast(),
                slot.device_digests,
                count * DIGEST,
                slot.stream,
            )
        };
        self.driver.check("return digests", status)
    }
    /// Wait for a slot and take its digests in message order. The slot is free afterwards.
    pub fn wait(&mut self, slot: usize) -> Result<Vec<[u8; DIGEST]>, String> {
        let d = &self.driver;
        let slot = &mut self.slots[slot];
        let count = std::mem::take(&mut slot.pending);
        // SAFETY: the stream is live. Once it is idle the device no longer writes the digests.
        unsafe {
            d.check("finish a batch", (d.stream_wait)(slot.stream))?;
            Ok(std::slice::from_raw_parts(slot.digests, count * DIGEST)
                .as_chunks()
                .0
                .to_vec())
        }
    }
}
impl Drop for Hasher {
    fn drop(&mut self) {
        let d = &self.driver;
        // SAFETY: each resource is released once, after its stream is idle, and only if it
        // was acquired. Failures during teardown leave nothing further to do.
        unsafe {
            for slot in &self.slots {
                if !slot.stream.is_null() {
                    (d.stream_wait)(slot.stream);
                    (d.stream_destroy)(slot.stream);
                }
                for memory in [
                    slot.data,
                    slot.device_spans,
                    slot.nodes[0],
                    slot.nodes[1],
                    slot.device_digests,
                ] {
                    if memory != 0 {
                        (d.free)(memory);
                    }
                }
                for memory in [
                    slot.staging.cast(),
                    slot.spans.cast(),
                    slot.digests.cast::<c_void>(),
                ] {
                    if !memory.is_null() {
                        (d.host_free)(memory);
                    }
                }
            }
            if !self.module.is_null() {
                (d.module_unload)(self.module);
            }
            (d.context_set)(null_mut());
            (d.context_release)(self.device);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digests_match_the_cpu() {
        let mut hasher = match Hasher::open(2, 24 << 20, 512) {
            Ok(hasher) => hasher,
            Err(e) => return eprintln!("skipped without a usable device: {e}"),
        };
        let mut lengths = vec![0, 1, 14, 15, 63, 64, 65, 127, 128, 129];
        for leaves in [
            1, 2, 3, 4, 5, 6, 7, 8, 9, 31, 32, 33, 127, 128, 129, 255, 256, 257,
        ] {
            lengths.extend([leaves * LEAF - 1, leaves * LEAF, leaves * LEAF + 1]);
        }
        // Chunk sizes carry a 14-byte prefix in repositories.
        for chunk in [65536, 262144, 262143, 1 << 20, (1 << 20) - 1] {
            lengths.extend([chunk, chunk + 14]);
        }
        for slot in [0, 1, 0] {
            let mut messages = Vec::new();
            let mut at = 0;
            let staging = hasher.staging(slot);
            let mut state = 7u32 + slot as u32;
            for &length in &lengths {
                for byte in &mut staging[at..at + length] {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    *byte = (state >> 24) as u8;
                }
                let end = at + padded(length);
                staging[at + length..end].fill(0);
                messages.push((at, length));
                at = end;
            }
            let expected: Vec<[u8; 32]> = messages
                .iter()
                .map(|&(at, length)| *blake3::hash(&staging[at..at + length]).as_bytes())
                .collect();
            hasher.submit(slot, &messages).unwrap();
            let actual = hasher.wait(slot).unwrap();
            assert_eq!(actual.len(), expected.len());
            for ((a, b), length) in actual.iter().zip(&expected).zip(&lengths) {
                assert_eq!(a, b, "{length} bytes on {}", hasher.device_name());
            }
        }
        hasher.submit(0, &[]).unwrap();
        assert!(hasher.wait(0).unwrap().is_empty());
        println!("{} {:?}", hasher.device_name(), hasher.startup());
    }
}
