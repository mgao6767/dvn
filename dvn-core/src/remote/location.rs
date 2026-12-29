use crate::{Error, Result, names};
use std::path::{Path, PathBuf};

pub(super) fn elsewhere(address: &str) -> Error {
    Error::unsupported(format!(
        "{address} is no address that dvn reaches. A repository is in a folder, given by its path or by file:// and the path, on another machine, given as ssh://HOST/PATH or HOST:PATH, or at a web server, given as https://HOST/PATH"
    ))
}

/// `%20` and the like in an address.
pub(crate) fn unescaped(text: &str) -> Result<String> {
    let wrong = || {
        Error::invalid(format!(
            "{text} is no address: it has a % without two digits"
        ))
    };
    let (bytes, mut out, mut at) = (text.as_bytes(), Vec::new(), 0);
    while at < bytes.len() {
        if bytes[at] != b'%' {
            out.push(bytes[at]);
            at += 1;
            continue;
        }
        let digits = text.get(at + 1..at + 3).ok_or_else(wrong)?;
        out.push(u8::from_str_radix(digits, 16).map_err(|_| wrong())?);
        at += 3
    }
    String::from_utf8(out).map_err(|_| wrong())
}

/// A repository on another machine: who and where for `ssh`, and the path there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ssh {
    /// `HOST` or `USER@HOST`.
    pub host: String,
    pub port: Option<u16>,
    /// From the root, from `~/`, or from where `ssh` arrives, which is the home.
    pub path: String,
}

/// Where an address leads.
pub(crate) enum Where {
    Folder(PathBuf),
    Ssh(Ssh),
    /// A web server gives its files out, to read: `https://HOST/PATH`.
    Web(String),
}

/// The machine of an address, which `ssh` gets as one argument: never an option.
pub(super) fn machine(name: &str, address: &str) -> Result<String> {
    let fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@');
    if name.is_empty() || name.starts_with('-') || !name.chars().all(fine) {
        return Err(Error::invalid(format!(
            "{address} does not name a machine: HOST or USER@HOST, of letters, digits and . - _"
        )));
    }
    Ok(name.to_string())
}

/// What an address names: a folder, by a path or `file://` and a path, a repository on
/// another machine, as `ssh://[USER@]HOST[:PORT]/PATH` or `[USER@]HOST:PATH`, or one
/// that a web server gives out, as `https://HOST/PATH`.
pub(crate) fn place(address: &str) -> Result<Where> {
    if address.starts_with("https://") || address.starts_with("http://") {
        crate::web::address(address)?;
        return Ok(Where::Web(address.to_string()));
    }
    if let Some(rest) = address.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        if !rest.starts_with('/') {
            return Err(elsewhere(address));
        }
        let rest = unescaped(rest)?;
        // On Windows the drive follows the slash: file:///C:/data.
        let drive = rest.as_bytes().get(1).is_some_and(u8::is_ascii_alphabetic)
            && rest.as_bytes().get(2) == Some(&b':');
        return Ok(Where::Folder(PathBuf::from(match cfg!(windows) && drive {
            true => &rest[1..],
            false => &rest[..],
        })));
    }
    let no_path = || Error::invalid(format!("{address} names no path on the other machine"));
    if let Some(rest) = address.strip_prefix("ssh://") {
        let (at, path) = rest.split_once('/').ok_or_else(no_path)?;
        let (name, port) = match at.rsplit_once(':') {
            Some((name, port)) => {
                let port = port.parse::<u16>().map_err(|_| {
                    Error::invalid(format!("{address} has a port that is no number"))
                })?;
                (name, Some(port))
            }
            None => (at, None),
        };
        let path = unescaped(path)?;
        if path.is_empty() {
            return Err(no_path());
        }
        // ssh://HOST/~/data is below the home, and everything else starts at the root.
        let path = match path.starts_with('~') {
            true => path,
            false => format!("/{path}"),
        };
        return Ok(Where::Ssh(Ssh {
            host: machine(name, address)?,
            port,
            path,
        }));
    }
    if address.contains("://") {
        return Err(elsewhere(address));
    }
    // `HOST:PATH` and `USER@HOST:PATH`, and not `C:\PATH`.
    if let Some((before, path)) = address.split_once(':')
        && before.len() > 1
        && !before.contains(['/', '\\'])
    {
        if path.is_empty() {
            return Err(no_path());
        }
        return Ok(Where::Ssh(Ssh {
            host: machine(before, address)?,
            port: None,
            path: path.to_string(),
        }));
    }
    Ok(Where::Folder(PathBuf::from(address)))
}

/// A path without `.` and `..`, by its text alone: no link is followed.
pub(super) fn tidy(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            // Above the root there is nothing.
            Component::ParentDir if out.has_root() => {}
            part => out.push(part),
        }
    }
    out
}

/// An address as it is kept: a path in full, so that it means the same in every folder.
pub(super) fn kept(address: &str, cwd: &Path) -> Result<String> {
    names::address(address)?;
    let path = match place(address)? {
        Where::Folder(path) if !address.starts_with("file://") => path,
        _ => return Ok(address.to_string()),
    };
    let full = tidy(&std::path::absolute(cwd.join(path))?);
    let text = full.to_str().map(String::from);
    text.ok_or_else(|| Error::invalid("the path of a remote has to be Unicode"))
}

/// The working folder and the folder of the repository at a path, and whether the
/// repository is a folder by itself.
pub(crate) fn locate(path: &str) -> Result<(PathBuf, PathBuf, bool)> {
    let folder = PathBuf::from(path);
    let inner = folder.join(".dvn");
    if inner.is_dir() {
        return Ok((folder, inner, false));
    }
    if folder.join("FORMAT").is_file() {
        return Ok(match (folder.file_name(), folder.parent()) {
            (Some(name), Some(parent)) if name == ".dvn" => (parent.to_path_buf(), folder, false),
            _ => (folder.clone(), folder, true),
        });
    }
    Err(Error::invalid(format!("{path} holds no repository of dvn"))
        .named("not-a-repository")
        .about(path))
}
