//! Local, byte-oriented version control.
mod buffer;
mod checkout;
mod codec;
mod compare;
#[cfg_attr(not(feature = "cuda"), path = "no_device.rs")]
mod device;
mod diff;
mod format;
mod gear;
mod guide;
mod limits;
mod maintenance;
mod model;
mod pack;
mod pages;
mod parallel;
mod paths;
mod repo;
mod reuse;
mod rows;
mod scan;
mod sink;
mod space;
mod table;
#[cfg(test)]
mod tests;
mod tree;

pub use diff::{DiffOptions, diff_files};
pub use limits::{Drive, Limits};
pub use pages::Profile;
pub use repo::{CommitProgress, Device, Repo, default_workers};
pub use scan::{boundaries, gear_boundaries};
pub use space::available as available_bytes;

#[derive(Debug)]
pub struct Error {
    pub code: i32,
    pub message: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Invocation,
    Conflict,
    Integrity,
    Io,
}
impl Error {
    pub fn kind(&self) -> ErrorKind {
        match self.code {
            2 => ErrorKind::Invocation,
            3 => ErrorKind::Conflict,
            4 => ErrorKind::Integrity,
            _ => ErrorKind::Io,
        }
    }
    pub fn invalid(s: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: s.into(),
        }
    }
    pub(crate) fn conflict(s: impl Into<String>) -> Self {
        Self {
            code: 3,
            message: s.into(),
        }
    }
    pub(crate) fn unsupported(s: impl Into<String>) -> Self {
        Self {
            code: 5,
            message: s.into(),
        }
    }
}
pub(crate) fn bad(s: impl Into<String>) -> Error {
    Error {
        code: 4,
        message: s.into(),
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::unsupported(e.to_string())
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message.fmt(f)
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;
