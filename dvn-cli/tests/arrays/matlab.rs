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

#[test]
fn a_sparse_matrix_can_be_paged_without_expanding_it() {
    // Level 4 sparse triplets, followed by the dimensions.
    let mut file: Vec<u8> = [2u32, 2, 3, 0, 2]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    file.extend(b"A\0");
    for value in [3f64, 1000000., 2., 10000., 17., 0.] {
        file.extend(value.to_le_bytes());
    }
    let s = Sandbox::new();
    fs::write(s.0.join("large.mat"), file).unwrap();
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
