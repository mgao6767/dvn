use super::*;

const PAGE: usize = 64 << 10;

/// A 64-bit SAS file with one page of names and then pages of rows.
pub(super) fn sas(table: &Numbers) -> Vec<u8> {
    sas_file(table, None)
}

/// The same as SAS writes it with COMPRESS=CHAR or COMPRESS=BINARY.
pub(super) fn sas_char(table: &Numbers) -> Vec<u8> {
    sas_file(table, Some((b"SASYZCRL", pack_char)))
}
pub(super) fn sas_binary(table: &Numbers) -> Vec<u8> {
    sas_file(table, Some((b"SASYZCR2", pack_binary)))
}

/// Runs of zeros, and up to 16 other bytes at a time.
fn pack_char(row: &[u8]) -> Vec<u8> {
    let (mut out, mut at) = (Vec::new(), 0);
    while at < row.len() {
        let zeros = row[at..].iter().take_while(|b| **b == 0).count().min(17);
        if zeros >= 2 {
            out.push((0xf0 + zeros - 2) as u8);
            at += zeros;
            continue;
        }
        let rest = &row[at..row.len().min(at + 16)];
        let n = rest.windows(2).position(|w| w == [0, 0]);
        let n = n.unwrap_or(rest.len());
        out.push((0x80 + n - 1) as u8);
        out.extend(&rest[..n]);
        at += n
    }
    out
}

/// Runs of at least three zeros and other bytes one by one.
fn pack_binary(row: &[u8]) -> Vec<u8> {
    let (mut items, mut at) = (Vec::new(), 0);
    while at < row.len() {
        let zeros = row[at..].iter().take_while(|b| **b == 0).count().min(18);
        items.push(match zeros {
            3.. => (1u16, vec![zeros as u8 - 3, 0]),
            _ => (0, vec![row[at]]),
        });
        at += if zeros >= 3 { zeros } else { 1 }
    }
    let mut out = Vec::new();
    for group in items.chunks(16) {
        let bits = group.iter().zip((0..16).rev());
        let bits = bits.fold(0, |all, ((bit, _), n)| all | bit << n);
        out.extend(bits.to_be_bytes());
        group.iter().for_each(|(_, bytes)| out.extend(bytes))
    }
    out
}
type Pack = (&'static [u8; 8], fn(&[u8]) -> Vec<u8>);
fn sas_file(table: &Numbers, pack: Option<Pack>) -> Vec<u8> {
    let rows = rows_of(table);
    let row = table.len() * 8;
    let sign = |sign: i64, len: usize| {
        let mut d = vec![0; len];
        set(&mut d, 0, sign as u64, 8);
        d
    };
    let mut size = sign(0xf7f7_f7f7 << 32, 128);
    set(&mut size, 40, row as u64, 8);
    set(&mut size, 48, rows.len() as u64, 8);
    let mut count = sign(0xf6f6_f6f6 << 32, 24);
    set(&mut count, 8, table.len() as u64, 8);
    let mut words = sign(-3, 400);
    if let Some((mark, _)) = pack {
        words[20..28].copy_from_slice(mark)
    }
    let mut names = sign(-1, 28 + 8 * table.len());
    let mut places = sign(-4, 28 + 16 * table.len());
    let mut at = 28;
    for (i, (name, _)) in table.iter().enumerate() {
        words[8 + at..][..name.len()].copy_from_slice(name.as_bytes());
        set(&mut names, 16 + 8 * i + 2, at as u64, 2);
        set(&mut names, 16 + 8 * i + 4, name.len() as u64, 2);
        at += name.len().next_multiple_of(4);
        set(&mut places, 16 + 16 * i, i as u64 * 8, 8);
        set(&mut places, 24 + 16 * i, 8, 4);
        places[30 + 16 * i] = 1;
    }
    let mut subs = vec![size, count, words, names, places];
    subs.extend(table.iter().map(|_| sign(-1026, 58)));
    let mut out = vec![0; 1024];
    let magic = [
        0u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xc2, 0xea, 0x81, 0x60, 0xb3, 0x14, 0x11, 0xcf, 0xbd,
        0x92, 8, 0, 9, 0xc7, 0x31, 0x8c, 0x18, 0x1f, 0x10, 0x11,
    ];
    out[..32].copy_from_slice(&magic);
    (out[32], out[35], out[37]) = (0x33, 0x33, 1);
    set(&mut out, 200, 1024, 4);
    set(&mut out, 204, PAGE as u64, 4);
    let mut page = vec![0; PAGE];
    set(&mut page, 34, subs.len() as u64, 2);
    set(&mut page, 36, subs.len() as u64, 2);
    let mut end = PAGE;
    for (n, sub) in subs.iter().enumerate() {
        end = (end - sub.len()) / 8 * 8;
        page[end..end + sub.len()].copy_from_slice(sub);
        set(&mut page, 40 + 24 * n, end as u64, 8);
        set(&mut page, 48 + 24 * n, sub.len() as u64, 8);
    }
    out.extend(page);
    let packed: Vec<(u8, Vec<u8>)> = match pack {
        Some((_, pack)) => rows
            .iter()
            .map(|row| match pack(row) {
                short if short.len() < row.len() => (4, short),
                _ => (0, row.clone()),
            })
            .collect(),
        None => Vec::new(),
    };
    let mut rest = &packed[..];
    while !rest.is_empty() {
        let mut page = vec![0; PAGE];
        let (mut at, mut end, mut n) = (40, PAGE, 0);
        while let Some((kind, row)) = rest.first()
            && end - row.len() >= at + 48
        {
            end -= row.len();
            page[end..end + row.len()].copy_from_slice(row);
            set(&mut page, at, end as u64, 8);
            set(&mut page, at + 8, row.len() as u64, 8);
            (page[at + 16], page[at + 17]) = (*kind, 1);
            at += 24;
            n += 1;
            rest = &rest[1..]
        }
        // The pointer to the room that is left.
        (page[at + 16], page[at + 17]) = (1, 1);
        set(&mut page, 0, out.len() as u64, 8);
        set(&mut page, 34, n + 1, 2);
        set(&mut page, 36, n + 1, 2);
        out.extend(page)
    }
    let plain = if pack.is_some() { &[][..] } else { &rows };
    for part in plain.chunks((PAGE - 40) * 8 / (row * 8 + 1)) {
        let mut page = vec![0; PAGE];
        set(&mut page, 0, out.len() as u64, 8);
        set(&mut page, 32, 0x100, 2);
        set(&mut page, 34, part.len() as u64, 2);
        page[40..40 + part.len() * row].copy_from_slice(&part.concat());
        out.extend(page)
    }
    let pages = (out.len() - 1024) / PAGE;
    set(&mut out, 208, pages as u64, 8);
    out
}

/// Mark rows of a SAS file as deleted, as SAS does: a bit in the type of their page, one
/// bit for each behind the rows of the page, and their number in the header.
fn delete(file: &mut [u8], all: usize, rows: &[usize]) {
    let per = (PAGE - 40) * 8 / (40 * 8 + 1);
    for &row in rows {
        let (page, on_it) = (row / per, row % per);
        let start = 1024 + PAGE * (1 + page);
        file[start + 32] |= 0x80;
        // How far the bits are behind the rows: on every second page not right there.
        let far = page % 2 * 3;
        file[start + 24] = far as u8;
        let bits = start + 40 + per.min(all - page * per) * 40 + far;
        file[bits + on_it / 8] |= 0x80 >> (on_it % 8);
    }
    let mark = (0xf7f7_f7f7u64 << 32).to_le_bytes();
    let at = file.windows(8).position(|w| w == mark).unwrap();
    file[at + 56] = rows.len() as u8;
}

/// Rows that SAS marks as deleted are no rows of the table: they are not shown, not
/// compared and not in its ID, as in SAS itself.
#[test]
fn deleted_rows_of_a_sas_file_are_left_out() {
    let table = numbers(5000);
    let gone = [0, 7, 1631, 1632, 3000, 3001, 4999];
    let mut kept = table.clone();
    for (_, cells) in &mut kept {
        for row in gone.iter().rev() {
            cells.remove(*row);
        }
    }
    let mut marked = sas(&table);
    delete(&mut marked, 5000, &gone);
    let s = Sandbox::new();
    fs::write(s.0.join("marked.sas7bdat"), &marked).unwrap();
    fs::write(s.0.join("kept.sas7bdat"), sas(&kept)).unwrap();
    fs::write(s.0.join("whole.sas7bdat"), sas(&table)).unwrap();
    let shown = s.ok(&["show", "marked.sas7bdat", "--json"]);
    let first = shown.lines().next().unwrap();
    assert!(
        first.contains("\"rows\":4993,") && first.contains("\"notes\":[]"),
        "{first}"
    );
    let rows = |name: &str| {
        let json = s.ok(&["show", name, "--json"]);
        let rows: Vec<_> = json
            .lines()
            .filter(|l| l.contains("\"type\":\"row\""))
            .collect();
        rows.join("\n")
    };
    assert_eq!(rows("marked.sas7bdat"), rows("kept.sas7bdat"));
    let id = |name: &str| {
        let said = s.ok(&["show", name, "--table-id"]);
        said[said.find("t1:").unwrap()..].trim().to_string()
    };
    assert_eq!(id("marked.sas7bdat"), id("kept.sas7bdat"));
    assert_ne!(id("marked.sas7bdat"), id("whole.sas7bdat"));
    let same = s.ok(&["diff", "--files", "marked.sas7bdat", "kept.sas7bdat"]);
    assert!(
        same.contains("  rows: 0 added, 0 removed, 0 changed; "),
        "{same}"
    );
    assert!(!same.contains("deleted"), "{same}");
    // Against the file before the rows were deleted, they are the rows that were removed.
    for threads in ["1", "4"] {
        let less = s.ok(&[
            "--threads",
            threads,
            "diff",
            "--files",
            "whole.sas7bdat",
            "marked.sas7bdat",
        ]);
        assert!(
            less.contains("  rows: 0 added, 7 removed, 0 changed; "),
            "{less}"
        );
    }
}

/// A number as an IBM mainframe holds it, which is how a SAS transport file has it.
fn ibm(v: f64) -> [u8; 8] {
    if v == 0.0 {
        return [0; 8];
    }
    let (mut part, mut power) = (v.abs(), 64u8);
    while part >= 1.0 {
        part /= 16.0;
        power += 1
    }
    while part < 1.0 / 16.0 {
        part *= 16.0;
        power -= 1
    }
    let mut out = ((part * 2f64.powi(56)) as u64).to_be_bytes();
    out[0] = power | if v < 0.0 { 0x80 } else { 0 };
    out
}

/// A SAS transport file of version 5: records of 80 bytes, and blanks behind the rows.
fn xpt(table: &Numbers) -> Vec<u8> {
    let record = |text: &str| format!("{text:<80}").into_bytes();
    let header = |name: &str, numbers: &str| {
        record(&format!(
            "HEADER RECORD*******{name:<8}HEADER RECORD!!!!!!!{numbers:0<30}"
        ))
    };
    let mut out = header("LIBRARY", "");
    out.extend(record("SAS     SAS     SASLIB  9.4     X64_10PR"));
    out.extend(record("25DEC26:10:00:00"));
    out.extend(header("MEMBER", "000000000000000001600000000140"));
    out.extend(header("DSCRPTR", ""));
    out.extend(record("SAS     T       SASDATA 9.4     X64_10PR"));
    out.extend(record("25DEC26:10:00:00"));
    out.extend(header("NAMESTR", &format!("{:010}", table.len())));
    for (n, (name, _)) in table.iter().enumerate() {
        let mut d = vec![0; 140];
        d[1] = 1;
        d[5] = 8;
        d[7] = n as u8 + 1;
        d[8..16].copy_from_slice(format!("{name:<8}").as_bytes());
        d[16..64].fill(b' ');
        d[84..88].copy_from_slice(&(n as u32 * 8).to_be_bytes());
        out.extend(d)
    }
    out.resize(out.len().div_ceil(80) * 80, b' ');
    out.extend(header("OBS", ""));
    for row in 0..table[0].1.len() {
        table
            .iter()
            .for_each(|(_, cells)| out.extend(ibm(cells[row])))
    }
    out.resize(out.len().div_ceil(80) * 80, b' ');
    out
}

#[test]
fn sas_transport_files_are_stored_shown_and_compared() {
    let first = numbers(30_000);
    let mut edited = first.clone();
    edited[2].1[12_345] = 61.5;
    let mut shorter = edited.clone();
    for (_, cells) in &mut shorter {
        cells.remove(20_000);
    }
    let versions = [&first, &edited, &shorter].map(xpt).to_vec();
    let s = Sandbox::new();
    commit(&s, "t.xpt", &versions, &[]);
    restores(&s, "t.xpt", &versions);
    let shown = s.ok(&["show", "HEAD~2:t.xpt", "--rows", "12346"]);
    assert!(shown.contains("xpt  30,000 rows, 5 columns"), "{shown}");
    assert!(shown.contains(&first[3].1[12_345].to_string()), "{shown}");
    let changed = s.ok(&["diff", "HEAD~2", "HEAD~1"]);
    assert!(
        changed.contains("  rows: 0 added, 0 removed, 1 changed; "),
        "{changed}"
    );
    assert!(changed.contains("61.5"), "{changed}");
    let removed = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(
        removed.contains("  rows: 0 added, 1 removed, 0 changed; "),
        "{removed}"
    );
    // The same table as a Stata file: no row differs, and it has the same ID.
    fs::write(s.0.join("t.dta"), stata(&shorter)).unwrap();
    let same = s.ok(&["diff", "--files", "t.xpt", "t.dta"]);
    assert!(
        same.contains("  rows: 0 added, 0 removed, 0 changed; "),
        "{same}"
    );
    let id = |name: &str| {
        let said = s.ok(&["show", name, "--table-id"]);
        said[said.find("t1:").unwrap()..].trim().to_string()
    };
    assert_eq!(id("t.xpt"), id("t.dta"));
    // A file with a second table: stored like any file, and not shown as one table.
    let mut two = xpt(&first);
    two.extend(&xpt(&edited)[240..]);
    fs::write(s.0.join("two.xpt"), &two).unwrap();
    let said = s.ok(&["show", "two.xpt"]);
    assert!(
        said.contains("the file holds more than one table"),
        "{said}"
    );
    s.ok(&["add", "two.xpt"]);
    s.ok(&["commit", "-a", "-m", "two tables"]);
    s.ok(&["checkout", "HEAD", "--output", "both", "--", "two.xpt"]);
    assert_eq!(fs::read(s.0.join("both")).unwrap(), two);
}

/// SAS leaves a deleted row in the file and counts it in the header. dvn shows such rows,
/// so it has to say so, to a program as well, and gives the table no ID.
#[test]
fn a_sas_file_with_deleted_rows_says_so() {
    let table = numbers(300);
    let s = Sandbox::new();
    for (name, write) in [("a", sas as fn(&Numbers) -> Vec<u8>), ("b", sas_char)] {
        let name = format!("{name}.sas7bdat");
        let mut file = write(&table);
        let note = "some rows may be marked as deleted, and are shown as well";
        fs::write(s.0.join(&name), &file).unwrap();
        assert!(!s.ok(&["show", &name]).contains(note));
        assert!(
            s.ok(&["show", &name, "--table-id"])
                .contains("table ID: t1:")
        );
        // The subheader with the size of a row: its eighth number counts deleted rows.
        let mark = (0xf7f7_f7f7u64 << 32).to_le_bytes();
        let at = file.windows(8).position(|w| w == mark).unwrap();
        file[at + 56] = 2;
        fs::write(s.0.join(&name), &file).unwrap();
        assert!(s.ok(&["show", &name]).contains(note));
        for limit in ["0", "1000"] {
            let json = s.ok(&["show", &name, "--json", "--limit", limit]);
            let first = json.lines().next().unwrap();
            assert!(
                first.contains(&format!("\"notes\":[\"{note}\"]")),
                "{first}"
            );
        }
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(["show", &name, "--table-id"])
            .current_dir(&s.0)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(said.contains("marks rows as deleted"), "{said}");
    }
}

#[test]
fn sas_and_stata_files_are_compared_with_each_other() {
    let first = numbers(20_000);
    let mut edited = first.clone();
    edited[1].1[11_234] = 61.0;
    let s = Sandbox::new();
    fs::write(s.0.join("a.sas7bdat"), sas(&first)).unwrap();
    fs::write(s.0.join("packed.sas7bdat"), sas_char(&first)).unwrap();
    fs::write(s.0.join("b.dta"), stata(&edited)).unwrap();
    for old in ["a.sas7bdat", "packed.sas7bdat"] {
        for pair in [[old, "b.dta"], ["b.dta", old]] {
            let found = s.ok(&[&["diff", "--files"][..], &pair].concat());
            assert!(
                found.contains("  rows: 0 added, 0 removed, 1 changed; "),
                "{found}"
            );
            assert!(found.contains("\n  1  11,235  ->"), "{found}");
        }
    }
}

#[test]
fn rows_of_compressed_sas_files_are_compared() {
    let first = numbers(60_000);
    let mut edited = first.clone();
    // As many bytes as before, so that the pages behind it stay as they are.
    edited[1].1[41_234] = 61.0;
    let mut shorter = edited.clone();
    for (_, cells) in &mut shorter {
        cells.remove(20_000);
    }
    let mut every = shorter.clone();
    every[1].1.iter_mut().for_each(|month| *month += 100.0);
    let writers = [sas as fn(&Numbers) -> Vec<u8>, sas_char, sas_binary];
    let bytes = |text: &str| text.rfind(" (").map(|at| text[..at].to_string());
    let mut told = Vec::new();
    for (n, write) in writers.into_iter().enumerate() {
        let versions = [&first, &edited, &shorter, &every, &every, &first].map(write);
        let mut versions = versions.to_vec();
        // The last but one is written in another way.
        versions[4] = writers[(n + 1) % 3](&every);
        let s = Sandbox::new();
        commit(&s, "t.sas7bdat", &versions, &[]);
        restores(&s, "t.sas7bdat", &versions);
        let diff = |a: usize, b: usize, more: &[&str]| {
            let revs = [format!("HEAD~{a}"), format!("HEAD~{b}")];
            let out = s.ok(&[&["diff", &revs[0], &revs[1]], more].concat());
            let (line, below) = out.split_once('\n').unwrap();
            // The header counts the pages, and only packed rows of another length change that.
            let below = below.lines().filter(|l| !l.contains("outside its rows"));
            let below: String = below.map(|l| format!("{l}\n")).collect();
            (bytes(line).unwrap(), below)
        };
        let one = diff(5, 4, &[]);
        assert!(
            one.0
                .ends_with("rows: 0 added, 0 removed, 1 changed; 60,000 rows, 5 columns"),
            "{one:?}"
        );
        assert!(
            one.1.contains("\n  1  41,235  ->   10687  14->61"),
            "{one:?}"
        );
        for options in [
            &["--numbers"][..],
            &["--threads", "1", "--memory", "32MiB"],
            &["--threads", "7"],
        ] {
            assert_eq!(diff(5, 4, options), one);
        }
        let gone = diff(4, 3, &[]);
        assert!(
            gone.0
                .contains("0 added, 1 removed, 0 changed; 60,000 -> 59,999 rows")
        );
        assert!(
            gone.1.contains("\n  1  20,001  ---  10333     20"),
            "{gone:?}"
        );
        let all = diff(3, 2, &[]);
        assert!(all.0.contains("0 added, 0 removed, 59,999 changed;"));
        assert!(
            all.1.contains("column month changed in all 59,999 rows"),
            "{all:?}"
        );
        let same = diff(2, 1, &[]);
        assert!(
            same.0.contains("0 added, 0 removed, 0 changed;"),
            "{same:?}"
        );
        assert!(same.1.contains("no row differs"), "{same:?}");
        // The working file against the last commit.
        fs::write(s.0.join("t.sas7bdat"), &versions[1]).unwrap();
        let out = s.ok(&["diff"]);
        let (line, below) = out.split_once('\n').unwrap();
        assert_eq!((bytes(line).unwrap(), below.to_string()), one);
        told.push([one, gone, all]);
    }
    assert_eq!(told[0], told[1]);
    assert_eq!(told[0], told[2]);
}
