use super::*;

#[test]
fn state_preserves_pack_order_and_rejects_duplicates_in_both_directions() {
    use crate::model::State;
    let (first, second) = ([0xff; 32], [0x11; 32]);
    let mut state = State {
        packs: vec![first, second],
        ..State::default()
    };
    // Before optional parts, the last count and the ordered pack IDs end the state.
    let mut bytes = vec![0; 17];
    bytes.extend(2u64.to_le_bytes());
    bytes.extend(first);
    bytes.extend(second);
    assert_eq!(state.encode().unwrap(), bytes);
    assert!(State::decode(&bytes).unwrap() == state);

    // A count that would wrap to two IDs when converted to bytes.
    bytes[17..25].copy_from_slice(&((1u64 << 59) + 2).to_le_bytes());
    assert!(State::decode(&bytes).is_err());

    bytes[17..25].copy_from_slice(&3u64.to_le_bytes());
    bytes.extend(first);
    state.packs.push(first);
    assert!(State::decode(&bytes).is_err());
    assert!(state.encode().is_err());
}

#[test]
fn a_stopped_cherry_pick_validates_the_merge_after_reading_the_sequence() {
    use crate::model::{Merging, Sequence, State};
    let tip = [1; 32];
    let mut state = State::default();
    state.set_tip(Some(tip));
    state.merge = Some(Merging {
        theirs: tip,
        message: "already applied".into(),
        conflicts: Default::default(),
    });
    assert!(state.encode().is_err());
    state.sequence = Some(Sequence {
        from: tip,
        rebase: None,
        done: 0,
        todo: vec![],
        how: vec![],
        now: PICK,
    });
    let bytes = state.encode().unwrap();
    assert!(State::decode(&bytes).unwrap() == state);
    // Without the final sequence part this would be a merge of HEAD with itself.
    let sequence_len = 1 + 8 + 1 + 32 + 8 + 8;
    assert!(State::decode(&bytes[..bytes.len() - sequence_len]).is_err());
}

/// A state with staged files is written in one way.
#[test]
fn a_state_with_an_index_is_pinned() {
    use crate::model::State;
    let (one, file) = ([0x11; 32], [0x33; 32]);
    let mut state = State {
        generation: 7,
        ..State::default()
    };
    state.set_tip(Some(one));
    state.tracked.insert("a.csv".into(), None);
    state.tracked.insert("b.csv".into(), Some((9, 8, 7, 6)));
    let plain = state.encode().unwrap();
    assert!(state.plain());
    // b.csv is staged with a content of its own, and HEAD is on main.
    state.staged.insert("b.csv".into(), file);
    assert!(!state.plain());
    let mut index = 1u64.to_le_bytes().to_vec();
    index.extend(5u32.to_le_bytes());
    index.extend(b"b.csv");
    index.extend(file);
    let mut written = plain.clone();
    written.push(2);
    written.extend((index.len() as u64).to_le_bytes());
    written.extend(&index);
    assert_eq!(state.encode().unwrap(), written);
    let read = State::decode(&written).unwrap();
    assert_eq!(read.staged, state.staged);
    assert_eq!((read.head.as_deref(), read.tip), (Some("main"), Some(one)));
    let framed = frame(b'S', &written).unwrap();
    let text: String = framed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        text,
        include_str!("../../tests/fixtures/state-index.hex").trim()
    );
    // With names it comes after them.
    state.set_head(None, Some(one));
    let both = state.encode().unwrap();
    assert!(both.ends_with(&written[plain.len()..]));
    assert_eq!(State::decode(&both).unwrap().staged, state.staged);
    // An index of nothing is not written, and only a tracked file is staged.
    let mut empty = plain.clone();
    empty.push(2);
    empty.extend(8u64.to_le_bytes());
    empty.extend(0u64.to_le_bytes());
    assert!(State::decode(&empty).is_err());
    state.staged.insert("c.csv".into(), file);
    assert!(state.encode().is_err());
    let mut other = index.clone();
    other[12] = b'c';
    let mut untracked = plain.clone();
    untracked.push(2);
    untracked.extend((other.len() as u64).to_le_bytes());
    untracked.extend(&other);
    assert!(State::decode(&untracked).is_err());
    // What the index holds: the staged content, or else that of the commit.
    state.staged.remove("c.csv");
    let head: crate::model::Tree =
        [("a.csv".to_string(), one), ("gone.csv".to_string(), one)].into();
    assert_eq!(state.indexed(&head, "a.csv"), Some(one));
    assert_eq!(state.indexed(&head, "b.csv"), Some(file));
    assert_eq!(state.indexed(&head, "gone.csv"), None);
    let index = state.index(&head);
    assert_eq!(index.len(), 2);
    let mut again = state.clone();
    again.set_index(&index, &head, &index);
    assert_eq!(again.staged, state.staged);
    assert_eq!(again.tracked, state.tracked);
    again.set_index(&index, &head, &head);
    assert!(again.staged.is_empty() && again.tracked.contains_key("gone.csv"));
    assert!(!again.tracked.contains_key("b.csv"));
}

/// A state with names is written in one way, and one without them as it always was.
#[test]
fn a_state_with_names_is_pinned() {
    use crate::model::State;
    let (one, two) = ([0x11; 32], [0x22; 32]);
    let mut state = State {
        generation: 7,
        ..State::default()
    };
    state.set_tip(Some(one));
    // Before there were names: the generation, the tip, no tracked files and no packs.
    let mut plain = 7u64.to_le_bytes().to_vec();
    plain.push(1);
    plain.extend(one);
    plain.extend([0; 16]);
    assert_eq!(state.encode().unwrap(), plain);
    assert!(State::decode(&plain).unwrap().plain());
    // `HEAD` names the commit and no branch, and two branches have theirs.
    state.set_head(None, Some(two));
    state.refs.insert("refs/heads/side".into(), two);
    let mut names = vec![0u8];
    names.extend(2u64.to_le_bytes());
    for (name, id) in [("refs/heads/main", one), ("refs/heads/side", two)] {
        names.extend((name.len() as u32).to_le_bytes());
        names.extend(name.as_bytes());
        names.extend(id)
    }
    let mut written = 7u64.to_le_bytes().to_vec();
    written.push(1);
    written.extend(two);
    written.extend([0; 16]);
    written.push(1);
    written.extend((names.len() as u64).to_le_bytes());
    written.extend(&names);
    assert_eq!(state.encode().unwrap(), written);
    let read = State::decode(&written).unwrap();
    assert_eq!((read.head.clone(), read.tip), (None, Some(two)));
    assert_eq!(read.refs, state.refs);
    let framed = frame(b'S', &written).unwrap();
    let text: String = framed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        text,
        include_str!("../../tests/fixtures/state-names.hex").trim()
    );
    // A part that is not known, a part twice, and names that need not be written.
    let mut unknown = written.clone();
    unknown.push(9);
    unknown.extend(0u64.to_le_bytes());
    assert!(State::decode(&unknown).is_err());
    let mut twice = written.clone();
    twice.push(1);
    twice.extend((names.len() as u64).to_le_bytes());
    twice.extend(&names);
    assert!(State::decode(&twice).is_err());
    let mut needless = plain.clone();
    let mut main = vec![1u8];
    main.extend(4u32.to_le_bytes());
    main.extend(b"main");
    main.extend(1u64.to_le_bytes());
    main.extend(15u32.to_le_bytes());
    main.extend(b"refs/heads/main");
    main.extend(one);
    needless.push(1);
    needless.extend((main.len() as u64).to_le_bytes());
    needless.extend(&main);
    assert!(State::decode(&needless).is_err());
    // The branch of `HEAD` has the commit of `HEAD`, and a name is one of a known kind.
    state.refs.insert("refs/heads/main".into(), two);
    state.head = Some("main".into());
    state.tip = Some(one);
    assert!(state.encode().is_err());
    for bad in [
        "refs/heads/",
        "refs/tags/v1",
        "refs/heads/a..b",
        "refs/remotes/x",
        "main",
    ] {
        assert!(crate::names::full(bad).is_err(), "{bad}")
    }
    for good in [
        "refs/heads/main",
        "refs/heads/fix/a-1",
        "refs/remotes/origin/main",
    ] {
        assert!(crate::names::full(good).is_ok(), "{good}")
    }
}

/// A commit with two parents is a record of its own kind, written in one way. A commit
/// with one parent is written as it always was.
#[test]
fn a_commit_of_a_merge_is_pinned() {
    use crate::model::Commit;
    let dir = tempfile::tempdir().unwrap();
    let (one, two, tree) = ([0x11; 32], [0x22; 32], [0x33; 32]);
    let mut commit = Commit {
        parent: Some(one),
        merged: vec![two],
        tree,
        time: 1_800_000_000,
        message: "Merge branch 'topic'".into(),
        notes: std::collections::BTreeMap::new(),
    };
    let mut written = 2u64.to_le_bytes().to_vec();
    written.extend(one);
    written.extend(two);
    written.extend(tree);
    written.extend(1_800_000_000i64.to_le_bytes());
    written.extend(20u32.to_le_bytes());
    written.extend(b"Merge branch 'topic'");
    let id = commit.save(dir.path()).unwrap();
    assert_eq!(id, crate::format::id(b'M', &written));
    assert_eq!(get(dir.path(), b'M', id).unwrap(), written);
    let framed = frame(b'M', &written).unwrap();
    let text: String = framed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        text,
        include_str!("../../tests/fixtures/commit-merge.hex").trim()
    );
    let read = Commit::load(dir.path(), id).unwrap();
    assert_eq!((read.parent, &read.merged), (Some(one), &vec![two]));
    assert_eq!(read.parents().collect::<Vec<_>>(), [one, two]);
    // Notes follow as in any commit.
    commit.notes.insert("author".into(), "Ann".into());
    let noted = Commit::load(dir.path(), commit.save(dir.path()).unwrap()).unwrap();
    assert_eq!(noted.notes["author"], "Ann");
    // One parent: the record of before, with the ID of before.
    commit.merged.clear();
    commit.notes.clear();
    let plain = commit.save(dir.path()).unwrap();
    let mut old = vec![1];
    old.extend(one);
    old.extend(&written[72..]);
    assert_eq!(plain, crate::format::id(b'C', &old));
    assert!(Commit::load(dir.path(), plain).unwrap().merged.is_empty());
    // A parent is there once, and a merge has a first parent.
    commit.merged = vec![one];
    assert!(commit.save(dir.path()).is_err());
    commit.merged = vec![two, two];
    assert!(commit.save(dir.path()).is_err());
    commit.merged = vec![two];
    commit.parent = None;
    assert!(commit.save(dir.path()).is_err());
    let mut twice = 2u64.to_le_bytes().to_vec();
    twice.extend(one);
    twice.extend(one);
    twice.extend(&written[72..]);
    let key = put(dir.path(), b'M', &twice).unwrap();
    assert!(Commit::load(dir.path(), key).is_err());
    let mut single = 1u64.to_le_bytes().to_vec();
    single.extend(one);
    single.extend(&written[72..]);
    let key = put(dir.path(), b'M', &single).unwrap();
    assert!(Commit::load(dir.path(), key).is_err());
}

/// The settings of a repository are written in one way.
#[test]
fn a_state_with_settings_is_pinned() {
    use crate::model::State;
    let mut state = State {
        generation: 11,
        ..State::default()
    };
    let plain = state.encode().unwrap();
    let settings = &mut state.settings;
    settings.name = "Ann".into();
    settings.email = "ann@example.org".into();
    let origin = "file:///srv/loans.dvn";
    settings.remotes.insert("origin".into(), origin.into());
    settings
        .remotes
        .insert("backup".into(), "/srv/backup.dvn".into());
    settings
        .upstreams
        .insert("main".into(), ("origin".into(), "main".into()));
    assert!(!state.plain());
    let text = |part: &mut Vec<u8>, text: &str| {
        part.extend((text.len() as u32).to_le_bytes());
        part.extend(text.as_bytes())
    };
    let mut part = vec![0];
    text(&mut part, "Ann");
    text(&mut part, "ann@example.org");
    part.extend(2u64.to_le_bytes());
    for word in ["backup", "/srv/backup.dvn", "origin", origin] {
        text(&mut part, word)
    }
    part.extend(1u64.to_le_bytes());
    for word in ["main", "origin", "main"] {
        text(&mut part, word)
    }
    let mut written = plain.clone();
    written.push(4);
    written.extend((part.len() as u64).to_le_bytes());
    written.extend(&part);
    assert_eq!(state.encode().unwrap(), written);
    assert_eq!(State::decode(&written).unwrap().settings, state.settings);
    let framed = frame(b'S', &written).unwrap();
    let hex: String = framed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        include_str!("../../tests/fixtures/state-settings.hex").trim()
    );
    // It comes last.
    state.staged.insert("a.csv".into(), [0x33; 32]);
    state.tracked.insert("a.csv".into(), None);
    let both = state.encode().unwrap();
    assert!(both.ends_with(&written[plain.len()..]));
    assert_eq!(State::decode(&both).unwrap().settings, state.settings);
    // A bare repository has no index, and a branch follows a remote that is there.
    let mut wrong = state.clone();
    wrong.settings.bare = true;
    assert!(wrong.encode().is_err());
    wrong.tracked.clear();
    wrong.staged.clear();
    let bare = wrong.encode().unwrap();
    assert!(State::decode(&bare).unwrap().settings.bare);
    let mut wrong = state.clone();
    wrong.settings.remotes.remove("origin");
    assert!(wrong.encode().is_err());
    let mut wrong = state.clone();
    wrong.settings.name = "two\nlines".into();
    assert!(wrong.encode().is_err());
    let mut wrong = written.clone();
    let flag = plain.len() + 9;
    wrong[flag] = 2;
    assert!(State::decode(&wrong).is_err());
}

/// A state with a merge that is open is written in one way.
#[test]
fn a_state_with_a_merge_is_pinned() {
    use crate::model::{Merging, State};
    let (one, two) = ([0x11; 32], [0x22; 32]);
    let (base, ours, theirs) = ([0x33; 32], [0x44; 32], [0x55; 32]);
    let mut state = State {
        generation: 9,
        ..State::default()
    };
    state.set_tip(Some(one));
    state.tracked.insert("a.csv".into(), None);
    let plain = state.encode().unwrap();
    let mut conflicts = std::collections::BTreeMap::new();
    conflicts.insert("a.csv".to_string(), [Some(base), Some(ours), Some(theirs)]);
    conflicts.insert("b.csv".to_string(), [None, None, Some(theirs)]);
    state.merge = Some(Merging {
        theirs: two,
        message: "Merge branch 'topic'".into(),
        conflicts,
    });
    assert!(!state.plain());
    let mut part = two.to_vec();
    part.extend(20u32.to_le_bytes());
    part.extend(b"Merge branch 'topic'");
    part.extend(2u64.to_le_bytes());
    part.extend(5u32.to_le_bytes());
    part.extend(b"a.csv");
    for side in [base, ours, theirs] {
        part.push(1);
        part.extend(side)
    }
    part.extend(5u32.to_le_bytes());
    part.extend(b"b.csv");
    part.extend([0, 0, 1]);
    part.extend(theirs);
    let mut written = plain.clone();
    written.push(3);
    written.extend((part.len() as u64).to_le_bytes());
    written.extend(&part);
    assert_eq!(state.encode().unwrap(), written);
    let read = State::decode(&written).unwrap();
    assert_eq!(read.merge, state.merge);
    let framed = frame(b'S', &written).unwrap();
    let text: String = framed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        text,
        include_str!("../../tests/fixtures/state-merge.hex").trim()
    );
    // It comes after the index.
    state.staged.insert("a.csv".into(), theirs);
    let both = state.encode().unwrap();
    assert!(both.ends_with(&written[plain.len()..]));
    assert_eq!(State::decode(&both).unwrap().merge, state.merge);
    // A merge is of two commits, and the two sides of a conflict differ.
    let mut wrong = state.clone();
    wrong.merge.as_mut().unwrap().theirs = one;
    assert!(wrong.encode().is_err());
    let mut wrong = state.clone();
    let sides = [Some(base), Some(ours), Some(ours)];
    wrong
        .merge
        .as_mut()
        .unwrap()
        .conflicts
        .insert("a.csv".into(), sides);
    assert!(wrong.encode().is_err());
    let mut wrong = state.clone();
    wrong.set_tip(None);
    assert!(wrong.encode().is_err());
}

/// A state with a rebase that is under way, and one with a stash, are written in one way.
#[test]
fn a_state_with_a_sequence_and_one_with_a_stash_are_pinned() {
    use crate::model::{Sequence, State};
    let (one, two, three, four) = ([0x11; 32], [0x22; 32], [0x33; 32], [0x44; 32]);
    let hexed = |state: &State| -> String {
        let framed = frame(b'S', &state.encode().unwrap()).unwrap();
        framed.iter().map(|b| format!("{b:02x}")).collect()
    };
    let mut state = State {
        generation: 12,
        head: None,
        ..State::default()
    };
    state.set_tip(Some(one));
    state.refs.insert("refs/heads/topic".into(), two);
    state.tracked.insert("a.csv".into(), None);
    let before = state.encode().unwrap();
    state.sequence = Some(Sequence {
        from: two,
        rebase: Some((Some("topic".into()), four)),
        done: 1,
        todo: vec![three, two],
        how: Vec::new(),
        now: PICK,
    });
    assert!(!state.plain());
    let mut part = vec![2, 1];
    part.extend(5u32.to_le_bytes());
    part.extend(b"topic");
    part.extend(four);
    part.extend(two);
    part.extend(1u64.to_le_bytes());
    part.extend(2u64.to_le_bytes());
    part.extend(three);
    part.extend(two);
    let mut written = before.clone();
    written.push(5);
    written.extend((part.len() as u64).to_le_bytes());
    written.extend(&part);
    assert_eq!(state.encode().unwrap(), written);
    assert_eq!(State::decode(&written).unwrap().sequence, state.sequence);
    assert_eq!(
        hexed(&state),
        include_str!("../../tests/fixtures/state-sequence.hex").trim()
    );
    // A rebase that was told what to do with its commits says so for each of them.
    let mut told = state.clone();
    told.sequence = Some(Sequence {
        from: two,
        rebase: Some((Some("topic".into()), four)),
        done: 1,
        todo: vec![three, two],
        how: vec![SQUASH, EDIT],
        now: PICK,
    });
    let mut part = vec![3, 1];
    part.extend(5u32.to_le_bytes());
    part.extend(b"topic");
    part.extend(four);
    part.extend(two);
    part.extend(1u64.to_le_bytes());
    part.push(PICK);
    part.extend(2u64.to_le_bytes());
    part.push(SQUASH);
    part.extend(three);
    part.push(EDIT);
    part.extend(two);
    let mut steps = before.clone();
    steps.push(5);
    steps.extend((part.len() as u64).to_le_bytes());
    steps.extend(&part);
    assert_eq!(told.encode().unwrap(), steps);
    assert_eq!(State::decode(&steps).unwrap().sequence, told.sequence);
    if std::env::var_os("DVN_BLESS").is_some() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/state-steps.hex"
        );
        std::fs::write(path, hexed(&told) + "\n").unwrap()
    }
    assert_eq!(
        hexed(&told),
        include_str!("../../tests/fixtures/state-steps.hex").trim()
    );
    // Steps that tell nothing are not written, an unknown step is none, and only an
    // open commit has a step of its own.
    let at = steps.len() - 2 * 33;
    let mut wrong = steps.clone();
    (wrong[at], wrong[at + 33]) = (PICK, PICK);
    assert!(State::decode(&wrong).is_err());
    let mut wrong = steps.clone();
    wrong[at] = 4;
    assert!(State::decode(&wrong).is_err());
    let mut wrong = steps.clone();
    wrong[at - 9] = FIXUP;
    assert!(State::decode(&wrong).is_err());
    // Two steps remain. The count must still fit after both of them.
    let mut counts = steps.clone();
    counts[at - 17..at - 9].copy_from_slice(&(u64::MAX - 2).to_le_bytes());
    let mut limit = State::decode(&counts).unwrap();
    assert_eq!(limit.encode().unwrap(), counts);
    limit.sequence.as_mut().unwrap().done += 1;
    assert!(limit.encode().is_err());
    counts[at - 17..at - 9].copy_from_slice(&(u64::MAX - 1).to_le_bytes());
    assert!(State::decode(&counts).is_err());
    // A cherry-pick says only where it began and what is left of it.
    let mut pick = state.clone();
    pick.sequence = None;
    pick.head = Some("topic".into());
    pick.set_tip(Some(two));
    let before = pick.encode().unwrap();
    pick.sequence = Some(Sequence {
        from: two,
        rebase: None,
        done: 0,
        todo: vec![three],
        how: Vec::new(),
        now: PICK,
    });
    let mut part = vec![1];
    part.extend(two);
    part.extend(0u64.to_le_bytes());
    part.extend(1u64.to_le_bytes());
    part.extend(three);
    let mut written = before.clone();
    written.push(5);
    written.extend((part.len() as u64).to_le_bytes());
    written.extend(&part);
    assert_eq!(pick.encode().unwrap(), written);
    assert_eq!(State::decode(&written).unwrap().sequence, pick.sequence);
    // A rebase goes on with HEAD on no branch, and a sequence needs a commit.
    let mut wrong = state.clone();
    wrong.head = Some("topic".into());
    wrong.set_tip(Some(two));
    assert!(wrong.encode().is_err());
    let mut wrong = written.clone();
    let kind = written.len() - part.len();
    wrong[kind] = 3;
    assert!(State::decode(&wrong).is_err());
    // The stash: the commits of what was put aside, the newest first.
    let mut state = State {
        generation: 13,
        ..State::default()
    };
    state.set_tip(Some(one));
    state.tracked.insert("a.csv".into(), None);
    let before = state.encode().unwrap();
    state.stash = vec![three, two];
    assert!(!state.plain());
    let mut written = before.clone();
    written.push(6);
    written.extend(72u64.to_le_bytes());
    written.extend(2u64.to_le_bytes());
    written.extend(three);
    written.extend(two);
    assert_eq!(state.encode().unwrap(), written);
    assert_eq!(State::decode(&written).unwrap().stash, state.stash);
    assert_eq!(
        hexed(&state),
        include_str!("../../tests/fixtures/state-stash.hex").trim()
    );
    // Each commit once, and a part that is there names one at least.
    let mut wrong = state.clone();
    wrong.stash = vec![two, two];
    assert!(wrong.encode().is_err());
    let mut wrong = before.clone();
    wrong.push(6);
    wrong.extend(8u64.to_le_bytes());
    wrong.extend(0u64.to_le_bytes());
    assert!(State::decode(&wrong).is_err());
    // A bare repository has no working files to put aside.
    let mut wrong = state.clone();
    wrong.settings.bare = true;
    wrong.tracked.clear();
    assert!(wrong.encode().is_err());
}

/// A line of the reflog is written in one way.
#[test]
fn a_line_of_the_reflog_is_pinned() {
    use crate::reflog::Entry;
    let entry = Entry {
        old: None,
        new: Some([0x11; 32]),
        time: 1_800_000_000_000_000_000,
        what: "commit (initial): First version".into(),
    };
    let line = entry.line();
    assert_eq!(line, include_str!("../../tests/fixtures/reflog.txt"));
    assert_eq!(Entry::read(line.trim_end_matches('\n')), Some(entry));
    // The file of the reflog of a branch.
    assert_eq!(crate::reflog::file_name("Fix/a_b-1.x"), "=%46ix%2Fa_b-1.x");
    for wrong in [
        "",
        "11 22 1\tx",
        &line.trim_end().replace('\t', " "),
        &line.trim_end().replace("1800", "+1800"),
        &format!("{}\ttwo", line.trim_end()).replace("First", "Fir\u{7}st"),
    ] {
        assert_eq!(Entry::read(wrong), None, "{wrong}");
    }
}
