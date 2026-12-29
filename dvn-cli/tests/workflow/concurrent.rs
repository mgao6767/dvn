use super::*;

/// Every file below a folder, by its path from there.
fn tree_of(root: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(
        root: &std::path::Path,
        at: &std::path::Path,
        all: &mut std::collections::BTreeMap<String, Vec<u8>>,
    ) {
        for entry in fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, all)
            } else {
                let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                all.insert(name.replace('\\', "/"), fs::read(&path).unwrap());
            }
        }
    }
    let mut all = std::collections::BTreeMap::new();
    walk(root, root, &mut all);
    all
}

/// A service that syncs a folder copies its files one by one, in an order of its own, so
/// another computer can have a history that is partly of one moment and partly of a later
/// one. dvn is not made for that. Whatever it finds there, it must not give wrong data
/// for right: a version comes back as it was committed, or with an error.
#[test]
fn a_history_that_was_copied_at_two_moments_gives_no_wrong_data() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let text = |file: &str, version: usize| -> Vec<u8> {
        let line = |n: usize| format!("{file},{n},{}\n", n * (version + 1) % 97);
        let rows = 2_000 + 500 * version;
        format!(
            "file,row,value\n{}",
            (0..rows).map(line).collect::<String>()
        )
        .into_bytes()
    };
    let mut moments = vec![tree_of(&s.0.join(".dvn"))];
    let mut commits = Vec::new();
    for version in 0..5 {
        for file in ["a.csv", "b.csv"] {
            s.write(file, &text(file, version))
        }
        if version == 0 {
            s.ok(&["add", "--", "a.csv", "b.csv"]);
        }
        s.ok(&["commit", "-a", "-m", &format!("version {version}")]);
        let log = s.ok(&["--json", "log", "--limit", "1"]);
        let line: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        commits.push(line["id"].as_str().unwrap().to_string());
        if version == 2 {
            s.ok(&["gc"]);
        }
        moments.push(tree_of(&s.0.join(".dvn")))
    }
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    let (mut right, mut refused, mut whole) = (0, 0, 0);
    for trial in 0..120 {
        let early = next(moments.len() as u64 - 1) as usize;
        let late = early + 1 + next((moments.len() - early - 1) as u64) as usize;
        // More and more of the later moment, so that some copies are nearly whole.
        let share = 1 + trial % 9;
        let other = Sandbox::new();
        let names: std::collections::BTreeSet<&String> =
            moments[early].keys().chain(moments[late].keys()).collect();
        for name in names {
            let from = if next(10) < share as u64 { late } else { early };
            if let Some(bytes) = moments[from].get(name) {
                let path = other.0.join(".dvn").join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, bytes).unwrap()
            }
        }
        for (version, commit) in commits.iter().enumerate() {
            for file in ["a.csv", "b.csv"] {
                let got = other.run(&["checkout", commit, "--output", "-", "--", file]);
                let said = String::from_utf8_lossy(&got.stderr).to_string();
                match got.status.code() {
                    Some(0) => {
                        assert!(
                            got.stdout == text(file, version),
                            "trial {trial}, moments {early} and {late}: {file} of version {version} came back wrong"
                        );
                        right += 1
                    }
                    Some(2..=5) => {
                        assert!(said.contains("error["), "trial {trial}: {said}");
                        refused += 1
                    }
                    code => panic!("trial {trial}, moments {early} and {late}: {code:?}: {said}"),
                }
            }
        }
        let verified = other.run(&["verify"]);
        let code = verified.status.code();
        assert!(matches!(code, Some(0 | 2..=5)), "trial {trial}: {code:?}");
        if code != Some(0) {
            continue;
        }
        // A history that verify finds whole gives every version that its log lists.
        whole += 1;
        let log = other.ok(&["--json", "log"]);
        for line in log.lines() {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            let Some(id) = line["id"].as_str().filter(|_| line["type"] == "commit") else {
                continue;
            };
            let version = commits.iter().position(|commit| commit == id).unwrap();
            for file in ["a.csv", "b.csv"] {
                let got = other.ok(&["checkout", id, "--output", "-", "--", file]);
                assert!(
                    got.as_bytes() == text(file, version),
                    "trial {trial}: verify passed, and {file} of version {version} is wrong"
                )
            }
        }
    }
    // All of these happen, or the test shows nothing.
    assert!(
        right > 100 && refused > 100 && whole > 5,
        "{right} right, {refused} refused, {whole} whole"
    )
}
