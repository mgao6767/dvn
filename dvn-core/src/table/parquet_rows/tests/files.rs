use super::*;

#[test]
fn stretches_stay_few() {
    let mut found = Stretches::default();
    let last = 10 * STRETCHES as u64;
    (0..=last).step_by(3).for_each(|n| found.push(n..n + 1));
    assert!(found.rows.len() <= STRETCHES);
    assert_eq!(found.rows[0].start, 0);
    assert!(found.rows.last().unwrap().contains(&(last / 3 * 3)));
    assert!(found.rows.is_sorted_by(|a, b| a.end < b.start));
    let stretches = |rows: &[Range<u64>]| Stretches {
        rows: rows.into(),
        gap: 0,
    };
    let both = stretches(&[1..3, 9..10]).join(stretches(&[2..5, 7..8]));
    assert_eq!(both.rows, [1..5, 7..8, 9..10]);
}

/// Reads the files that DVN_PARQUET lists, a line each: the path, and for each column
/// the checksum of its cells as another program sees them, with a - in front if they may
/// be refused, or - alone for a list. Prints counts only.
#[test]
#[ignore = "needs a list of files"]
fn survey() {
    let list = std::env::var("DVN_PARQUET").expect("DVN_PARQUET names a list");
    let threads: usize = std::env::var("DVN_THREADS").map_or(1, |n| n.parse().unwrap());
    let (mut files, mut good, mut refused, mut wrong) = (0, 0, 0, 0);
    let (mut cells, mut bytes, mut unpacked) = (0u64, 0u64, 0u64);
    let mut time = std::time::Duration::ZERO;
    for (number, line) in std::fs::read_to_string(list).unwrap().lines().enumerate() {
        let mut parts = line.split('|');
        let file = std::fs::read(parts.next().unwrap()).unwrap();
        let sums: Vec<&str> = parts.collect();
        files += 1;
        let known = with(&file, |footer| {
            assert_eq!(footer.columns.len(), sums.len());
            for (n, sum) in sums.iter().enumerate() {
                let c = match Cells::of(footer, n) {
                    Ok(c) => c,
                    Err(_) => {
                        assert_eq!(*sum, "-", "file {number}, column {n}");
                        refused += 1;
                        continue;
                    }
                };
                let (unsure, kind) = (sum.starts_with('-'), c.kind);
                let room = (usize::MAX, LIMIT);
                let mut rows = Rows::new(footer, Mem(&file), vec![c], room);
                let mut crc = flate2::Crc::new();
                let mut row = 0;
                let mut values = Values::new(rows.columns[0].stored);
                let mut failed = false;
                while row < footer.rows && !failed {
                    match rows.next(0, row, STEP, &mut values).unwrap() {
                        Err(_) => failed = true,
                        Ok(count) => {
                            let mut out = vec![vec![0]; count];
                            values.each(&rows.levels, |n, raw| {
                                out[n] = vec![1];
                                match kind {
                                    Kind::OldStamp => {
                                        out[n].extend((raw.time(kind) as i64).to_le_bytes())
                                    }
                                    Kind::Decimal { long: true, .. } => {
                                        out[n].extend(minimal(raw.bytes()))
                                    }
                                    _ if kind.wide() => out[n].extend(raw.bytes()),
                                    _ => out[n].extend(raw.short(kind)),
                                }
                            });
                            for cell in out {
                                crc.update(&(cell.len() as u32).to_le_bytes());
                                crc.update(&cell)
                            }
                            row += count as u64
                        }
                    }
                }
                match failed {
                    true if unsure => refused += 1,
                    false if sum.trim_start_matches('-') == crc.sum().to_string() => good += 1,
                    _ => {
                        wrong += 1;
                        println!("file {number}, column {n}: failed {failed}, {kind:?}")
                    }
                }
            }
            // The speed of what the comparison does, with a worker for each row group.
            let start = std::time::Instant::now();
            let next = std::sync::atomic::AtomicUsize::new(0);
            let done = std::sync::atomic::AtomicU64::new(0);
            std::thread::scope(|scope| {
                for _ in 0..threads {
                    scope.spawn(|| {
                        let columns: Vec<Cells> = (0..footer.columns.len())
                            .filter(|&n| !sums[n].starts_with('-'))
                            .map(|n| Cells::of(footer, n).unwrap())
                            .collect();
                        let room = (32 << 20, LIMIT);
                        let mut rows = Rows::new(footer, Mem(&file), columns, room);
                        let most = (8 << 20) / rows.width().max(1) as u64;
                        let mut into = Vec::new();
                        loop {
                            let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if n >= footer.groups.len() {
                                break;
                            }
                            let (mut row, end) = (rows.starts[n], rows.starts[n + 1]);
                            while row < end {
                                let to = end.min(row + most.min(WINDOW));
                                rows.read(row..to, &mut into).unwrap().unwrap();
                                done.fetch_add(
                                    into.len() as u64,
                                    std::sync::atomic::Ordering::Relaxed,
                                );
                                row = to
                            }
                        }
                    });
                }
            });
            time += start.elapsed();
            unpacked += done.into_inner();
            bytes += file.len() as u64;
            cells += footer.rows * footer.columns.len() as u64
        });
        assert!(known.is_some(), "file {number}")
    }
    println!("{files} files, {good} columns equal, {refused} refused, {wrong} wrong");
    println!("{cells} cells, {bytes} bytes stored, {unpacked} bytes of cells, {time:?}");
    assert_eq!(wrong, 0)
}
