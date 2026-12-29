use super::*;

#[test]
fn many_small_files_restore_beside_large_ones() {
    // The three empty ones stay as they are, so a checkout changes 297 files.
    const FILES: usize = 300;
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("dir")).unwrap();
    let name = |n: usize| format!("{}f{n}", if n.is_multiple_of(3) { "dir/" } else { "" });
    let content = |n: usize, version: u64| {
        let len = match n % 100 {
            0 => 0,
            50 => 1_500_000,
            _ => 10 + n * 40,
        };
        noise(n as u64 * 2 + version, len)
    };
    let mut add = vec!["add".to_string(), "--".into()];
    add.extend((0..FILES).map(name));
    for version in [1, 2] {
        (0..FILES).for_each(|n| s.write(&name(n), &content(n, version)));
        if version == 1 {
            s.ok(&add.iter().map(String::as_str).collect::<Vec<_>>());
        }
        s.ok(&["commit", "-a", "-m", "version"]);
    }
    let holds = |version: u64| {
        for n in 0..FILES {
            assert!(s.read(&name(n)) == content(n, version), "file {n}");
        }
    };
    s.ok(&["checkout", "--memory", "32", "HEAD~1", "--", "."]);
    holds(1);
    s.ok(&["checkout", "--threads", "1", "--force", "HEAD", "--", "."]);
    holds(2);
    for point in [
        "staged-0",
        "staged-140",
        "staged-296",
        "backup-200",
        "install-296",
    ] {
        crash(&s, &["checkout", "HEAD~1", "--", "."], point);
        s.ok(&["recover"]);
        holds(2);
    }
    // One changed file stops the checkout before anything is replaced.
    s.write(&name(7), b"mine");
    assert_eq!(
        s.run(&["checkout", "HEAD~1", "--", "."]).status.code(),
        Some(3)
    );
    assert_eq!(s.read(&name(7)), b"mine");
    assert!(s.ok(&["status", "--exact"]).contains("  modified  f7\n"));
    s.ok(&["checkout", "--force", "HEAD~1", "--", "."]);
    holds(1);
}
pub(super) fn pack_bytes(s: &Sandbox) -> u64 {
    let packs = fs::read_dir(s.0.join(".dvn/packs")).unwrap();
    packs.map(|p| p.unwrap().metadata().unwrap().len()).sum()
}
pub(super) fn exports(s: &Sandbox, versions: &[Vec<u8>]) {
    for (n, data) in versions.iter().rev().enumerate() {
        let rev = format!("HEAD~{n}");
        s.ok(&["checkout", &rev, "--output", "old", "--", "table"]);
        assert!(s.read("old") == *data, "{rev}");
        s.remove("old");
    }
}

#[test]
fn commits_build_on_moved_content_and_later_ones_on_that() {
    // The second version has the columns of every row in another order, so no whole chunk
    // of the first one is left. Its chunks copy from the old ones.
    let rows = noise(77, 6000 * 320);
    let moved: Vec<u8> = rows
        .chunks(320)
        .flat_map(|row| [&row[160..], &row[..100], &row[100..160]].concat())
        .collect();
    let mut versions = vec![rows, moved];
    let s = committed(&versions);
    let log = s.ok(&["log"]);
    let after = pack_bytes(&s);
    assert!(after < versions[0].len() as u64 * 103 / 100, "{after}");
    let format = s.read(".dvn/FORMAT");
    s.ok(&["gc"]);
    assert_eq!(s.read(".dvn/FORMAT"), format);
    assert_eq!(s.ok(&["log"]), log);
    s.ok(&["verify"]);
    s.ok(&["verify", "--memory", "32", "--threads", "3"]);
    exports(&s, &versions);

    // Small edits become patches of dense chunks, and moving everything back is free.
    for at in [5, 1_000_000] {
        let mut edited = versions[versions.len() - 1].clone();
        edited[at] ^= 1;
        s.write("table", &edited);
        s.ok(&["commit", "-a", "-m", "edit"]);
        versions.push(edited);
    }
    s.write("table", &versions[0]);
    s.ok(&["commit", "-a", "-m", "back"]);
    versions.push(versions[0].clone());
    assert!(pack_bytes(&s) < after + 5000);
    s.ok(&["gc"]);
    s.ok(&["verify"]);
    exports(&s, &versions);
    assert!(
        s.ok(&["diff", "--bytes", "HEAD~3", "HEAD~2"])
            .contains("edited_bytes 1 -> 1")
    );

    // A repository that says it has raw storage must not accept these packs.
    s.write(
        ".dvn/FORMAT",
        b"RDV 1\nrequired=raw,pages\nprofile=gear-262144-v1\n",
    );
    assert_eq!(s.run(&["verify"]).status.code(), Some(4));
}

/// Rows of a table of numbers, each different from the others.
pub(super) fn text_rows(count: usize) -> Vec<String> {
    salted_rows(0, count)
}

/// The same with other numbers for every `salt`, so that chunks end at other rows.
fn salted_rows(salt: u64, count: usize) -> Vec<String> {
    let row = |n: u64| {
        let x = (n + salt * 1_000_003).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let (day, whole, part) = (n % 28 + 1, x >> 44, x % 1_000_000);
        format!("{n},2026-01-{day:02},{whole}.{part:06},{}\n", x % 97)
    };
    (0..count as u64).map(row).collect()
}

#[test]
fn commits_store_only_what_insertions_and_removals_change() {
    let limited = &["--memory", "32", "--threads", "3"][..];
    for (salt, limits) in [(0, &[][..]), (0, limited), (1, &[]), (2, limited), (3, &[])] {
        let s = Sandbox::new();
        s.ok(&["init"]);
        assert!(
            s.read(".dvn/FORMAT")
                .starts_with(b"RDV 1\nrequired=raw,pages,compact-v1,notes-v1\n")
        );
        let mut rows = salted_rows(salt, 120_000);
        let mut versions = vec![rows.concat().into_bytes()];
        s.write("table", &versions[0]);
        s.ok(&["add", "--", "table"]);
        s.ok(&["commit", "-a", "-m", "rows"]);
        let mut size = pack_bytes(&s);
        // The digits of the rows alone take more.
        assert!(size > 500_000);
        let mut commit = |rows: &[String], most: u64| {
            let data = rows.concat().into_bytes();
            s.write("table", &data);
            s.ok(&[&["commit", "-a", "-m", "edit"], limits].concat());
            let now = pack_bytes(&s);
            let took = now - size;
            assert!(took < most, "table {salt}: {} rows took {took}", rows.len());
            size = now;
            versions.push(data)
        };
        // One row more and one row less.
        rows.insert(60_000, "a new row\n".into());
        commit(&rows, 2000);
        rows.remove(30_000);
        commit(&rows, 2000);
        // About ten insertions and removals in every chunk, also right at both ends.
        rows.insert(0, "first\n".into());
        rows.pop();
        for n in (500..rows.len()).step_by(1000).rev() {
            if n % 2000 < 1000 {
                rows.insert(n, format!("inserted before {n}\n"))
            } else {
                rows.remove(n);
            }
        }
        commit(&rows, 40_000);
        // More rows at the end.
        rows.extend(text_rows(300).into_iter().map(|row| format!("x{row}")));
        commit(&rows, 20_000);
        // Every version builds on an independent chunk, however many came before.
        for n in 0..12 {
            rows.insert(5000 + n * 9000, format!("generation {n}\n"));
            commit(&rows, 3000);
        }
        // What was moved may also move back.
        rows.retain(|row| !row.starts_with("generation"));
        commit(&rows, 40_000);
        for gc in [&["verify"][..], &["gc"]] {
            s.ok(&[gc, limits].concat());
            s.ok(&["verify"]);
            exports(&s, &versions);
        }
    }
}

#[test]
fn moved_content_is_safe_in_small_files_and_fixed_blocks() {
    for (init, most) in [
        (&["init"][..], 3000),
        (&["init", "--profile", "fixed"], u64::MAX),
    ] {
        let s = Sandbox::new();
        s.ok(init);
        // One chunk only, and a file of a few fixed blocks.
        for (name, count) in [("small", 9000), ("table", 60_000)] {
            let mut rows = text_rows(count);
            let mut versions = vec![rows.concat().into_bytes()];
            s.write(name, &versions[0]);
            s.ok(&["add", "--", name]);
            s.ok(&["commit", "-a", "-m", "rows"]);
            type Edit<'a> = &'a dyn Fn(&mut Vec<String>);
            let edits: [Edit; 3] = [
                &|rows| rows.insert(count / 2, "a new row\n".into()),
                &|rows| drop(rows.remove(count / 3)),
                &|rows| rows.push("the last row, without a line end".into()),
            ];
            for edit in edits {
                edit(&mut rows);
                let before = pack_bytes(&s);
                versions.push(rows.concat().into_bytes());
                s.write(name, &versions[versions.len() - 1]);
                s.ok(&["commit", "-a", "-m", "edit"]);
                assert!(pack_bytes(&s) - before < most, "{init:?} {name}");
            }
            s.ok(&["verify"]);
            for (n, data) in versions.iter().rev().enumerate() {
                let rev = format!("HEAD~{n}");
                s.ok(&["checkout", &rev, "--output", "old", "--", name]);
                assert!(s.read("old") == *data, "{init:?} {name} {rev}");
                s.remove("old");
            }
        }
        s.ok(&["gc"]);
        s.ok(&["verify"]);
    }
}

/// Data seeds for the size tests. A bound that holds for one seed can hold by luck: where
/// the cuts fall decides which older chunks a new one overlaps.
const SEEDS: std::ops::Range<u64> = 77..85;

/// Four versions of a table of 6000 rows: as written, with its columns in another order,
/// with rows inserted, and with cells overwritten in place.
fn table_history(seed: u64) -> Vec<Vec<u8>> {
    let rows = noise(seed, 6000 * 320);
    let moved: Vec<u8> = rows
        .chunks(320)
        .flat_map(|row| [&row[160..], &row[..100], &row[100..160]].concat())
        .collect();
    let mut inserted = Vec::new();
    for (n, row) in moved.chunks(320).enumerate() {
        if n % 500 == 250 {
            inserted.extend_from_slice(&noise(seed * 1000 + n as u64, 320))
        }
        inserted.extend_from_slice(row)
    }
    let mut edited = inserted.clone();
    for (n, row) in edited.chunks_mut(320).enumerate() {
        if n % 400 == 7 {
            row[40..48].copy_from_slice(&(n as u64).to_le_bytes())
        }
    }
    vec![rows, moved, inserted, edited]
}

/// Commit the versions of `table` one after another.
pub(super) fn committed(versions: &[Vec<u8>]) -> Sandbox {
    let s = Sandbox::new();
    s.ok(&["init"]);
    for (n, version) in versions.iter().enumerate() {
        s.write("table", version);
        if n == 0 {
            s.ok(&["add", "--", "table"]);
        }
        s.ok(&["commit", "-a", "-m", "version"]);
    }
    s
}
pub(super) fn pack_list(s: &Sandbox) -> Vec<(std::ffi::OsString, u64)> {
    let packs = fs::read_dir(s.0.join(".dvn/packs")).unwrap();
    let mut list: Vec<_> = packs
        .map(|p| p.unwrap())
        .map(|p| (p.file_name(), p.metadata().unwrap().len()))
        .collect();
    list.sort();
    list
}

#[test]
fn commits_place_content_that_moved_within_its_rows() {
    // A commit finds the old chunks at about the same place. Two versions pay for the
    // new order of the columns, with a few bytes for every row.
    for seed in SEEDS {
        let versions = table_history(seed);
        let one = versions[0].len() as u64;
        let s = committed(&versions);
        let size = pack_bytes(&s);
        assert!(size <= one * 103 / 100, "seed {seed}: {size} for {one}");
        s.ok(&["verify"]);
        exports(&s, &versions);
    }
}

#[test]
fn the_same_commands_store_the_same_bytes() {
    // The name of a pack is the hash of its bytes, so equal lists are equal packs.
    let versions = table_history(79);
    let first = pack_list(&committed(&versions[..3]));
    for _ in 0..3 {
        // However fast the workers of a commit were this time.
        let s = committed(&versions[..3]);
        assert_eq!(pack_list(&s), first);
        s.ok(&["verify"]);
    }
}

/// Versions of a table of 320-byte rows, each made from the one before by one kind of
/// change that a program makes, with places and sizes drawn from the seed. Also the bytes
/// that no earlier version holds. One of the changes adds `appended` rows at the end.
fn mixed_history(seed: u64, appended: usize) -> (Vec<Vec<u8>>, u64) {
    const ROW: usize = 320;
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut draw = |from: usize, to: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        from + (x % (to - from) as u64) as usize
    };
    let mut rows: Vec<Vec<u8>> = noise(seed, 6000 * ROW)
        .chunks(ROW)
        .map(<[u8]>::to_vec)
        .collect();
    let mut versions = vec![rows.concat()];
    let mut fresh = 0;
    // Every seed makes all kinds of change, each in another order.
    let first = draw(0, 6);
    for step in 0..6 {
        let salt = seed * 1000 + step as u64 * 100;
        match (first + step) % 6 {
            // Rows come in here and there.
            0 => {
                for n in 0..draw(5, 20) {
                    let at = draw(0, rows.len());
                    rows.insert(at, noise(salt + n as u64, ROW));
                    fresh += ROW
                }
            }
            // A run of rows goes away.
            1 => {
                let at = draw(0, rows.len() - 100);
                rows.drain(at..at + draw(10, 50));
            }
            // Cells get other values in place.
            2 => {
                for n in 0..20 {
                    let (row, at) = (draw(0, rows.len()), draw(0, ROW - 8));
                    rows[row][at..at + 8].copy_from_slice(&(salt + n).to_le_bytes());
                    fresh += 8
                }
            }
            // A long run of rows moves far away.
            3 => {
                let at = draw(0, rows.len() - 1500);
                let run: Vec<_> = rows.drain(at..at + draw(500, 1500)).collect();
                let to = draw(0, rows.len());
                rows.splice(to..to, run);
            }
            // The columns of every row get another order.
            4 => {
                let (a, b) = (draw(80, 120), draw(200, 240));
                for row in &mut rows {
                    *row = [&row[b..], &row[..a], &row[a..b]].concat()
                }
            }
            // Rows are added at the end.
            _ => {
                rows.extend(noise(salt, appended * ROW).chunks(ROW).map(<[u8]>::to_vec));
                fresh += appended * ROW
            }
        }
        versions.push(rows.concat())
    }
    (versions, fresh as u64)
}

#[test]
fn mixed_histories_take_far_less_than_their_versions() {
    for (seed, appended) in SEEDS.flat_map(|seed| [(seed, 20), (seed, 200)]) {
        let (versions, fresh) = mixed_history(seed, appended);
        let ideal = versions[0].len() as u64 + fresh;
        let s = committed(&versions);
        s.ok(&["verify"]);
        exports(&s, &versions);
        // A commit looks for the content of a chunk near its place in the last version.
        // A long run of rows that moved far away is not there, so the chunks that it
        // fills are stored again, and so is a chunk of which more than half is new. The
        // seven versions together hold seven times the first one.
        let size = pack_bytes(&s);
        assert!(size <= ideal * 3, "seed {seed}: {size} for {ideal}");
    }
}

#[test]
fn rows_added_at_the_end_cost_less_than_the_last_chunk_each_time() {
    // The last chunk of the file changes with every commit. A chunk that builds on older
    // ones cannot be built on, so it pays again for what the commits since the last whole
    // chunk added, until that is half of it and it is stored whole. Over twelve commits
    // this stays below three times the new rows, where storing the last chunk whole
    // every time took seven times.
    for seed in [77, 78, 79] {
        let mut data = noise(seed, 6000 * 320);
        let mut versions = vec![data.clone()];
        for step in 0..12 {
            data.extend(noise(seed * 100 + step, 200 * 320));
            versions.push(data.clone())
        }
        let fresh = 12 * 200 * 320;
        let s = committed(&versions);
        let added = pack_bytes(&s) - versions[0].len() as u64;
        exports(&s, &versions);
        assert!(added < fresh * 3, "seed {seed}: {added} for {fresh}");
    }
}
