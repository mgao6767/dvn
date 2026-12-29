use super::*;

#[test]
fn a_new_order_of_columns_takes_next_to_nothing() {
    for end in ["\n", "\r\n"] {
        let table = panel(80_000);
        let order = [3, 0, 5, 1, 4, 2];
        let moved: Table = table
            .iter()
            .map(|row| order.iter().map(|&n| row[n].clone()).collect())
            .collect();
        let versions = [csv(&table, end), csv(&moved, end)];
        let s = Sandbox::new();
        let added = commit(&s, "panel.csv", &versions, &[]);
        assert!(added[1] < added[0] / 10, "{added:?}");
        restores(&s, "panel.csv", &versions);
    }
}

#[test]
fn a_changed_or_added_column_does_not_store_the_others_again() {
    let table = panel(120_000);
    let mut x = Random(5);
    let mut wider = table.clone();
    for row in &mut wider[1..] {
        row[3] = format!("{}.{:03}", 5 + x.next(300), x.next(1000))
    }
    let mut added = wider.clone();
    for (n, row) in added.iter_mut().enumerate() {
        let cell = if n == 0 {
            "flag".into()
        } else {
            format!("{}", x.next(2))
        };
        row.insert(1, cell)
    }
    // All at once: more rows at the end, rows in between everywhere, and another column.
    let mut all = added.clone();
    all.extend(panel(20_000).split_off(1).into_iter().map(|mut row| {
        row.insert(1, "3".into());
        row
    }));
    for n in (100..100_000).rev().step_by(50) {
        let row = all[n].clone();
        all.insert(n, row)
    }
    for (n, row) in all.iter_mut().enumerate() {
        row.push(if n == 0 { "year".into() } else { "2024".into() })
    }
    let versions = [&table, &wider, &added, &all].map(|t| csv(t, "\n"));
    for options in [&[][..], &["--memory", "32MiB", "--threads", "3"]] {
        let s = Sandbox::new();
        let took = commit(&s, "panel.csv", &versions, options);
        // The first version takes four columns, of which the changed one is a quarter.
        assert!(took[1] < took[0] * 2 / 3, "{took:?}");
        assert!(took[2] < took[0] * 2 / 3, "{took:?}");
        assert!(took[3] < took[0], "{took:?}");
        restores(&s, "panel.csv", &versions);
        s.ok(&["gc"]);
        restores(&s, "panel.csv", &versions);
    }
}

/// What researchers do to a panel between two versions. All rows that stay were there
/// before, so little is new, and the number of threads must not matter.
#[test]
fn a_sample_screen_stores_little_with_any_number_of_threads() {
    let mut table = panel(150_000);
    // Firms enter at different times, and some values are missing.
    let mut x = Random(0x5c4ee);
    let late: Vec<u64> = (0..1250).map(|_| x.next(60)).collect();
    for row in &mut table[1..] {
        if x.next(12) == 0 {
            row[4].clear()
        }
    }
    let keep = |keep: &dyn Fn(usize, &[String]) -> bool| -> Table {
        let rows = table.iter().enumerate();
        let kept = rows.filter(|(n, row)| *n == 0 || keep(n - 1, row));
        kept.map(|(_, row)| row.clone()).collect()
    };
    let later = keep(&|n, _| n as u64 % 120 >= late[n / 120]);
    let complete = keep(&|_, row| !row[4].is_empty());
    let industry = keep(&|n, _| !(n / 120).is_multiple_of(7));
    let block = keep(&|n, _| !(40_000..75_000).contains(&n));
    // A block of rows went and a column was computed again.
    let mut again = block.clone();
    for row in &mut again[1..] {
        row[5] = format!("0.{:06}", x.next(1_000_000))
    }
    let cases = [
        (later, 8),
        (complete, 4),
        (industry, 8),
        (block, 50),
        (again, 2),
    ];
    for (n, (new, part)) in cases.iter().enumerate() {
        let versions = [csv(&table, "\n"), csv(new, "\n")];
        let took = ["1", "3", "24"].map(|threads| {
            let s = Sandbox::new();
            let took = commit(&s, "panel.csv", &versions, &["--threads", threads]);
            restores(&s, "panel.csv", &versions);
            took
        });
        assert!(took[0][1] < took[0][0] / part, "case {n}: {took:?}");
        assert!(took.iter().all(|t| *t == took[0]), "case {n}: {took:?}");
    }
}

/// Workers share out small files whole, and each is stored as if it were alone.
#[test]
fn small_tables_are_stored_the_same_together_and_alone() {
    let table = panel(9000);
    let mut x = Random(0x5a11);
    let rows = table.iter().enumerate();
    let kept = rows.filter(|(n, _)| *n == 0 || x.next(5) > 0);
    let versions = [
        csv(&table, "\n"),
        csv(&kept.map(|(_, row)| row.clone()).collect(), "\n"),
    ];
    assert!(versions[0].len() < 512 << 10);
    let took = ["1", "8"].map(|threads| {
        let s = Sandbox::new();
        s.ok(&["init"]);
        versions.each_ref().map(|version| {
            for n in 0..4u8 {
                // Another first line, so that every file is stored.
                let own = [format!("{n}").as_bytes(), version].concat();
                fs::write(s.0.join(format!("{n}.csv")), own).unwrap()
            }
            let before = s.packs();
            s.ok(&["add", "--", "0.csv", "1.csv", "2.csv", "3.csv"]);
            s.ok(&["--threads", threads, "commit", "-a", "-m", "version"]);
            s.packs() - before
        })
    });
    assert_eq!(took[0], took[1]);
    assert!(took[0][1] < took[0][0] / 4, "{took:?}");
}

#[test]
fn tables_have_the_same_ids_and_packs_every_time() {
    let table = panel(60_000);
    let mut next = table.clone();
    for (n, row) in next.iter_mut().enumerate() {
        row.push(format!("{}", n % 7))
    }
    let versions = [csv(&table, "\n"), csv(&next, "\n")];
    let names = |s: &Sandbox, folder: &str| {
        let files = fs::read_dir(s.0.join(".dvn").join(folder)).unwrap();
        let mut names: Vec<_> = files.map(|f| f.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let first = Sandbox::new();
    commit(&first, "t.csv", &versions, &[]);
    let again = Sandbox::new();
    commit(&again, "t.csv", &versions, &[]);
    assert_eq!(names(&first, "packs"), names(&again, "packs"));
    let limited = Sandbox::new();
    let options = ["--threads", "1", "--memory", "32MiB"];
    commit(&limited, "t.csv", &versions, &options);
    assert_eq!(names(&first, "manifests"), names(&limited, "manifests"));
}

#[test]
fn files_of_fixed_rows_keep_their_columns() {
    let first = numbers(60_000);
    let mut order = first.clone();
    order.rotate_left(2);
    let mut added = order.clone();
    let mut x = Random(9);
    let flags = (0..60_000).map(|_| x.next(2) as f64).collect();
    added.insert(1, ("flag".into(), flags));
    let mut edited = added.clone();
    edited[3].1[41_234] = 7.25;
    let price = edited.iter().position(|(name, _)| name == "price").unwrap();
    edited[price].1[100] = 0.5;
    let mut shorter = edited.clone();
    for (_, cells) in &mut shorter {
        drop(cells.drain(20_000..20_010));
        cells.push(1.0)
    }
    let tables = [first, order, added, edited, shorter];
    for (name, write) in [
        ("t.sas7bdat", sas as fn(&Numbers) -> Vec<u8>),
        ("t.dta", stata),
    ] {
        let versions = tables.each_ref().map(write);
        let s = Sandbox::new();
        let took = commit(&s, name, &versions, &[]);
        println!("{name} {took:?}");
        assert!(took[1] < took[0] / 10, "{name} {took:?}");
        assert!(took[2] < took[0] / 4, "{name} {took:?}");
        assert!(took[3] < took[0] / 20, "{name} {took:?}");
        assert!(took[4] < took[0] / 4, "{name} {took:?}");
        restores(&s, name, &versions);
        let diff = |a: usize, b: usize| s.ok(&["diff", &format!("HEAD~{a}"), &format!("HEAD~{b}")]);
        let moved = diff(4, 3);
        let tags: Vec<&str> = moved
            .lines()
            .find(|l| l.contains("  !"))
            .unwrap()
            .split_whitespace()
            .collect();
        assert!(tags[0] == "!" && tags[1..].contains(&":"), "{moved}");
        let more = diff(3, 2);
        let lines = more.lines().skip_while(|l| !l.contains("  !"));
        let mut lines = lines.map(|line| line.split_whitespace());
        assert!(lines.next().unwrap().eq(["!", "+++"]), "{more}");
        assert!(lines.next().unwrap().any(|name| name == "flag"), "{more}");
        let cells = diff(2, 1);
        assert!(cells.contains("2 changed"), "{cells}");
        assert!(
            cells.contains("price") && cells.contains("->0.5"),
            "{cells}"
        );
        let rows = s.ok(&["diff", "HEAD~1", "HEAD"]);
        assert!(
            rows.contains("1 added") && rows.contains("10 removed"),
            "{rows}"
        );
        s.ok(&["gc"]);
        restores(&s, name, &versions);
    }
}

#[test]
fn columns_are_found_far_into_a_file() {
    // The headers alone do not tell where the rows of these files end.
    let first = numbers(300_000);
    let mut added = first.clone();
    let flags = (0..300_000).map(|n| (n % 3) as f64).collect();
    added.insert(1, ("flag".into(), flags));
    let write = [sas as fn(&Numbers) -> Vec<u8>, stata];
    std::thread::scope(|scope| {
        for (name, write) in ["t.sas7bdat", "t.dta"].into_iter().zip(write) {
            let versions = [&first, &added].map(write);
            scope.spawn(move || {
                let s = Sandbox::new();
                let took = commit(&s, name, &versions, &[]);
                println!("{name} {took:?}");
                assert!(took[1] < took[0] / 5, "{name} {took:?}");
                restores(&s, name, &versions);
            });
        }
    });
}

#[test]
fn a_column_leaves_a_wide_table_that_packs_well() {
    // Copies of whole stretches are short next to such rows, and still far longer than
    // what the columns take.
    let mut x = Random(0x51de);
    let names = ["firm", "month", "flag", "name", "code"];
    let mut first = vec![names.map(String::from).to_vec()];
    for n in 0..40_000u64 {
        first.push(vec![
            format!("{}", 10_000 + n / 120),
            format!("{}-{:02}-28", 1990 + n % 120 / 12, 1 + n % 12),
            format!("{}", x.next(2)),
            format!("{:<260}", format!("Company {}", n / 120)),
            format!("{}", x.next(8)),
        ]);
    }
    let mut fewer = first.clone();
    for row in &mut fewer {
        row.remove(2);
    }
    let versions = [&first, &fewer].map(|t| csv(t, "\n"));
    let s = Sandbox::new();
    let took = commit(&s, "t.csv", &versions, &[]);
    assert!(took[1] < took[0] / 3, "{took:?}");
    restores(&s, "t.csv", &versions);
}

/// What people do to a dataset between two versions: drop years, keep one kind of row, add
/// a variable, or compute one again. Each of it is counted exactly, in every format.
fn filters_and_new_variables(format: &str) {
    // Enough that a block which was dropped is longer than all that is held at once. A
    // workbook is held as a whole, and is slow to write.
    let rows = if format == "xlsx" { 60_000 } else { 300_000 };
    let mut x = Random(0xda7a);
    let kinds = 4;
    let mut cells = [const { Vec::new() }; 6];
    for n in 0..rows {
        let row = [
            1990.0 + (n / 9000) as f64,
            10_000.0 + x.next(3000) as f64,
            x.next(1 << 30) as f64,
            x.next(5000) as f64,
            x.next(kinds) as f64,
            x.next(1 << 30) as f64,
        ];
        cells.iter_mut().zip(row).for_each(|(c, v)| c.push(v))
    }
    let names = ["year", "firm", "shares", "price", "kind", "extra"];
    // Rows that stay, whether a variable is new, and whether one is computed again.
    let make = |keep: &dyn Fn(usize) -> bool, more: bool, again: bool| -> (Numbers, usize) {
        let kept: Vec<usize> = (0..rows).filter(|&n| keep(n)).collect();
        let take = |c: usize| {
            let factor = if again && c == 3 { 7.0 } else { 1.0 };
            let new = if factor > 1.0 { 100_000.0 } else { 0.0 };
            kept.iter().map(|&n| cells[c][n] * factor + new).collect()
        };
        let table = (0..names.len() - usize::from(!more)).map(|c| (names[c].to_string(), take(c)));
        (table.collect(), kept.len())
    };
    let text = |table: &Numbers| {
        let mut out = names[..table.len()].join(",");
        for n in 0..table[0].1.len() {
            let row: Vec<String> = table.iter().map(|c| c.1[n].to_string()).collect();
            out.push('\n');
            out.push_str(&row.join(","))
        }
        out.push('\n');
        out.into_bytes()
    };
    let kind = |n: usize| cells[4][n];
    type Keep<'a> = &'a dyn Fn(usize) -> bool;
    let keeps: [Keep<'_>; 4] = [
        &|n| n >= rows * 3 / 5,
        &|n| kind(n) == 1.0,
        &|n| !(rows * 2 / 5..rows * 23 / 30).contains(&n) && n % 1000 != 7,
        &|_| true,
    ];
    let s = Sandbox::new();
    let write = |name: &str, table: &Numbers| {
        let bytes = match format {
            "csv" => text(table),
            "dta" => stata(table),
            "rds" => packed_rds(table),
            "xlsx" => xlsx(table),
            _ => sas_char(table),
        };
        fs::write(s.0.join(format!("{name}.{format}")), bytes).unwrap()
    };
    write("old", &make(&|_| true, false, false).0);
    for keep in keeps {
        for (more, again) in [(false, false), (true, false), (true, true)] {
            let (table, left) = make(keep, more, again);
            write("new", &table);
            let gone = rows - left;
            let files = [format!("old.{format}"), format!("new.{format}")];
            let diff = |from: usize, to: usize| {
                let args = ["diff", "--files", &files[from], &files[to]];
                let all = s.ok(&args);
                if again {
                    assert_eq!(s.ok(&[&args[..], &["--threads", "1"]].concat()), all);
                }
                all
            };
            let group = |n: usize| match n {
                0..1000 => n.to_string(),
                _ => format!("{},{:03}", n / 1000, n % 1000),
            };
            let changed = group(if again { left } else { 0 });
            let found = diff(0, 1);
            let title = found.lines().next().unwrap_or_default();
            let rows = format!("rows: 0 added, {} removed, {changed} changed", group(gone));
            let same = gone == 0 && !more;
            assert!(
                same || title.contains(&rows),
                "{format}: {title}, not {rows}"
            );
            assert_eq!(title.contains("; columns: extra added"), more, "{title}");
            // And the other way round.
            let found = diff(1, 0);
            let title = found.lines().next().unwrap_or_default();
            let rows = format!("rows: {} added, 0 removed, {changed} changed", group(gone));
            assert!(
                same || title.contains(&rows),
                "{format}: {title}, not {rows}"
            )
        }
    }
}

#[test]
fn filters_and_new_variables_are_counted_exactly_in_text() {
    filters_and_new_variables("csv")
}

#[test]
fn filters_and_new_variables_are_counted_exactly_in_stata() {
    filters_and_new_variables("dta")
}

#[test]
fn filters_and_new_variables_are_counted_exactly_in_r() {
    filters_and_new_variables("rds")
}

#[test]
fn filters_and_new_variables_are_counted_exactly_in_excel() {
    filters_and_new_variables("xlsx")
}

#[test]
fn an_r_file_that_is_not_packed_stores_only_what_changed() {
    let first = numbers(150_000);
    let mut edited = first.clone();
    edited[1].1[41_234] = 61.0;
    let mut shorter = edited.clone();
    for (_, cells) in &mut shorter {
        cells.remove(20_000);
    }
    let mut added = shorter.clone();
    added.insert(
        1,
        (
            "flag".into(),
            (1..150_000).map(|n| (n % 3) as f64).collect(),
        ),
    );
    let tables = [first, edited, shorter, added];
    let versions = tables.each_ref().map(rds);
    let s = Sandbox::new();
    let took = commit(&s, "t.rds", &versions, &[]);
    println!("{took:?}");
    assert!(took[1..].iter().all(|n| *n < took[0] / 10), "{took:?}");
    restores(&s, "t.rds", &versions);
    // The packed file, which does not fit into what is held, says the same.
    let title = |text: &str| text.lines().skip(1).collect::<Vec<_>>().join("\n");
    for n in 1..tables.len() {
        for (name, table) in [("a", &tables[n - 1]), ("b", &tables[n])] {
            fs::write(s.0.join(format!("{name}.rds")), rds(table)).unwrap();
            fs::write(s.0.join(format!("{name}.gz.rds")), packed_rds(table)).unwrap()
        }
        let plain = s.ok(&["diff", "--files", "a.rds", "b.rds", "--threads", "1"]);
        for (old, new) in [("a.gz.rds", "b.gz.rds"), ("a.rds", "b.gz.rds")] {
            let found = s.ok(&["diff", "--files", old, new, "--memory", "64MiB"]);
            assert_eq!(title(&found), title(&plain))
        }
    }
}

#[test]
fn filters_and_new_variables_are_counted_exactly_in_sas() {
    filters_and_new_variables("sas7bdat")
}
