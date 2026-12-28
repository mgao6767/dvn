//! Excel workbooks in `diff` and `show`.
use super::*;
use rust_xlsxwriter::{ExcelDateTime, Format, Formula, Workbook};

/// What a cell holds.
#[derive(Clone, Copy)]
enum V<'a> {
    Text(&'a str),
    Number(f64),
    Truth(bool),
    Day(u16, u8, u8),
    /// A formula and its result.
    Formula(&'a str, &'a str),
    Empty,
}
use V::*;
type Sheet<'a> = (&'a str, bool, Vec<Vec<V<'a>>>);

/// A workbook of these sheets, each with its name and whether it is hidden. With `bold`,
/// the first cell is written in another way and holds the same.
fn book(sheets: &[Sheet<'_>], bold: bool) -> Vec<u8> {
    let mut book = Workbook::new();
    let day = Format::new().set_num_format("yyyy-mm-dd");
    for (name, hidden, rows) in sheets {
        let sheet = book.add_worksheet();
        sheet.set_name(*name).unwrap();
        // Excel opens a workbook on a sheet that is not hidden.
        sheet.set_hidden(*hidden);
        sheet.set_active(*name == "Data");
        for (r, row) in rows.iter().enumerate() {
            for (c, value) in row.iter().enumerate() {
                let (r, c) = (r as u32, c as u16);
                match *value {
                    Text(text) if bold && (r, c) == (0, 0) => sheet
                        .write_string_with_format(r, c, text, &Format::new().set_bold())
                        .map(drop),
                    Text(text) => sheet.write_string(r, c, text).map(drop),
                    Number(v) => sheet.write_number(r, c, v).map(drop),
                    Truth(v) => sheet.write_boolean(r, c, v).map(drop),
                    Day(y, m, d) => {
                        let when = ExcelDateTime::from_ymd(y, m, d).unwrap();
                        sheet
                            .write_datetime_with_format(r, c, &when, &day)
                            .map(drop)
                    }
                    Formula(formula, result) => sheet
                        .write_formula(r, c, Formula::new(formula).set_result(result))
                        .map(drop),
                    Empty => Ok(()),
                }
                .unwrap()
            }
        }
    }
    book.save_to_buffer().unwrap()
}
const NAMES: [V<'static>; 6] = [
    Text("firm"),
    Text("name"),
    Text("joined"),
    Text("share"),
    Text("listed"),
    Text("twice"),
];
fn old() -> Vec<Sheet<'static>> {
    let data = vec![
        NAMES.to_vec(),
        vec![
            Number(101.0),
            Text("Acme, Inc"),
            Day(2020, 3, 1),
            Number(0.5),
            Truth(true),
            Formula("=D2*2", "1"),
        ],
        vec![
            Number(102.0),
            Text("007"),
            Day(2021, 7, 15),
            Number(5.0),
            Truth(false),
            Formula("=D3*2", "10"),
        ],
        vec![
            Number(103.0),
            Text("two\nlines"),
            Empty,
            Number(0.1 + 0.2),
            Truth(true),
            Empty,
        ],
        vec![
            Number(104.0),
            Text("Delta"),
            Day(2019, 1, 1),
            Number(2.0),
            Truth(true),
            Formula("=D5*2", "4"),
        ],
    ];
    vec![
        ("Raw", true, vec![vec![Text("kept"), Number(1.0)]]),
        ("Data", false, data),
        (
            "Notes",
            false,
            vec![vec![Text("note")], vec![Text("first")]],
        ),
    ]
}
fn new() -> Vec<Sheet<'static>> {
    let mut sheets = old();
    let data = &mut sheets[1].2;
    data[1][3] = Number(0.75);
    data[1][5] = Formula("=D2*2", "1.5");
    // The same digits, as a text.
    data[2][3] = Text("5");
    data.remove(4);
    data.push(vec![
        Number(105.0),
        Text("Echo"),
        Day(2024, 2, 29),
        Number(1.0),
        Truth(false),
        Formula("=D5*2", "2"),
    ]);
    sheets[2].2[1][0] = Text("second");
    sheets.push(("Extra", false, vec![vec![Number(1.0)]]));
    sheets
}
#[test]
fn the_log_reads_the_named_sheet_even_when_it_moves() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let mut revised = new();
    revised.swap(1, 2);
    for (sheets, message) in [(old(), "received"), (revised, "revised")] {
        fs::write(s.0.join("loans.xlsx"), book(&sheets, false)).unwrap();
        s.ok(&["add", "loans.xlsx"]);
        s.ok(&["commit", "-m", message]);
    }
    let out = s.ok(&[
        "log",
        "--sheet",
        "Data",
        "--key",
        "firm=101",
        "--columns",
        "share",
        "--",
        "loans.xlsx",
    ]);
    assert!(out.contains("0.5 -> 0.75"), "{out}");
}

fn run(s: &Sandbox, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args(args)
        .current_dir(&s.0)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}
fn files(s: &Sandbox) {
    fs::write(s.0.join("old.xlsx"), book(&old(), false)).unwrap();
    fs::write(s.0.join("new.xlsx"), book(&new(), false)).unwrap();
}

#[test]
fn a_sheet_is_compared_row_by_row() {
    let s = Sandbox::new();
    files(&s);
    let pair = ["diff", "--files", "old.xlsx", "new.xlsx", "--width", "200"];
    let keyed = s.ok(&[&pair[..], &["--key", "firm"]].concat());
    let title = keyed.lines().next().unwrap();
    assert!(
        title.contains("rows: 1 added, 1 removed, 2 changed"),
        "{keyed}"
    );
    for part in [
        // A number in full, and a text that reads like one.
        "0.5->0.75",
        "5->'5",
        "2024-02-29",
        "Echo",
        "sheet: Data",
        "other sheets that differ: Notes",
        "sheets that only the new version has: Extra",
        "--sheet NAME",
    ] {
        assert!(keyed.contains(part), "no {part} in\n{keyed}")
    }
    // The hidden sheet is the same, and is not named.
    assert!(!keyed.contains("Raw"), "{keyed}");
    // Without a key the rows are compared where they stand.
    let plain = s.ok(&pair);
    assert!(
        plain.contains("0.5->0.75") && plain.contains("5->'5"),
        "{plain}"
    );
    assert_eq!(plain, s.ok(&[&pair[..], &["--threads", "1"]].concat()));
    let notes = s.ok(&[&pair[..], &["--sheet", "Notes"]].concat());
    assert!(notes.contains("first->second"), "{notes}");
    for line in s.ok(&[&pair[..], &["--json"]].concat()).lines() {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
    let json = s.ok(&[&pair[..], &["--json", "--key", "firm"]].concat());
    assert!(
        json.contains("\"xlsx\"") && json.contains("\"new_row\""),
        "{json}"
    );
}
#[test]
fn a_workbook_that_holds_the_same_is_told_from_one_that_does_not() {
    let s = Sandbox::new();
    fs::write(s.0.join("a.xlsx"), book(&old(), false)).unwrap();
    fs::write(s.0.join("b.xlsx"), book(&old(), true)).unwrap();
    let same = s.ok(&["diff", "--files", "a.xlsx", "b.xlsx"]);
    assert!(
        same.contains("rows: 0 added, 0 removed, 0 changed"),
        "{same}"
    );
    assert!(same.contains("no value differs in any sheet"), "{same}");
    // Only another sheet differs.
    let mut other = old();
    other[2].2[1][0] = Text("second");
    fs::write(s.0.join("c.xlsx"), book(&other, false)).unwrap();
    let rest = s.ok(&["diff", "--files", "a.xlsx", "c.xlsx"]);
    assert!(rest.contains("other sheets that differ: Notes"), "{rest}");
    assert!(rest.contains("no value of this sheet differs"), "{rest}");
    assert!(!rest.contains("in any sheet"), "{rest}")
}
#[test]
fn a_sheet_is_shown() {
    let s = Sandbox::new();
    files(&s);
    let shown = s.ok(&["show", "old.xlsx", "--width", "200"]);
    let title = shown.lines().next().unwrap();
    assert!(
        title.contains("xlsx") && title.contains("4 rows, 6 columns"),
        "{shown}"
    );
    for part in [
        "sheets: Raw, Data (shown), Notes; for another: --sheet NAME",
        "firm",
        "  Acme, Inc  ",
        "2020-03-01",
        "'007",
        "two\\nlines",
        "0.30000000000000004",
        "TRUE",
    ] {
        assert!(shown.contains(part), "no {part} in\n{shown}")
    }
    // A hidden sheet is shown if it is asked for.
    let raw = s.ok(&["show", "old.xlsx", "--sheet", "Raw"]);
    assert!(raw.contains("kept") && raw.contains("Raw (shown)"), "{raw}");
    let some = s.ok(&[
        "show",
        "old.xlsx",
        "--columns",
        "firm,share",
        "--rows",
        "2:3",
    ]);
    assert!(
        some.contains("102") && some.contains("103") && !some.contains("101"),
        "{some}"
    );
    let json = s.ok(&["show", "old.xlsx", "--json"]);
    for line in json.lines() {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
    // A value is given as the cell holds it.
    assert!(
        json.contains("[\"101\",\"Acme, Inc\",\"2020-03-01\""),
        "{json}"
    );
}
#[test]
fn a_sheet_that_does_not_exist_is_an_error() {
    let s = Sandbox::new();
    files(&s);
    fs::write(s.0.join("a.csv"), "x,y\n1,2\n").unwrap();
    fs::write(s.0.join("b.csv"), "x,y\n1,3\n").unwrap();
    for args in [
        &["show", "old.xlsx", "--sheet", "Nope"][..],
        &["diff", "--files", "old.xlsx", "new.xlsx", "--sheet", "Nope"],
    ] {
        let (ok, out, err) = run(&s, args);
        assert!(!ok && out.is_empty(), "{out}");
        assert!(
            err.contains("error[unknown-sheet]") && err.contains("Notes"),
            "{err}"
        )
    }
    for args in [
        &["show", "a.csv", "--sheet", "Data"][..],
        &["diff", "--files", "a.csv", "b.csv", "--sheet", "Data"],
    ] {
        let (ok, _, err) = run(&s, args);
        assert!(!ok && err.contains("error[no-workbook]"), "{err}")
    }
}
/// Two cells at the far ends of a sheet are a grid of billions of cells.
#[test]
fn a_sheet_that_is_too_large_is_refused_at_once() {
    let s = Sandbox::new();
    let far = |value: f64| {
        let mut book = Workbook::new();
        let sheet = book.add_worksheet();
        sheet.write_number(0, 0, value).unwrap();
        sheet.write_number(1_048_575, 16_383, value).unwrap();
        book.save_to_buffer().unwrap()
    };
    fs::write(s.0.join("a.xlsx"), far(1.0)).unwrap();
    fs::write(s.0.join("b.xlsx"), far(2.0)).unwrap();
    let why = "the workbook is larger than dvn reads within its memory limit";
    let found = s.ok(&["diff", "--files", "a.xlsx", "b.xlsx"]);
    assert!(
        found.contains(&format!("rows are not compared: {why}")),
        "{found}"
    );
    let shown = s.ok(&["show", "a.xlsx"]);
    assert!(
        shown.contains(&format!("rows cannot be shown: {why}")),
        "{shown}"
    )
}
#[test]
fn files_that_only_start_like_a_workbook_are_none() {
    let s = Sandbox::new();
    // An archive that holds no workbook, and one that is cut short.
    let mut plain = zip_of("readme.txt", b"nothing");
    fs::write(s.0.join("a.zip"), &plain).unwrap();
    plain[40] ^= 1;
    fs::write(s.0.join("b.zip"), &plain).unwrap();
    let found = s.ok(&["diff", "--files", "a.zip", "b.zip"]);
    assert!(
        found.contains("rows are not compared: the file is not lines of text"),
        "{found}"
    );
    let whole = book(&old(), false);
    fs::write(s.0.join("cut.xlsx"), &whole[..whole.len() / 2]).unwrap();
    fs::write(s.0.join("old.xlsx"), &whole).unwrap();
    let found = s.ok(&["diff", "--files", "old.xlsx", "cut.xlsx"]);
    assert!(
        found.contains("rows are not compared: only one version is an Excel workbook"),
        "{found}"
    );
    // A file that starts as Excel wrote them before 2007, and holds nothing.
    let mut ole = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    ole.resize(4096, 0);
    fs::write(s.0.join("a.xls"), &ole).unwrap();
    ole[100] = 1;
    fs::write(s.0.join("b.xls"), &ole).unwrap();
    let found = s.ok(&["diff", "--files", "a.xls", "b.xls"]);
    assert!(
        found.contains("rows are not compared: the file is not lines of text"),
        "{found}"
    );
    let shown = s.ok(&["show", "a.xls"]);
    assert!(
        shown.contains("this is no table that dvn can read"),
        "{shown}"
    )
}
/// Written by Excel itself, with the cells of `old` and `new`. Their formulas are real, and
/// in `locked.xls` the first one has a password.
const OLD: &[u8] = include_bytes!("old.xls");
const NEW: &[u8] = include_bytes!("new.xls");
const LOCKED: &[u8] = include_bytes!("locked.xls");
/// The same two workbooks as Excel saves them in its binary notation.
#[test]
fn a_binary_workbook_is_read_as_the_others_are() {
    let s = Sandbox::new();
    for (name, bytes) in [
        ("old.xls", OLD),
        ("new.xls", NEW),
        ("old.xlsb", &include_bytes!("old.xlsb")[..]),
        ("new.xlsb", &include_bytes!("new.xlsb")[..]),
    ] {
        fs::write(s.0.join(name), bytes).unwrap()
    }
    let shown = s.ok(&["show", "old.xlsb", "--width", "200"]);
    let title = shown.lines().next().unwrap();
    assert!(
        title.contains("  xlsb  ") && title.contains("4 rows, 6 columns"),
        "{shown}"
    );
    // Cell for cell what the workbook of before 2007 holds.
    let rows = |text: &str| text.lines().skip(1).map(String::from).collect::<Vec<_>>();
    assert_eq!(
        rows(&shown),
        rows(&s.ok(&["show", "old.xls", "--width", "200"]))
    );
    let diff = |kind: &str| {
        let (old, new) = (format!("old.{kind}"), format!("new.{kind}"));
        rows(&s.ok(&[
            "diff", "--files", &old, &new, "--key", "firm", "--width", "200",
        ]))
    };
    assert_eq!(diff("xlsb"), diff("xls"));
    assert!(diff("xlsb").iter().any(|line| line.contains("0.5->0.75")));
    // Kinds of workbooks are compared with each other.
    let across = s.ok(&["diff", "--files", "old.xls", "new.xlsb", "--key", "firm"]);
    assert!(
        across.contains("rows: 1 added, 1 removed, 2 changed"),
        "{across}"
    );
    let notes = s.ok(&["show", "new.xlsb", "--sheet", "Extra"]);
    assert!(notes.contains("xlsb"), "{notes}");
}
#[test]
fn a_workbook_of_before_2007_is_read() {
    let s = Sandbox::new();
    for (name, bytes) in [("old.xls", OLD), ("new.xls", NEW), ("locked.xls", LOCKED)] {
        fs::write(s.0.join(name), bytes).unwrap()
    }
    let pair = ["diff", "--files", "old.xls", "new.xls", "--width", "200"];
    let keyed = s.ok(&[&pair[..], &["--key", "firm"]].concat());
    let title = keyed.lines().next().unwrap();
    assert!(
        title.contains("rows: 1 added, 1 removed, 2 changed"),
        "{keyed}"
    );
    for part in [
        "0.5->0.75",
        "1->1.5",
        "5->'5",
        "2024-02-29",
        "sheet: Data",
        "other sheets that differ: Notes",
        "sheets that only the new version has: Extra",
    ] {
        assert!(keyed.contains(part), "no {part} in\n{keyed}")
    }
    assert!(!keyed.contains("Raw"), "{keyed}");
    let shown = s.ok(&["show", "old.xls", "--width", "200"]);
    let title = shown.lines().next().unwrap();
    assert!(
        title.contains("  xls  ") && title.contains("4 rows, 6 columns"),
        "{shown}"
    );
    for part in [
        "sheets: Raw, Data (shown), Notes; for another: --sheet NAME",
        "  Acme, Inc  ",
        "2020-03-01",
        "'007",
        "two\\nlines",
        "0.30000000000000004",
        "TRUE",
    ] {
        assert!(shown.contains(part), "no {part} in\n{shown}")
    }
    // Both kinds of workbook read the same: these hold the same cells.
    fs::write(s.0.join("old.xlsx"), book(&old(), false)).unwrap();
    fs::write(s.0.join("new.xlsx"), book(&new(), false)).unwrap();
    for pair in [["old.xls", "old.xlsx"], ["new.xlsx", "new.xls"]] {
        let same = s.ok(&["diff", "--files", pair[0], pair[1]]);
        assert!(
            same.contains("rows: 0 added, 0 removed, 0 changed"),
            "{same}"
        );
        assert!(same.contains("no value differs in any sheet"), "{same}")
    }
    let mixed = s.ok(&["diff", "--files", "old.xls", "new.xlsx", "--key", "firm"]);
    assert!(
        mixed.contains("rows: 1 added, 1 removed, 2 changed"),
        "{mixed}"
    );
    let locked = s.ok(&["show", "locked.xls"]);
    assert!(
        locked.contains("rows cannot be shown: the workbook has a password"),
        "{locked}"
    );
    let locked = s.ok(&["diff", "--files", "locked.xls", "old.xls"]);
    let why = "rows are not compared: the old version: the workbook has a password";
    assert!(locked.contains(why), "{locked}");
    for line in s.ok(&[&pair[..], &["--json"]].concat()).lines() {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
}
/// An archive with one file that is stored as it is.
fn zip_of(name: &str, data: &[u8]) -> Vec<u8> {
    let crc = {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        crc.sum()
    };
    let (n, len) = (name.len() as u16, data.len() as u32);
    let mut out = b"PK\x03\x04\x14\0\0\0\0\0\0\0\0\0".to_vec();
    let sizes = |out: &mut Vec<u8>| {
        out.extend(crc.to_le_bytes());
        out.extend(len.to_le_bytes());
        out.extend(len.to_le_bytes());
        out.extend(n.to_le_bytes());
        out.extend([0, 0])
    };
    sizes(&mut out);
    out.extend(name.as_bytes());
    out.extend(data);
    let directory = out.len() as u32;
    out.extend(b"PK\x01\x02\x14\0\x14\0\0\0\0\0\0\0\0\0");
    sizes(&mut out);
    out.extend([0; 12]);
    out.extend(0u32.to_le_bytes());
    out.extend(name.as_bytes());
    let size = out.len() as u32 - directory;
    out.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
    out.extend(size.to_le_bytes());
    out.extend(directory.to_le_bytes());
    out.extend([0, 0]);
    out
}
#[test]
fn versions_of_a_workbook_are_compared_and_restored() {
    let s = Sandbox::new();
    let versions = [book(&old(), false), book(&new(), false)];
    commit(&s, "book.xlsx", &versions, &[]);
    let found = s.ok(&["diff", "HEAD~1", "HEAD", "--key", "firm"]);
    assert!(
        found.contains("rows: 1 added, 1 removed, 2 changed"),
        "{found}"
    );
    // The file on the disk against the last commit.
    fs::write(s.0.join("book.xlsx"), &versions[0]).unwrap();
    let back = s.ok(&["diff", "--key", "firm"]);
    assert!(
        back.contains("rows: 1 added, 1 removed, 2 changed"),
        "{back}"
    );
    let shown = s.ok(&["show", "HEAD:book.xlsx", "--sheet", "Notes"]);
    assert!(shown.contains("second"), "{shown}");
    fs::write(s.0.join("book.xlsx"), &versions[1]).unwrap();
    restores(&s, "book.xlsx", &versions)
}
