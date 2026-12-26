//! Cases with several files, built in memory so every restored byte has an independent copy.
use super::{Config, Result, command, digest, next_word, peak_memory, storage};
use serde_json::{Value, json};
use std::{collections::BTreeMap, env, fs, path::Path};

type Files = BTreeMap<String, Vec<u8>>;
pub(super) const CASES: [&str; 4] = ["move", "many-files", "return", "sort-rows"];

fn random(state: &mut u64, len: usize) -> Vec<u8> {
    let mut out = vec![0; len];
    for word in out.chunks_mut(8) {
        word.copy_from_slice(&next_word(state).to_le_bytes()[..word.len()])
    }
    out
}
/// The revisions to commit, in order.
fn versions(c: &Config) -> Vec<Files> {
    let mut state = c.seed;
    let size = c.size as usize;
    let mut first = Files::new();
    match c.case.as_str() {
        "move" => {
            // Move a quarter of the data between files and duplicate the donor.
            for name in ["donor", "receiver"] {
                first.insert(name.into(), random(&mut state, size / 2));
            }
            let mut next = first.clone();
            let donor = next.get_mut("donor").unwrap();
            let moved: Vec<u8> = donor.drain(size / 8..size * 3 / 8).collect();
            let copy = donor.clone();
            let receiver = next.get_mut("receiver").unwrap();
            let middle = receiver.len() / 2;
            receiver.splice(middle..middle, moved);
            next.insert("duplicate".into(), copy);
            vec![first, next]
        }
        "many-files" => {
            // Mean size 4 KiB, with an empty file, spaces and non-ASCII names.
            for n in 0..(size / 4096).max(3) {
                let len = if n == 0 {
                    0
                } else {
                    (next_word(&mut state) % 8192) as usize
                };
                let name = match n % 3 {
                    0 => format!("dir {}/part {n}", n % 7),
                    1 => format!("données/{n}.csv"),
                    _ => format!("part-{n}"),
                };
                first.insert(name, random(&mut state, len));
            }
            let mut next = first.clone();
            for (n, data) in next.values_mut().enumerate() {
                if n % 100 == 1 {
                    data.push(1)
                }
            }
            vec![first, next]
        }
        "return" => {
            first.insert("data".into(), random(&mut state, size));
            let mut next = first.clone();
            let changed = random(&mut state, size / 3);
            next.get_mut("data").unwrap()[..changed.len()].copy_from_slice(&changed);
            vec![first.clone(), next, first]
        }
        _ => {
            // 64-byte rows ordered by a sequence number, then by a random key.
            let mut rows: Vec<[u8; 64]> = (0..size as u64 / 64)
                .map(|n| {
                    let mut row = [0; 64];
                    row[..8].copy_from_slice(&n.to_le_bytes());
                    row[8..16].copy_from_slice(&next_word(&mut state).to_le_bytes());
                    row[16..24].copy_from_slice(&(n % 50).to_le_bytes());
                    row
                })
                .collect();
            first.insert("data".into(), rows.concat());
            rows.sort_unstable_by_key(|row| row[8..16].to_vec());
            vec![first, Files::from([("data".into(), rows.concat())])]
        }
    }
}
fn place(dir: &Path, bin: &Path, old: &Files, new: &Files) -> Result<f64> {
    for name in old.keys().filter(|n| !new.contains_key(*n)) {
        fs::remove_file(dir.join(name))?;
        command(bin, dir, &["rm", "--cached", "--", name])?;
    }
    let mut added = Vec::new();
    for (name, data) in new {
        if old.get(name) != Some(data) {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, data)?;
        }
        if !old.contains_key(name) {
            added.push(name.as_str())
        }
    }
    let mut ms = 0.;
    for group in added.chunks(500) {
        let mut args = vec!["add", "--"];
        args.extend(group);
        ms += command(bin, dir, &args)?;
    }
    Ok(ms)
}
pub(super) fn run(
    dir: &Path,
    bin: &Path,
    c: &Config,
    threads: usize,
    iteration: u32,
) -> Result<Value> {
    let work = dir.join("tree");
    fs::create_dir(&work)?;
    let versions = versions(c);
    let workers = threads.to_string();
    let mut elapsed = BTreeMap::new();
    let mut run = |name: String, args: &[&str]| -> Result<()> {
        elapsed.insert(name, command(bin, &work, args)?);
        Ok(())
    };
    run(
        "init".into(),
        &["init", "--profile", &c.profile, "--storage", &c.storage],
    )?;
    let mut previous = Files::new();
    let mut growth = Vec::new();
    for (n, files) in versions.iter().enumerate() {
        place(&work, bin, &previous, files)?;
        run(
            format!("commit_{}", n + 1),
            &["commit", "-a", "-m", "version", "--threads", &workers],
        )?;
        let (apparent, allocated) = storage(&work.join(".dvn"))?;
        growth.push(json!({"apparent":apparent,"file_allocated":allocated}));
        previous = files.clone();
    }
    run("noop_commit".into(), &["commit", "-a", "-m", "same"])?;
    run("status".into(), &["status"])?;
    run("historical_diff".into(), &["diff", "HEAD~1", "HEAD"])?;
    for name in previous.keys() {
        fs::remove_file(work.join(name))?;
    }
    for (n, files) in versions.iter().enumerate().rev() {
        let rev = format!("HEAD~{}", versions.len() - 1 - n);
        run(format!("restore_{}", n + 1), &["checkout", "--force", &rev])?;
        for (name, data) in files {
            if digest(&work.join(name))? != blake3::hash(data).to_hex().to_string() {
                return Err(format!("restored version {} differs: {name}", n + 1).into());
            }
        }
        for name in previous.keys().filter(|p| !files.contains_key(*p)) {
            if work.join(name).try_exists()? {
                return Err(format!("removed file survived restore: {name}").into());
            }
        }
    }
    run("verify".into(), &["fsck"])?;
    run("gc".into(), &["gc"])?;
    Ok(
        json!({"schema_version":1,"case":c.case,"iteration":iteration,"seed":c.seed,"size":c.size,
        "files":versions[0].len(),"os":env::consts::OS,"arch":env::consts::ARCH,"cache":"uncontrolled",
        "profile":c.profile,"codec":c.storage,"threads":threads,"device":"cpu","correct":true,"exit_status":0,
        "binary_blake3":digest(bin)?,"warmups":c.warmups,"runs":c.runs,"elapsed_ms":elapsed,
        "peak_rss_bytes":peak_memory(),"after_each_commit":growth}),
    )
}
