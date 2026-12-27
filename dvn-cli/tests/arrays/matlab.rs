use super::*;

pub(super) const FILES: [(&str, &[u8]); 4] = [
    ("level4.mat", include_bytes!("level4.mat")),
    ("sparse.mat", include_bytes!("sparse.mat")),
    ("v7.mat", include_bytes!("v7.mat")),
    ("v73.mat", include_bytes!("v73.mat")),
];

#[test]
fn matlab_coordinates_and_values_survive_a_change_of_file_version() {
    for pair in FILES.as_chunks::<2>().0 {
        let s = Sandbox::new();
        let versions = [pair[0].1.to_vec(), pair[1].1.to_vec()];
        commit(&s, "run.mat", &versions, &[]);
        let id = |path: &str| {
            let answer = s.ok(&["show", path, "--table-id"]);
            answer.split_once("table ID: ").unwrap().1.trim().to_owned()
        };
        assert_eq!(id("HEAD~1:run.mat"), id("run.mat"));
        for name in ["HEAD~1:run.mat", "run.mat"] {
            let got = s.ok(&["show", name, "--json", "--limit", "100"]);
            for value in [
                r#"["A","2,3","6"]"#,
                r#"["z.imag","1,2","-2"]"#,
                r#"["label","1","red"]"#,
            ] {
                assert!(got.contains(value), "{name} {got}");
            }
            if pair[0].0 == "v7.mat" {
                for value in [
                    r#"["count","1,1","9007199254740993"]"#,
                    r#"["flag","1,2","false"]"#,
                    r#"["item.price","1,1","11"]"#,
                    r#"["names{1,2}","1","cd"]"#,
                    "empty (0 x 3)",
                ] {
                    assert!(got.contains(value), "{name} {got}");
                }
            }
        }
        let diff = s.ok(&["diff", "HEAD~1", "HEAD"]);
        assert!(diff.contains("0 added, 0 removed, 0 changed"), "{diff}");
        restores(&s, "run.mat", &versions);
    }
}

#[test]
fn text_in_the_same_slot_is_compared_by_value() {
    let s = Sandbox::new();
    let old = FILES[0].1.to_vec();
    let mut new = old.clone();
    let at = old.windows(3).position(|b| b == b"red").unwrap();
    new[at..at + 3].copy_from_slice(b"new");
    commit(&s, "text.mat", &[old, new], &[]);
    let diff = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(
        diff.contains("1 changed") && diff.contains("red->new"),
        "{diff}"
    );
}

fn sparse(rows: u32, value: f64) -> Vec<u8> {
    // Level 4 sparse triplets, followed by the dimensions.
    let mut file: Vec<u8> = [2u32, 2, 3, 0, 2]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    file.extend(b"A\0");
    for value in [3f64, f64::from(rows), 2., 10000., value, 0.] {
        file.extend(value.to_le_bytes());
    }
    file
}

#[test]
fn a_sparse_matrix_can_be_paged_without_expanding_it() {
    let s = Sandbox::new();
    fs::write(s.0.join("large.mat"), sparse(1_000_000, 17.)).unwrap();
    let got = s.ok(&["show", "large.mat", "--rows", "1000002:1000004", "--json"]);
    for expected in [
        r#""rows":10000000000"#,
        r#"["A","2,2","0"]"#,
        r#"["A","3,2","17"]"#,
        r#"["A","4,2","0"]"#,
    ] {
        assert!(got.contains(expected), "{got}");
    }
}

#[test]
fn a_sparse_diff_visits_stored_values_and_lists_only_the_requested_rows() {
    let s = Sandbox::new();
    for (path, rows, value) in [
        ("old.mat", 1_000_000, 17.),
        ("edit.mat", 1_000_000, 15.),
        ("big.mat", 1_000_001, 15.),
    ] {
        fs::write(s.0.join(path), sparse(rows, value)).unwrap();
    }
    let got = s.ok(&[
        "diff", "--files", "old.mat", "edit.mat", "--json", "--limit", "2",
    ]);
    for expected in [
        r#""changed":1"#,
        r#""old_row":1000003,"new_row":1000003"#,
        r#""old":["A","3,2","17"],"new":["A","3,2","15"]"#,
    ] {
        assert!(got.contains(expected), "{got}");
    }
    // A change of shape removes the old grid and adds the new one. Page
    // across the boundary, then look up the stored value in the second grid.
    let page = |range| {
        s.ok(&[
            "diff",
            "--files",
            "old.mat",
            "big.mat",
            "--json",
            "--changes",
            range,
            "--limit",
            "2",
        ])
    };
    let got = page("10000000000:10000000002");
    for expected in [
        r#""added":10000010000,"removed":10000000000,"changed":0"#,
        r#""matching":20000010000,"shown":2"#,
        r#""n":10000000000,"change":"removed","old_row":10000000000"#,
        r#""old":["A","1000000,10000","0"]"#,
        r#""n":10000000001,"change":"added","new_row":1"#,
        r#""new":["A","1,1","0"]"#,
        r#""complete":false"#,
    ] {
        assert!(got.contains(expected), "{got}");
    }
    let got = page("10001000004:10001000004");
    assert!(got.contains(r#""new":["A","3,2","15"]"#), "{got}");
}

#[test]
fn the_variable_name_alone_cannot_identify_a_sample() {
    let s = Sandbox::new();
    fs::write(s.0.join("a.mat"), sparse(100_000, 2.)).unwrap();
    fs::write(s.0.join("b.mat"), sparse(100_000, 3.)).unwrap();
    for numbers in [false, true] {
        let mut args = vec![
            "diff", "--files", "a.mat", "b.mat", "--key", "variable", "--memory", "32MiB",
            "--json", "--limit", "1",
        ];
        if numbers {
            args.push("--key-numbers")
        }
        let got = s.ok(&args);
        for expected in [
            "rows 1 and 2 of the old version",
            "999,999,998 more repeat one",
            r#""different":true"#,
        ] {
            assert!(got.contains(expected), "{got}");
        }
    }
}

#[test]
fn numeric_variable_names_can_repeat_across_arrays() {
    let s = Sandbox::new();
    for (path, value) in [("a.mat", 1f64), ("b.mat", 2.)] {
        let mut file = Vec::new();
        for (name, n) in [("01", 1), ("1", 1), ("x", 3)] {
            for word in [0, n, 1, 0, name.len() as u32 + 1] {
                file.extend(word.to_le_bytes());
            }
            file.extend(name.bytes());
            file.push(0);
            for _ in 0..n {
                file.extend(value.to_le_bytes());
            }
        }
        fs::write(s.0.join(path), file).unwrap();
    }
    let mut args = vec![
        "diff", "--files", "a.mat", "b.mat", "--key", "variable", "--json",
    ];
    let got = s.ok(&args);
    assert!(got.contains("rows 3 and 4 of the old version"), "{got}");
    assert!(got.contains("1 more repeat one"), "{got}");
    args.push("--key-numbers");
    let got = s.ok(&args);
    assert!(got.contains("rows 1 and 2 of the old version"), "{got}");
    assert!(got.contains("2 more repeat one"), "{got}");
}

#[test]
fn function_handles_show_their_saved_description() {
    let s = Sandbox::new();
    fs::write(s.0.join("task.mat"), include_bytes!("handle.mat")).unwrap();
    let got = s.ok(&["show", "task.mat", "--json"]);
    assert!(got.contains(r#"["task.function","1","measure"]"#), "{got}");
}

#[test]
fn dense_arrays_larger_than_the_budget_can_be_paged_in_mixed_workspaces() {
    let s = Sandbox::new();
    for (path, compressed) in [
        ("dense.mat", true),
        ("plain.mat", false),
        ("old.mat", false),
    ] {
        let mut file = include_bytes!("dense.mat").to_vec();
        if path == "old.mat" {
            file = [50u32, 3, 2000000, 0, 2]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            file.extend(b"A\0");
            file.resize(file.len() + 6_000_000, 0);
            *file.last_mut().unwrap() = 42;
            file.extend([51u32, 1, 3, 0, 6].into_iter().flat_map(u32::to_le_bytes));
            file.extend(b"title\0run");
        } else if !compressed {
            use std::io::Read;
            let mut unpacked = file[..128].to_vec();
            let mut data = &file[128..];
            while !data.is_empty() {
                let n = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
                flate2::read::ZlibDecoder::new(&data[8..8 + n])
                    .read_to_end(&mut unpacked)
                    .unwrap();
                data = &data[8 + n..];
            }
            file = unpacked;
        }
        fs::write(s.0.join(path), file).unwrap();
        let got = s.ok(&[
            "--memory",
            "32",
            "show",
            path,
            "--rows",
            "6000000:6000001",
            "--json",
        ]);
        for expected in [r#"["A","3,2000000","42"]"#, r#"["title","1","run"]"#] {
            assert!(got.contains(expected), "{path} {got}");
        }
    }
}

#[test]
fn duplicate_matlab_fields_keep_their_distinct_values() {
    let s = Sandbox::new();
    let mut bytes = include_bytes!("handle.mat").to_vec();
    let at = bytes.windows(8).position(|v| v == b"function").unwrap();
    bytes[at..at + 8].copy_from_slice(b"type\0\0\0\0");
    fs::write(s.0.join("duplicate.mat"), bytes).unwrap();
    let got = s.ok(&["show", "duplicate.mat", "--json"]);
    for v in [
        r#"["task.type","1","measure"]"#,
        r#"["task._1_type","1","simple"]"#,
    ] {
        assert!(got.contains(v), "{got}");
    }
}
