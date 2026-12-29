use super::*;

/// What is said about a file, for tests of what the rows and the notes are: the line
/// that names it without its name and sizes, and then the table without the numbers of
/// the changes, followed by the notes. Which columns changed is only said where changes
/// were left out. That all of it is printed as it should be is tested by the command.
pub fn told<R>(
    limit: u64,
    width: usize,
    job: impl FnOnce(&mut Report<'_>) -> R,
) -> (R, String, String) {
    let opts = DiffOptions {
        limit: (limit != PAGE).then_some(limit),
        width,
        ..DiffOptions::default()
    };
    let mut out = Vec::new();
    let done = job(&mut Report {
        out: &mut crate::found::Written(&mut out),
        opts: &opts,
        look: Look {
            width,
            color: false,
        },
        head: Head {
            kind: "modified",
            names: (None, "t".into()),
            ids: (None, None),
            profiles: (Profile::Gear, Profile::Gear),
            sizes: (0, 0),
            not_held: None,
        },
        names: &mut Names::default(),
        partial: false,
        refused: None,
        room: 0,
    });
    let out = String::from_utf8(out).unwrap();
    let mut lines: Vec<&str> = out.lines().collect();
    if lines.is_empty() {
        return (done, String::new(), String::new());
    }
    let line = lines.remove(0).strip_prefix("modified  t  ").unwrap();
    let line = line.strip_suffix(" (0 -> 0 bytes)").unwrap().to_string();
    if !out.contains("Next:") {
        lines.retain(|line| !line.starts_with("  changed in: "))
    }
    let mut below = String::new();
    let head = lines
        .iter()
        .position(|line| line.trim_start().starts_with("#  "));
    let mut notes = Vec::new();
    if let Some(head) = head {
        let cut = lines[head].find('#').unwrap() + 1;
        let marked = head > 0 && lines[head - 1].trim_start().starts_with("!  ");
        let start = head - usize::from(marked);
        let row = |line: &&&str| {
            let number = line.get(..cut).unwrap_or("x").trim();
            line.is_char_boundary(cut)
                && number.replace(',', "").parse::<u64>().is_ok()
                && line[cut..].starts_with("  ")
        };
        let end = head + 1 + lines[head + 1..].iter().take_while(row).count();
        for line in &lines[start..end] {
            below.push_str(&format!("{}\n", &line[cut..]))
        }
        notes.extend_from_slice(&lines[..start]);
        notes.extend_from_slice(&lines[end..])
    } else {
        notes = lines
    }
    notes
        .iter()
        .for_each(|note| below.push_str(&format!("{note}\n")));
    (done, line, below)
}

#[test]
fn lists_of_names_come_back_as_they_were() {
    let names = [
        "a", " b ", "x, y", "\"", "\"q\"", "5\" pipe", "", "a=b", "é,", "-1",
    ];
    let names = names.map(String::from).to_vec();
    assert_eq!(split_names(&join(&names)).unwrap(), names);
    assert_eq!(split_names("a, b").unwrap(), ["a", " b"]);
    for wrong in ["", ",", "a,", "\"a", "\"a\"b,c"] {
        assert!(split_names(wrong).is_err(), "{wrong}")
    }
}

#[test]
fn a_name_wins_over_a_number() {
    let names = ["3", "\"b, \"\"c\"\"\"", "2", "x"];
    assert_eq!(named("3", &names), [0]);
    assert_eq!(named("2", &names), [2]);
    assert_eq!(named("4", &names), [3]);
    assert_eq!(named("b, \"c\"", &names), [1]);
    assert!(named("5", &names).is_empty() && named("0", &names).is_empty())
}
