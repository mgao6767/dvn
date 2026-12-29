//! A library caller can keep using one repository after a refusal or cancellation.
use crate::{MergeOptions, Repo, Start};
use std::{
    fs,
    ops::ControlFlow,
    panic::{AssertUnwindSafe, catch_unwind},
};

fn example() -> (tempfile::TempDir, Repo) {
    let dir = tempfile::tempdir().unwrap();
    Repo::init(dir.path()).unwrap();
    let mut repo = Repo::open(dir.path(), true).unwrap();
    fs::write(dir.path().join("data"), "first").unwrap();
    repo.track(&["data".into()], true).unwrap();
    repo.commit("base").unwrap();
    (dir, repo)
}

#[test]
fn a_merge_always_has_its_own_parents() {
    for cancel in [false, true] {
        for same_tree in [false, true] {
            let (dir, mut repo) = example();
            let base = repo.state.tip;
            repo.switch_to(Start::New("topic", None), false).unwrap();
            fs::write(dir.path().join("data"), "other").unwrap();
            repo.commit("other").unwrap();
            if same_tree {
                fs::write(dir.path().join("data"), "first").unwrap();
                repo.commit("undo").unwrap();
            }
            let other = repo.state.tip.unwrap();
            repo.switch_to(Start::Branch("main"), false).unwrap();
            repo.amend().unwrap();
            if cancel {
                let error = repo
                    .commit_with_progress("cancel", 1, 64, |_| ControlFlow::Break(()))
                    .unwrap_err();
                assert_eq!(error.name, "cancelled");
            }
            let options = MergeOptions {
                no_ff: true,
                ..MergeOptions::default()
            };
            repo.merge("topic", options, None).unwrap();
            let merged = repo.commit_obj(repo.state.tip.unwrap()).unwrap();
            assert_eq!(merged.parent, base);
            assert_eq!(merged.merged, [other]);
            assert!(repo.revert("HEAD").is_err());
            fs::write(dir.path().join("data"), "edit").unwrap();
            repo.commit("regular edit").unwrap();
            assert_eq!(repo.reflog().unwrap()[0].what, "commit: regular edit");
        }
    }
}

#[test]
fn an_unchanged_restore_clears_a_pending_amendment() {
    let (dir, mut repo) = example();
    let base = repo.state.tip;
    repo.amend().unwrap();
    repo.restore_worktree(None, &["data".into()]).unwrap();
    fs::write(dir.path().join("data"), "edit").unwrap();
    repo.commit("new").unwrap();
    assert_eq!(
        repo.commit_obj(repo.state.tip.unwrap()).unwrap().parent,
        base
    );
}

#[test]
fn a_cancelled_amendment_does_not_replace_the_parent_on_retry() {
    let (dir, mut repo) = example();
    let base = repo.state.tip;
    repo.amend().unwrap();
    fs::write(dir.path().join("data"), "edit").unwrap();
    let err = repo
        .commit_with_progress("cancel", 1, 64, |_| ControlFlow::Break(()))
        .unwrap_err();
    assert_eq!(err.name, "cancelled");
    repo.commit("new").unwrap();
    assert_eq!(
        repo.commit_obj(repo.state.tip.unwrap()).unwrap().parent,
        base
    );
}

#[test]
fn a_panicking_callback_does_not_change_later_limits() {
    let (dir, mut repo) = example();
    let before = repo.limits;
    fs::write(dir.path().join("data"), "other").unwrap();
    let stopped = catch_unwind(AssertUnwindSafe(|| {
        repo.commit_with_progress("stop", 1, 64, |_| panic!("callback stopped"))
    }));
    assert!(stopped.is_err());
    assert_eq!(repo.limits, before);
}
