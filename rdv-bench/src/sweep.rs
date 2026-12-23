//! Chunk-size and delta-policy experiments. These call the library directly because the
//! CLI deliberately offers no way to create repositories with other chunk targets.
use super::{Config, Result, next_word};
use rdv_core::{Profile, Repo};
use serde_json::json;
use std::{collections::BTreeSet, fs, io::Read, path::Path, time::Instant};

fn millis(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}
fn chunks(data: &[u8], gear: bool, target: usize) -> Result<(Vec<(blake3::Hash, usize)>, f64)> {
    let mut found = Vec::new();
    let start = Instant::now();
    if gear {
        rdv_core::gear_boundaries(data, target, |b| {
            found.push(b.len());
            Ok(())
        })?;
    } else {
        found.extend(data.chunks(target).map(<[u8]>::len));
    }
    let ms = millis(start);
    let mut at = 0;
    let hashed = found
        .into_iter()
        .map(|len| {
            at += len;
            (blake3::hash(&data[at - len..at]), len)
        })
        .collect();
    Ok((hashed, ms))
}
fn sparse(data: &mut [u8], state: &mut u64) {
    for block in data.chunks_mut(262144) {
        let len = block.len().min(8);
        let at = next_word(state) as usize % (block.len() - len + 1);
        for byte in &mut block[at..at + len] {
            *byte ^= 255
        }
    }
}
fn sizes(dir: &Path) -> Result<u64> {
    let mut total = 0;
    for item in fs::read_dir(dir)? {
        let item = item?;
        total += if item.file_type()?.is_dir() {
            sizes(&item.path())?
        } else {
            item.metadata()?.len()
        };
    }
    Ok(total)
}
pub(super) fn run(dir: &Path, c: &Config) -> Result<()> {
    let mut data = Vec::new();
    fs::File::open(dir.join("data"))?.read_to_end(&mut data)?;
    let mut state = c.seed ^ 0x5a5a;
    let mut inserted = vec![42];
    inserted.extend_from_slice(&data);
    let mut fields = data.clone();
    for _ in 0..(data.len() / (4 << 20)).max(1) {
        let at = next_word(&mut state) as usize % (data.len() - 7);
        for byte in &mut fields[at..at + 8] {
            *byte ^= 255
        }
    }
    for gear in [false, true] {
        for kib in [64, 128, 256, 1024] {
            let (base, scan_ms) = chunks(&data, gear, kib << 10)?;
            let known: BTreeSet<_> = base.iter().map(|(h, _)| *h.as_bytes()).collect();
            let fresh = |edited: &[u8]| -> Result<usize> {
                Ok(chunks(edited, gear, kib << 10)?
                    .0
                    .iter()
                    .filter(|(h, _)| !known.contains(h.as_bytes()))
                    .map(|(_, n)| n)
                    .sum())
            };
            let mut lens: Vec<_> = base.iter().map(|(_, n)| *n).collect();
            lens.sort_unstable();
            let at = |p: usize| lens[(lens.len() - 1) * p / 100];
            println!(
                "{}",
                json!({"schema_version":1,"case":"sweep-chunks","correct":true,"seed":c.seed,"size":data.len(),
                "data":c.data,"profile":if gear{"gear"}else{"fixed"},"target_kib":kib,"chunks":lens.len(),
                "p10_bytes":at(10),"p50_bytes":at(50),"p90_bytes":at(90),"max_bytes":at(100),"scan_ms":scan_ms,
                "reference_bytes":lens.len()*84,"new_chunk_bytes_after_one_byte_insert":fresh(&inserted)?,
                "new_chunk_bytes_after_scattered_fields":fresh(&fields)?})
            );
        }
    }
    let profile = if c.profile == "cdc" {
        Profile::Gear
    } else {
        Profile::Fixed
    };
    for (policy, compact, depth) in [
        ("raw", false, 0),
        ("independent", true, 0),
        ("depth-1", true, 1),
        ("depth-2", true, 2),
    ] {
        let work = dir.join(policy);
        fs::create_dir(&work)?;
        Repo::init_with_storage(&work, profile, compact)?;
        let mut repo = Repo::open(&work, true)?;
        repo.set_delta_depth(depth);
        let mut current = data.clone();
        fs::write(work.join("data"), &current)?;
        repo.track(&["data".into()], true)?;
        repo.commit("0")?;
        let initial = sizes(&work.join(".rdv"))?;
        let mut state = c.seed ^ 0xa5a5;
        let (mut commit_ms, mut base_bytes) = (0., 0u64);
        for _ in 0..c.generations {
            sparse(&mut current, &mut state);
            fs::write(work.join("data"), &current)?;
            let start = Instant::now();
            let summary = repo.commit("next")?;
            commit_ms += millis(start);
            base_bytes += summary
                .split(", ")
                .find_map(|part| part.strip_suffix(" candidate base bytes"))
                .ok_or("commit summary lacks base bytes")?
                .parse::<u64>()?;
        }
        let growth = sizes(&work.join(".rdv"))? - initial;
        let mut restored = Vec::with_capacity(current.len());
        let start = Instant::now();
        repo.write_revision_file("HEAD", "data", &mut restored)?;
        let restore_ms = millis(start);
        if restored != current {
            return Err(format!("{policy} restored different bytes").into());
        }
        let start = Instant::now();
        repo.verify()?;
        println!(
            "{}",
            json!({"schema_version":1,"case":"sweep-policy","correct":true,"seed":c.seed,"size":data.len(),"data":c.data,
            "profile":c.profile,"policy":policy,"generations":c.generations,"replaced_bytes":data.len().div_ceil(262144)*8*c.generations as usize,
            "growth_bytes":growth,"base_bytes_read":base_bytes,"commit_ms_total":commit_ms,"restore_tip_ms":restore_ms,"verify_ms":millis(start)})
        );
    }
    Ok(())
}
