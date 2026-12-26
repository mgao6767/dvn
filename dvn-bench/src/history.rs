use super::{Config, Result, command, digest, next_word, storage};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

pub(super) fn run(
    dir: &Path,
    bin: &Path,
    c: &Config,
    threads: usize,
    iteration: u32,
    initial_hash: &str,
) -> Result<Value> {
    let path = dir.join("data");
    let mut elapsed = BTreeMap::new();
    elapsed.insert(
        "init",
        command(
            bin,
            dir,
            &["init", "--profile", &c.profile, "--storage", &c.storage],
        )?,
    );
    elapsed.insert("add", command(bin, dir, &["add", "--", "data"])?);
    let workers = threads.to_string();
    elapsed.insert(
        "initial_commit",
        command(
            bin,
            dir,
            &["commit", "-a", "-m", "initial", "--threads", &workers],
        )?,
    );
    let initial = storage(&dir.join(".dvn"))?;
    let mut samples = vec![(0, initial_hash.to_owned())];
    let mut edit_state = c.seed;
    let mut edits = std::io::BufWriter::new(fs::File::create_new(dir.join("generations.tsv"))?);
    let mut commits = Vec::with_capacity(c.generations as usize);
    let mut gc_ms = 0.;
    for generation in 1..=c.generations {
        let offset = next_word(&mut edit_state) % (c.size - 7);
        let mut file = OpenOptions::new().read(true).write(true).open(&path)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut field = [0u8; 8];
        file.read_exact(&mut field)?;
        for byte in &mut field {
            *byte ^= 255;
        }
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(&field)?;
        drop(file);
        writeln!(edits, "{generation}\t{offset}\t8\txor ff")?;
        commits.push(command(
            bin,
            dir,
            &[
                "commit",
                "-a",
                "-m",
                &format!("generation {generation}"),
                "--threads",
                &workers,
            ],
        )?);
        if generation == c.generations || generation == c.generations / 2 || generation == 1 {
            samples.push((generation, digest(&path)?));
        }
        if generation % 100 == 0 && generation != c.generations {
            gc_ms += command(bin, dir, &["gc"])?;
        }
    }
    elapsed.insert("changed_commits_total", commits.iter().sum());
    elapsed.insert("periodic_gc_total", gc_ms);
    elapsed.insert(
        "noop_commit",
        command(
            bin,
            dir,
            &["commit", "-a", "-m", "identical", "--threads", &workers],
        )?,
    );
    elapsed.insert(
        "historical_diff",
        command(
            bin,
            dir,
            &["diff", &format!("HEAD~{}", c.generations), "HEAD"],
        )?,
    );
    let changed = storage(&dir.join(".dvn"))?;
    fs::remove_file(path)?;
    elapsed.insert("gc", command(bin, dir, &["gc"])?);
    elapsed.insert("verify", command(bin, dir, &["fsck"])?);
    let mut export_ms = 0.;
    for (generation, expected) in &samples {
        let rev = format!("HEAD~{}", c.generations - generation);
        export_ms += command(
            bin,
            dir,
            &["checkout", &rev, "--output", "export", "--", "data"],
        )?;
        let output = dir.join("export");
        if digest(&output)? != *expected {
            return Err(format!("generation {generation} differs from reference").into());
        }
        fs::remove_file(output)?;
    }
    elapsed.insert("sampled_exports_total", export_ms);
    let compacted = storage(&dir.join(".dvn"))?;
    Ok(
        json!({"schema_version":1,"case":"history","profile":c.profile,"codec":c.storage,"device":"cpu","size":c.size,"seed":c.seed,
        "threads":threads,"generations":c.generations,"iteration":iteration,"warmups":c.warmups,"runs":c.runs,"cache":"uncontrolled",
        "os":env::consts::OS,"arch":env::consts::ARCH,"binary_blake3":digest(bin)?,"correct":true,"exit_status":0,"elapsed_ms":elapsed,
        "changed_commits_ms":commits,"sampled_revisions":samples,"initial_apparent_bytes":initial.0,"changed_apparent_bytes":changed.0,"post_gc_apparent_bytes":compacted.0,"peak_rss_bytes":super::peak_memory()}),
    )
}
