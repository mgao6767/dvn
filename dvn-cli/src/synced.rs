//! Folders that a service copies to other computers on its own.
//!
//! Such a service copies a history file by file and knows nothing of a commit, so another
//! computer can hold a history that is half of one commit and half of the next. `init`
//! warns of that. A folder is known by its name or by what the service keeps in it, and a
//! folder that only looks like one is warned of too, which costs a line of text.
use std::path::Path;

/// The service that copies this folder, going by the folders above it. `has` says whether
/// a file or folder exists.
pub fn service(path: &Path, has: &dyn Fn(&Path) -> bool) -> Option<String> {
    let name = |dir: &Path| {
        let name = dir.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    };
    for dir in path.ancestors() {
        let this = name(dir);
        let above = dir.parent().map(name).unwrap_or_default();
        let known = match &this[..] {
            "Dropbox" => "Dropbox",
            "iCloudDrive" | "iCloud Drive" | "com~apple~CloudDocs" => "iCloud Drive",
            "Mobile Documents" if above == "Library" => "iCloud Drive",
            "Google Drive" | "My Drive" => "Google Drive",
            "Box Sync" => "Box",
            "Nextcloud" => "Nextcloud",
            "ownCloud" => "ownCloud",
            _ if this.starts_with("Dropbox (") => "Dropbox",
            _ if this.starts_with("OneDrive") => "OneDrive",
            _ if this.starts_with("GoogleDrive-") => "Google Drive",
            _ if has(&dir.join(".dropbox")) || has(&dir.join(".dropbox.cache")) => "Dropbox",
            _ if has(&dir.join(".stfolder")) => "Syncthing",
            // Where macOS puts the folders of every such service, as Box-Box.
            _ if above == "CloudStorage" => {
                let service = this.split('-').next().unwrap_or(&this);
                return Some(service.to_string());
            }
            _ => continue,
        };
        return Some(known.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_synced_folder_is_known_by_its_place() {
        let nothing = |_: &Path| false;
        let found = |path: &str| service(Path::new(path), &nothing);
        for (path, wanted) in [
            ("/home/a/Dropbox/paper/data", Some("Dropbox")),
            ("/Users/a/Dropbox (Faculty)/paper", Some("Dropbox")),
            ("/Users/a/OneDrive - A University/paper", Some("OneDrive")),
            (
                "/Users/a/Library/CloudStorage/OneDrive-Personal/p",
                Some("OneDrive"),
            ),
            ("/Users/a/Library/CloudStorage/Box-Box/p", Some("Box")),
            (
                "/Users/a/Library/CloudStorage/GoogleDrive-x/My Drive/p",
                Some("Google Drive"),
            ),
            (
                "/Users/a/Library/Mobile Documents/com~apple~CloudDocs/p",
                Some("iCloud Drive"),
            ),
            ("/Users/a/iCloudDrive/p", Some("iCloud Drive")),
            ("/home/a/Nextcloud/p", Some("Nextcloud")),
            ("/home/a/research/paper", None),
            ("/home/a/Mobile Documents/p", None),
            ("/home/a/dropbox-notes/p", None),
        ] {
            assert_eq!(found(path).as_deref(), wanted, "{path}")
        }
        // A folder of another name is known by what the service keeps at its top.
        let top = PathBuf::from("/data/shared");
        for (mark, wanted) in [(".dropbox.cache", "Dropbox"), (".stfolder", "Syncthing")] {
            let has = |path: &Path| path == top.join(mark);
            let found = service(&top.join("paper/data"), &has);
            assert_eq!(found.as_deref(), Some(wanted))
        }
    }
}
