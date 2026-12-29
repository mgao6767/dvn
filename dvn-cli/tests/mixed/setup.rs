use super::*;

// ---- Every order in which a project can be set up ----

#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
    GitInit,
    DvnInit,
    Data,
    GitOn,
    Record,
}

/// Every order of the steps in which each has what it needs.
fn orders() -> Vec<Vec<Step>> {
    use Step::*;
    fn grow(done: &mut Vec<Step>, all: &mut Vec<Vec<Step>>) {
        let left = [GitInit, DvnInit, Data, GitOn, Record];
        let left: Vec<Step> = left.into_iter().filter(|s| !done.contains(s)).collect();
        if left.is_empty() {
            all.push(done.clone())
        }
        for step in left {
            let has = |s| done.contains(&s);
            let possible = match step {
                GitInit | DvnInit => true,
                Data => has(DvnInit),
                GitOn => has(DvnInit) && has(GitInit),
                Record => has(GitInit),
            };
            if possible {
                done.push(step);
                grow(done, all);
                done.pop();
            }
        }
    }
    let mut all = Vec::new();
    grow(&mut Vec::new(), &mut all);
    all
}
fn set_up(w: &World, n: usize, order: &[Step]) {
    let p = w.folder(&format!("order {n}"));
    for step in order {
        match step {
            Step::GitInit => drop(p.git(&["init", "-q", "-b", "main"])),
            Step::DvnInit => drop(p.ok(&["init"])),
            Step::Data => {
                p.write("data/a.csv", A1);
                p.ok(&["add", "data"]);
                p.ok(&["commit", "-a", "-m", "first"]);
            }
            Step::GitOn => drop(p.ok(&["git", "on"])),
            Step::Record => {
                p.write("code.py", "print(1)\n");
                p.record("first")
            }
        }
    }
    let whole = |when: &str| {
        let said = format!("{order:?}, {when}");
        assert!(p.exists(".dvn/FORMAT"), "{said}");
        p.ok(&["verify"]);
        let got = p.ok(&["checkout", "HEAD", "--output", "-", "--", "data/a.csv"]);
        assert_eq!(got.out, A1, "{said}");
        assert_eq!(p.commits(), 1, "{said}");
        // Git takes all else, and nothing of the history.
        p.git(&["add", "-A", "."]);
        let tracked = p.git(&["ls-files"]).out;
        assert!(!tracked.contains(".dvn"), "{said}: {tracked}");
        assert!(
            !p.git(&["status", "--porcelain"]).out.contains(".dvn"),
            "{said}"
        );
    };
    whole("at first");
    // Any command of dvn, and Git cleans around the history.
    p.ok(&["status"]);
    assert!(marked(&p), "{order:?}");
    whole("with the mark");
    p.git(&["clean", "-fdxq"]);
    whole("after git clean -x");
    p.write("code.py", "print(2)\n");
    p.git(&["stash", "--all", "-q"]);
    whole("after git stash --all");
    let popped = p.run_git(&["stash", "pop", "-q"]);
    assert_eq!(popped.code, Some(0), "{order:?}: {}", popped.all);
    whole("after git stash pop");
    p.git(&["commit", "-q", "--allow-empty", "-m", "second"]);
    p.git(&["switch", "-q", "-c", "side"]);
    p.git(&["switch", "-q", "main"]);
    whole("after two switches");
    // Git anew.
    fs::remove_dir_all(p.dir.join(".git")).unwrap();
    p.git(&["init", "-q", "-b", "main"]);
    whole("in a new Git repository");
    p.ok(&["log"]);
    p.git(&["clean", "-fdxq"]);
    whole("after git clean -x in the new one");
}

#[test]
fn every_order_of_setting_up_works() {
    let all = orders();
    // Each of the five steps comes first, last and between in some of them.
    assert_eq!(all.len(), 16, "{all:?}");
    let w = World::new();
    thread::scope(|scope| {
        for (n, order) in all.iter().enumerate() {
            let w = &w;
            scope.spawn(move || set_up(w, n, order));
        }
    })
}
