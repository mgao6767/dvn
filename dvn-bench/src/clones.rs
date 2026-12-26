//! Space used by cloned snapshots, full copies and dvn over several versions of a file.
//!
//! Files that share extents each report their full size, so sharing shows only in the free
//! space of the volume. Other writers disturb that figure. Use a quiet or dedicated volume.
use super::{BLOCK, Config, Result, command, digest, free_bytes, next_word};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    time::Instant,
};

/// Change eight random bytes in every 256 KiB block, within the existing file or by
/// writing the whole file again, as many programs do on save.
fn edit(data: &Path, size: u64, state: &mut u64, whole: bool) -> Result<()> {
    if whole {
        let mut bytes = Vec::new();
        File::open(data)?.read_to_end(&mut bytes)?;
        for block in bytes.chunks_mut(BLOCK) {
            let at = (next_word(state) % block.len() as u64) as usize / 8 * 8;
            let end = block.len().min(at + 8);
            block[at..end].copy_from_slice(&next_word(state).to_le_bytes()[..end - at]);
        }
        let mut file = File::create(data)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        return Ok(());
    }
    let mut file = File::options().write(true).open(data)?;
    for block in 0..size / BLOCK as u64 {
        let at = next_word(state) % (BLOCK as u64 / 8) * 8;
        file.seek(SeekFrom::Start(block * BLOCK as u64 + at))?;
        file.write_all(&next_word(state).to_le_bytes())?;
    }
    file.sync_all()?;
    Ok(())
}
fn series(dir: &Path, bin: &Path, c: &Config, method: &str, whole: bool) -> Result<Value> {
    fs::create_dir(dir)?;
    let data = dir.join("data");
    fs::copy(dir.with_file_name("data"), &data)?;
    File::options().write(true).open(&data)?.sync_all()?;
    if method == "dvn" {
        command(bin, dir, &["init", "--profile", &c.profile])?;
        command(bin, dir, &["add", "--", "data"])?;
    }
    let mut state = c.seed ^ 0xc10e;
    let mut hashes = Vec::new();
    let mut ms = 0.;
    let before = free_bytes(dir)?;
    for n in 0..=c.generations {
        if n > 0 {
            edit(&data, c.size, &mut state, whole)?;
        }
        hashes.push(digest(&data)?);
        let snapshot = dir.join(format!("snapshot-{n}"));
        let clock = Instant::now();
        match method {
            "clone" => super::baseline::clone_file(&data, &snapshot)?,
            "copy" => {
                fs::copy(&data, &snapshot)?;
                File::options().write(true).open(&snapshot)?.sync_all()?;
            }
            _ => drop(command(bin, dir, &["commit", "-a", "-m", "version"])?),
        }
        ms += clock.elapsed().as_secs_f64() * 1000.;
    }
    let used = before as i64 - free_bytes(dir)? as i64;
    for (n, hash) in hashes.iter().enumerate() {
        let snapshot = dir.join(format!("snapshot-{n}"));
        if method == "dvn" {
            let rev = format!("HEAD~{}", hashes.len() - 1 - n);
            let output = format!("snapshot-{n}");
            command(
                bin,
                dir,
                &["checkout", &rev, "--output", &output, "--", "data"],
            )?;
        }
        if &digest(&snapshot)? != hash {
            return Err(format!("{method} snapshot {n} differs").into());
        }
        if method == "dvn" {
            fs::remove_file(snapshot)?;
        }
    }
    Ok(
        json!({"method":method,"edit":if whole {"rewrite"} else {"in-place"},
        "volume_bytes_used":used,"snapshot_ms_total":ms,"correct":true}),
    )
}
pub(super) fn run(root: &Path, bin: &Path, c: &Config) -> Result<()> {
    if !c.size.is_multiple_of(BLOCK as u64) {
        return Err("the clone experiment needs whole 256 KiB blocks".into());
    }
    let probe = root.join("probe");
    let support = super::baseline::clone_file(&root.join("data"), &probe);
    let _ = fs::remove_file(probe);
    for whole in [false, true] {
        for method in ["clone", "copy", "dvn"] {
            let mut row = match &support {
                Err(e) if method == "clone" => {
                    json!({"method":method,"edit":if whole {"rewrite"} else {"in-place"},
                    "supported":false,"error":e.to_string(),"os_error":e.raw_os_error()})
                }
                _ => {
                    let dir = root.join("series");
                    let row = series(&dir, bin, c, method, whole)?;
                    fs::remove_dir_all(dir)?;
                    row
                }
            };
            row["case"] = "clone".into();
            row["schema_version"] = 1.into();
            row["os"] = std::env::consts::OS.into();
            row["size"] = c.size.into();
            row["profile"] = c.profile.clone().into();
            row["versions"] = (c.generations + 1).into();
            println!("{row}");
        }
    }
    Ok(())
}
