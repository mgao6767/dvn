use super::*;

/// The first five rows are missing, [], [null], [[]] and [[null]].
/// The last has two values in one list, an empty list and a final value.
pub(super) fn lists(last: i32) -> Vec<u8> {
    use parquet::{
        data_type::Int32Type, file::writer::SerializedFileWriter,
        schema::parser::parse_message_type,
    };
    let schema = parse_message_type(
        "message sample {
            optional group values (LIST) {
                repeated group list {
                    optional group element (LIST) {
                        repeated group list { optional int32 element; }
                    }
                }
            }
        }",
    )
    .unwrap();
    let mut out = Vec::new();
    let mut file = SerializedFileWriter::new(&mut out, schema.into(), Default::default()).unwrap();
    let mut group = file.next_row_group().unwrap();
    let mut column = group.next_column().unwrap().unwrap();
    column
        .typed::<Int32Type>()
        .write_batch(
            &[1, 2, last],
            Some(&[0, 1, 2, 3, 4, 5, 5, 3, 5]),
            Some(&[0, 0, 0, 0, 0, 0, 2, 1, 1]),
        )
        .unwrap();
    column.close().unwrap();
    group.close().unwrap();
    file.close().unwrap();
    out
}

#[test]
fn lists_inside_lists_keep_their_boundaries() {
    let s = Sandbox::new();
    let versions = [lists(3), lists(4)];
    commit(&s, "lists.parquet", &versions, &[]);
    restores(&s, "lists.parquet", &versions);
    let changes = s.ok(&["diff", "--json", "--memory", "32MiB", "HEAD~1", "HEAD"]);
    let mut lines = changes
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap());
    assert_eq!(lines.next().unwrap()["changed"], 1, "{changes}");
    let row = lines.next().unwrap();
    assert_eq!(row["old"][0], "[[1,2],[],[3]]");
    assert_eq!(row["new"][0], "[[1,2],[],[4]]");
}

#[test]
fn a_key_crosses_parquet_pages_and_row_groups() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let mut trades = Trades::new(25_000);
    trades.venue[16_384] = "east";
    trades.id[1] = i64::MAX;
    trades.price[22_000] = Some(-1.25);
    fs::write(s.0.join("trades.parquet"), trades.file(9000, true)).unwrap();
    s.ok(&["add", "."]);
    s.ok(&["commit", "-m", "first"]);
    let lookup = |key: &str| {
        let log = s.ok(&[
            "log",
            "--json",
            "--key",
            key,
            "--columns",
            "id,venue",
            "--",
            "trades.parquet",
        ]);
        let first: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        first["observation"]["new"].clone()
    };
    assert_eq!(lookup("venue=east")["id"], "16385");
    assert_eq!(lookup("price=-1.25")["id"], "22001");
    assert_eq!(lookup("id=9223372036854775807")["id"], i64::MAX.to_string());
    assert!(lookup("id=0001").is_null());
    assert!(lookup("price=null").is_null());
}

#[test]
fn rows_of_parquet_files_are_compared() {
    let first = Trades::new(100_000);
    let mut edited = first.clone();
    edited.price[2] = None;
    edited.venue[70_001] = "east";
    let mut shorter = edited.clone();
    shorter.remove(45_000);
    let mut damaged = shorter.file(30_000, true);
    damaged[4..20].fill(0xff);
    let versions = [
        first.file(30_000, true),
        edited.file(30_000, true),
        shorter.file(30_000, true),
        shorter.file(30_000, false),
        shorter.file(99_999, false),
        damaged,
    ];
    let s = Sandbox::new();
    commit(&s, "t.parquet", &versions, &[]);
    restores(&s, "t.parquet", &versions);
    // The sizes at the end of the line are left out.
    let diff = |new: usize, more: &[&str]| {
        let revs = [format!("HEAD~{}", 6 - new), format!("HEAD~{}", 5 - new)];
        let out = s.ok(&[&["diff", "--width", "100", &revs[0], &revs[1]], more].concat());
        let (line, below) = out.split_once('\n').unwrap();
        format!("{}\n{below}", &line[..line.rfind(" (").unwrap()])
    };
    let expected = [
        "modified  t.parquet  rows: 0 added, 0 removed, 2 changed; 100,000 rows, 4 columns\n\
         \x20 changed in: price (1), venue (1)\n\
         \x20 #     row  @@      id  price       venue        tags\n\
         \x20 1       3  ->       3  18.5->null  north        [2]\n\
         \x20 2  70,002  ->   70002  509.25      south->east  [70001]\n",
        "modified  t.parquet  rows: 0 added, 1 removed, 0 changed; 100,000 -> 99,999 rows, 4 columns\n\
         \x20 #     row  @@      id  price  venue  tags\n\
         \x20 1  45,001  ---  45001    250         [45000]\n",
        "modified  t.parquet  rows: 0 added, 0 removed, 0 changed; 99,999 rows, 4 columns\n\
         \x20 stored in another way, with the same values: id (4 of 4 row groups), price (4 of 4), venue (4 of 4), tags (4 of 4)\n",
        "modified  t.parquet  rows: 0 added, 0 removed, 0 changed; 99,999 rows, 4 columns\n\
         \x20 no row differs, but they are in other row groups than before\n",
        "modified  t.parquet  rows: 99,999 (same); 4 columns\n\
         \x20 the row groups differ, so columns were not compared\n\
         \x20 changed rows are not listed: a page is damaged, or stored in a way that dvn does not know\n",
    ];
    for (n, expected) in expected.iter().enumerate() {
        for options in [
            &[][..],
            &["--threads", "1", "--memory", "32MiB"],
            &["--threads", "7", "--memory", "2GiB"],
        ] {
            assert_eq!(diff(n + 1, options), *expected, "{options:?}")
        }
    }
}
