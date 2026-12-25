//! The few CUDA driver entry points that batch hashing needs, resolved at run time.
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

pub(crate) type Handle = *mut c_void;
pub(crate) type DevicePointer = u64;
type Status = c_int;

macro_rules! driver {
    ($($field:ident = $symbol:literal: fn($($arg:ty),*);)*) => {
        pub(crate) struct Driver {
            $(pub $field: unsafe extern "system" fn($($arg),*) -> Status,)*
        }
        impl Driver {
            pub(crate) fn load() -> Result<Self, String> {
                let library = open()?;
                Ok(Self {
                    $($field: {
                        let address = symbol(library, $symbol);
                        if address.is_null() {
                            return Err(format!(
                                "the CUDA driver lacks {}",
                                $symbol.to_string_lossy()
                            ));
                        }
                        // SAFETY: the driver exports this name with the signature declared
                        // below. The library stays loaded for the life of the process.
                        unsafe {
                            std::mem::transmute::<
                                *mut c_void,
                                unsafe extern "system" fn($($arg),*) -> Status,
                            >(address)
                        }
                    },)*
                })
            }
        }
    };
}
// Names with _v2 are the current 64-bit variants. The bare names are obsolete ABIs.
driver! {
    init = c"cuInit": fn(c_uint);
    device_count = c"cuDeviceGetCount": fn(*mut c_int);
    device_get = c"cuDeviceGet": fn(*mut c_int, c_int);
    device_name = c"cuDeviceGetName": fn(*mut c_char, c_int, c_int);
    version = c"cuDriverGetVersion": fn(*mut c_int);
    context_retain = c"cuDevicePrimaryCtxRetain": fn(*mut Handle, c_int);
    context_release = c"cuDevicePrimaryCtxRelease_v2": fn(c_int);
    context_set = c"cuCtxSetCurrent": fn(Handle);
    module_load = c"cuModuleLoadDataEx": fn(*mut Handle, *const c_void, c_uint, *mut c_int, *mut *mut c_void);
    module_function = c"cuModuleGetFunction": fn(*mut Handle, Handle, *const c_char);
    module_unload = c"cuModuleUnload": fn(Handle);
    alloc = c"cuMemAlloc_v2": fn(*mut DevicePointer, usize);
    free = c"cuMemFree_v2": fn(DevicePointer);
    host_alloc = c"cuMemHostAlloc": fn(*mut *mut c_void, usize, c_uint);
    host_free = c"cuMemFreeHost": fn(*mut c_void);
    upload = c"cuMemcpyHtoDAsync_v2": fn(DevicePointer, *const c_void, usize, Handle);
    download = c"cuMemcpyDtoHAsync_v2": fn(*mut c_void, DevicePointer, usize, Handle);
    stream_create = c"cuStreamCreate": fn(*mut Handle, c_uint);
    stream_wait = c"cuStreamSynchronize": fn(Handle);
    stream_destroy = c"cuStreamDestroy_v2": fn(Handle);
    launch = c"cuLaunchKernel": fn(Handle, c_uint, c_uint, c_uint, c_uint, c_uint, c_uint, c_uint, Handle, *mut *mut c_void, *mut *mut c_void);
    error_name = c"cuGetErrorName": fn(c_int, *mut *const c_char);
}
impl Driver {
    pub(crate) fn check(&self, action: &str, status: Status) -> Result<(), String> {
        if status == 0 {
            return Ok(());
        }
        let mut name = std::ptr::null();
        // SAFETY: the out pointer is valid. On success it names a static string.
        let known = unsafe { (self.error_name)(status, &mut name) } == 0 && !name.is_null();
        let name = if known {
            // SAFETY: the driver returned a NUL-terminated static string.
            unsafe { CStr::from_ptr(name) }.to_string_lossy().into()
        } else {
            format!("status {status}")
        };
        Err(format!("CUDA could not {action}: {name}"))
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(library: *mut c_void, name: *const c_char) -> *mut c_void;
}
#[cfg(windows)]
fn open() -> Result<*mut c_void, String> {
    // Search the system directory only, so no DLL beside the data can take this name.
    const SEARCH_SYSTEM32: u32 = 0x800;
    let name: Vec<u16> = "nvcuda.dll\0".encode_utf16().collect();
    // SAFETY: the name is NUL-terminated and the reserved argument is null.
    let library = unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), SEARCH_SYSTEM32) };
    if library.is_null() {
        return Err("no CUDA driver found (nvcuda.dll)".into());
    }
    Ok(library)
}
#[cfg(windows)]
fn symbol(library: *mut c_void, name: &CStr) -> *mut c_void {
    // SAFETY: the library handle is live and the name is NUL-terminated.
    unsafe { GetProcAddress(library, name.as_ptr()) }
}
#[cfg(unix)]
fn open() -> Result<*mut c_void, String> {
    // SAFETY: the name is NUL-terminated.
    let library = unsafe { libc::dlopen(c"libcuda.so.1".as_ptr(), libc::RTLD_NOW) };
    if library.is_null() {
        return Err("no CUDA driver found (libcuda.so.1)".into());
    }
    Ok(library)
}
#[cfg(unix)]
fn symbol(library: *mut c_void, name: &CStr) -> *mut c_void {
    // SAFETY: the library handle is live and the name is NUL-terminated.
    unsafe { libc::dlsym(library, name.as_ptr()) }
}
