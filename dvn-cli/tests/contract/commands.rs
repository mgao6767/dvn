use super::*;

#[test]
fn every_command_answers_the_same() {
    commands(Record::new(false))
}

#[test]
fn every_command_answers_the_same_in_colour() {
    commands(Record::new(true))
}
pub(super) fn commands(mut r: Record) {
    r.say("Before there is a repository");
    r.run("status");
    r.run("status --json");
    r.run("init");
    r.run("init --json");
    r.run("log");
    r.run("log --json");
    r.run("status");
    r.run("status --json");
    r.run("commit -m nothing");
    r.run("diff");
    r.run("diff HEAD");
    r.say("Files and commits");
    r.write("loans.csv", OLD.as_bytes());
    r.write("sub/notes.txt", b"one\ntwo\n");
    r.write("sub/more/two words.txt", b"text\n");
    r.run("add loans.csv sub");
    r.run("add . --json");
    r.write("one.csv", b"a\n1\n");
    r.run("add one.csv --json");
    r.run("rm --cached --json -- one.csv");
    fs::remove_file(r.s.0.join("one.csv")).unwrap();
    r.run("add nothing-here");
    r.run("status");
    r.run("status --json");
    r.run("commit -m \"first version\"");
    r.run("status");
    r.write("loans.csv", NEW.as_bytes());
    fs::remove_file(r.s.0.join("sub/notes.txt")).unwrap();
    r.write("extra.csv", b"a,b\n1,2\n");
    r.run("add extra.csv");
    r.run("status");
    r.run("status --limit 1");
    r.run("status --json");
    r.run("status --exact");
    r.run("commit -m second");
    r.run("commit -m second");
    r.run("commit -m second --json");
    r.run("commit -m some -- never.csv");
    r.run("commit -m some --");
    r.write("one.csv", b"a\n1\n");
    r.run("commit -m some -- one.csv");
    fs::remove_file(r.s.0.join("one.csv")).unwrap();
    r.run("rm --cached -- sub/notes.txt");
    r.run("rm --cached -- sub/notes.txt");
    r.run("rm --cached --json -- sub/notes.txt");
    r.run("commit -a -m third --json");
    r.write("gvkey.dta", b"new");
    r.run("commit -a -m again");
    r.run("commit -a -m again --json");
    fs::remove_file(r.s.0.join("gvkey.dta")).unwrap();
    r.run("log");
    r.run("log --json");
    r.run("log -n 1");
    r.run("log --limit 1 --json");
    r.run("log --oneline");
    r.run("log -- sub/notes.txt");
    r.run("log -- never.csv");
    r.say("Back in time");
    r.run("checkout HEAD~1 -- .");
    r.run("checkout HEAD~1 --json -- .");
    r.run("checkout HEAD -- .");
    r.run("checkout --force HEAD --json -- .");
    r.run("checkout HEAD~1 --output - -- loans.csv");
    r.run("checkout HEAD~1 --output old.csv -- loans.csv");
    r.run("checkout HEAD~1 --output old.csv -- loans.csv");
    r.run("checkout HEAD~1 --output older.csv --json -- loans.csv");
    r.run("checkout HEAD~7");
    r.run("checkout HEAD -- never.csv");
    r.run("checkout HEAD --");
    r.run("revert HEAD~1");
    r.run("revert HEAD");
    r.run("revert HEAD --json");
    r.say("Care");
    r.run("verify");
    r.run("verify --json");
    r.run("gc --dry-run --json");
    r.run("gc");
    r.run("gc");
    r.run("gc --json");
    r.run("recover");
    r.run("recover --json");
    r.say("From a folder");
    r.write("loans.csv", b"changed\n");
    r.run_in("sub", "status");
    r.run_in("sub", "checkout HEAD -- ../loans.csv");
    r.run_in("sub", "checkout HEAD --json -- ../loans.csv");
    r.check("commands")
}

#[test]
fn branches_answer_the_same() {
    branches(Record::new(false))
}

#[test]
fn branches_answer_the_same_in_colour() {
    branches(Record::new(true))
}
fn branches(mut r: Record) {
    r.run("init");
    r.run("branch");
    r.run("branch --json");
    r.run("symbolic-ref HEAD");
    r.run("symbolic-ref --short HEAD --json");
    r.run("branch early");
    r.write("a.csv", b"id,x\n1,2\n");
    r.write("b.csv", b"id,y\n1,5\n");
    r.run("add a.csv b.csv");
    r.run("commit -m first");
    r.say("Branches");
    r.run("branch");
    r.run("branch work");
    r.run("branch work --json");
    r.run("branch bad..name");
    r.run("branch HEAD");
    r.run("branch extra nothing");
    r.run("branch extra HEAD --json");
    r.run("branch");
    r.run("branch -a --json");
    r.run("branch -m extra spare");
    r.run("branch -m spare work");
    r.run("branch -d spare --json");
    r.run("branch -d main");
    r.run("branch -d never");
    r.say("Going to one");
    r.run("switch work");
    r.run("switch work --json");
    r.run("switch never");
    r.run("switch");
    r.write("a.csv", b"id,x\n1,3\n");
    r.run("commit -a -m second");
    r.write("b.csv", b"id,y\n1,6\n");
    r.run("commit -a -m third");
    r.run("log --oneline");
    r.run("log main..work");
    r.run("log main..work --json");
    r.run("log main --oneline");
    r.run("switch main");
    r.run("switch -c work");
    r.run("branch -d work");
    r.run("switch -c fix work~1 --json");
    r.run("branch");
    r.write("a.csv", b"id,x\n1,9\n");
    r.run("status");
    r.run("switch main");
    r.run("switch main --json");
    r.run("restore a.csv");
    r.run("switch main");
    r.run("branch -d fix");
    r.run("branch -D fix");
    r.say("A commit and no branch");
    r.run("switch --detach work~1");
    r.run("symbolic-ref --short HEAD");
    r.run("symbolic-ref -q HEAD --json");
    r.run("commit -a -m again --json");
    r.run("branch");
    r.run("branch --json");
    r.run("checkout main");
    r.run("checkout work~2 --json");
    r.run("checkout -b study work");
    r.run("branch -D work");
    r.run("branch -m paper");
    r.say("Files of a commit");
    r.run("restore --source HEAD~1 b.csv");
    r.run("status");
    r.run("restore .");
    r.run("restore --source HEAD~2 --json .");
    r.run("restore never.csv");
    r.run("checkout HEAD -- .");
    r.run("checkout --force HEAD -- .");
    r.say("Names of commits");
    r.run("tag v1 main");
    r.run("tag -l");
    r.run("log --oneline");
    r.run("tag -d v1");
    r.run("tag --delete v1");
    r.say("Undoing a commit");
    r.run("revert HEAD~1");
    r.run("log --oneline");
    r.run("revert paper~2");
    r.write("a.csv", b"id,x\n1,4\n");
    r.run("commit -a -m fifth");
    r.run("revert paper~3 --json");
    r.run("revert main");
    r.say("A commit that is left behind");
    r.run("switch --detach");
    r.write("b.csv", b"id,y\n1,7\n");
    r.run("commit -a -m sixth");
    let log = r.s.ok(&["log", "--json", "-n", "1"]);
    let sixth: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    r.run("switch main");
    r.run(&format!("switch -c kept {}", sixth["id"].as_str().unwrap()));
    r.check("branches")
}

#[test]
fn the_index_answers_the_same() {
    index(Record::new(false))
}

#[test]
fn the_index_answers_the_same_in_colour() {
    index(Record::new(true))
}
fn index(mut r: Record) {
    r.run("init");
    r.write("a.csv", b"id,x\n1,2\n");
    r.write("b.csv", b"id,y\n1,5\n");
    r.write("raw/c.csv", b"id,z\n1,7\n");
    r.write("raw/run.log", b"a log\n");
    r.write(".dvnignore", b"*.log\n");
    r.say("What is not tracked");
    r.run("status");
    r.run("status -s");
    r.run("status --json");
    r.say("Staging");
    r.run("add a.csv");
    r.run("add a.csv");
    r.run("add a.csv --json");
    r.run("add raw/run.log");
    r.run("add never.csv");
    r.run("add");
    r.run("status");
    r.run("diff --staged");
    r.run("diff --staged --stat");
    r.run("commit -m first");
    r.write("a.csv", b"id,x\n1,3\n");
    r.run("add -u");
    r.write("a.csv", b"id,x\n1,4\n");
    r.run("status");
    r.run("status -s");
    r.run("status --json");
    r.run("diff");
    r.run("diff --staged");
    r.run("diff --cached --json");
    r.run("diff HEAD");
    r.run("diff --staged HEAD HEAD");
    r.run("add -A");
    r.run("add -A --json");
    r.run("add -A -u");
    r.run("status -s");
    r.say("Taking back what is staged");
    r.run("restore --staged b.csv");
    r.run("restore --staged b.csv");
    r.run("restore --staged --json raw");
    r.run("restore --staged never.csv");
    r.run("reset -- a.csv");
    r.run("status -s");
    r.run("restore a.csv");
    r.run("restore a.csv --json");
    r.run("restore never.csv");
    r.run("status -s");
    r.say("Commits");
    r.run("commit -m none");
    r.run("commit -m none --json");
    r.write("a.csv", b"id,x\n1,5\n");
    r.run("commit -m none");
    r.run("commit -a -m second -- a.csv");
    r.run("commit -a -m second");
    r.run("add b.csv raw");
    r.run("commit -m third --json");
    r.say("Removing");
    r.write("b.csv", b"id,y\n1,6\n");
    r.run("rm b.csv");
    r.run("rm --cached b.csv");
    r.run("status -s");
    r.run("add b.csv");
    r.run("rm raw");
    r.run("rm -r raw");
    r.run("rm -r raw");
    r.write("b.csv", b"id,y\n1,7\n");
    r.run("rm --cached b.csv");
    r.run("rm --cached b.csv --json");
    r.run("rm b.csv");
    r.run("rm -f b.csv --json");
    r.run("status");
    r.run("commit -m fourth");
    r.say("Going back");
    let log = r.s.ok(&["log", "--json", "-n", "1"]);
    let fourth: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    r.run("reset --soft HEAD~1");
    r.run("status -s");
    r.run("reset HEAD~1");
    r.run("reset --mixed HEAD --json");
    r.run("status -s");
    r.run("reset --hard HEAD~1");
    r.run("reset --hard --json");
    r.run("reset --soft --hard");
    r.run("reset --hard -- a.csv");
    r.run("reset never");
    r.run(&format!("reset --hard {}", fourth["id"].as_str().unwrap()));
    r.run("status");
    r.run("log --oneline");
    r.check("index")
}

#[test]
fn merging_answers_the_same() {
    merging(Record::new(false))
}

#[test]
fn merging_answers_the_same_in_colour() {
    merging(Record::new(true))
}

/// The other line is always committed before this one, so that the log has one order
/// whatever second each commit falls into.
fn merging(mut r: Record) {
    r.run("init");
    r.write("a.csv", b"id,x\n1,2\n2,3\n");
    r.write("b.csv", b"id,y\n1,5\n");
    r.write("c.csv", b"id,z\n1,7\n");
    r.run("add .");
    r.run("commit -m base");
    r.run("switch -c topic");
    r.write("a.csv", b"id,x\n1,2\n2,4\n");
    r.write("new.csv", b"id\n1\n");
    r.run("add .");
    r.run("commit -m topic");
    r.run("switch main");
    r.say("Moving forward");
    r.run("merge");
    r.run("merge --ff-only --no-ff topic");
    r.run("merge --continue topic");
    r.run("merge nowhere");
    r.run("merge --continue");
    r.run("merge --abort");
    r.run("merge --ff-only topic");
    r.run("merge topic");
    r.run("merge topic --json");
    r.say("Two lines of commits");
    r.run("switch -c side");
    r.write("a.csv", b"id,x\n1,2\n2,5\n");
    r.run("commit -a -m side");
    r.run("switch main");
    r.write("b.csv", b"id,y\n1,6\n");
    r.run("commit -a -m main");
    r.run("merge --ff-only side");
    r.run("merge side");
    r.run("log -n 2");
    r.run("log --graph -n 1");
    r.run("log --graph --oneline");
    r.run("log -n 1 --json");
    r.run("log --oneline HEAD^2");
    r.run("log --oneline HEAD^3");
    r.run("revert HEAD");
    r.say("Both sides changed a file");
    r.run("switch -c left");
    r.write("a.csv", b"id,x\n1,2\n2,6\n");
    r.write("left.csv", b"id\n1\n");
    r.run("add .");
    r.run("rm c.csv");
    r.run("commit -m left");
    r.run("switch main");
    r.write("a.csv", b"id,x\n1,9\n2,5\n");
    r.write("c.csv", b"id,z\n1,8\n");
    r.run("add c.csv");
    r.run("merge left");
    r.run("commit -a -m right");
    r.write("a.csv", b"not saved\n");
    r.run("merge left");
    r.run("restore a.csv");
    r.write("b.csv", b"id,y\n1,0\n");
    r.run("add b.csv");
    r.run("merge left");
    r.run("restore --staged --worktree b.csv");
    r.run("merge left");
    r.run("merge left --json");
    r.run("status");
    r.run("status -s");
    r.run("status --json");
    r.run("diff");
    r.run("diff --stat --json");
    r.run("diff --staged");
    r.run("diff --exit-code -- b.csv");
    r.run("diff --theirs");
    r.run("diff --ours");
    r.run("diff --base --json -- a.csv");
    r.run("diff --theirs -- b.csv");
    r.run("diff --theirs --ours");
    r.run("commit -m early");
    r.run("commit -a -m early --json");
    r.run("merge --continue");
    r.run("switch left");
    r.run("reset --soft HEAD");
    r.run("restore a.csv");
    r.run("restore --staged a.csv");
    r.run("restore --theirs a.csv");
    r.run("restore --ours a.csv --json");
    r.run("restore --theirs c.csv");
    r.run("restore --ours --theirs a.csv");
    r.say("Settling it");
    r.run("add .");
    r.run("status -s");
    r.write("a.csv", b"id,x\n1,9\n2,6\n");
    r.run("add a.csv");
    r.run("add c.csv --json");
    r.run("status");
    r.run("merge --continue");
    r.run("log -n 1");
    r.run("status");
    r.say("Giving one up");
    r.run("switch -c up");
    r.write("a.csv", b"id,x\n1,0\n");
    r.run("commit -a -m up");
    r.run("switch main");
    r.write("a.csv", b"id,x\n1,1\n");
    r.run("commit -a -m again");
    r.run("merge up -m \"both of them\"");
    r.write("a.csv", b"half done\n");
    r.run("merge --abort");
    r.run("merge --abort --json");
    r.run("status");
    r.run("merge up -m \"both of them\"");
    r.run("merge --abort --json");
    r.run("merge up -m \"both of them\"");
    r.run("reset --hard");
    r.run("merge up -m \"both of them\"");
    r.run("restore --theirs a.csv");
    r.run("add a.csv");
    r.run("commit -m \"theirs it is\"");
    r.run("log --oneline");
    r.run("fsck");
    r.check("merge")
}

#[test]
fn remotes_answer_the_same() {
    remotes(Record::new(false))
}

#[test]
fn remotes_answer_the_same_in_colour() {
    remotes(Record::new(true))
}

/// Ann always commits before Bob, whose commit is the first parent of the merge, so that
/// the log has one order whatever second each commit falls into.
fn remotes(mut r: Record) {
    r.home = "ann";
    r.say("A shared repository and two clones");
    r.run("init --bare shared.dvn");
    r.run("init --bare shared.dvn");
    r.run("clone shared.dvn ann");
    r.run("clone shared.dvn ann");
    r.run_in("ann", "status");
    r.run_in("ann", "push");
    r.write("ann/loans.csv", b"id,amount\n1,100\n2,200\n");
    r.run_in("ann", "add loans.csv");
    r.run_in("ann", "commit -m first");
    r.run_in("ann", "status");
    r.run_in("ann", "push");
    r.run_in("ann", "push --json");
    r.run_in("ann", "status");
    r.run("clone shared.dvn bob");
    r.run("clone --bare shared.dvn mirror.dvn --json");
    r.run("clone shared.dvn");
    r.run("clone nowhere");
    r.run("clone ftp://example.org/loans.dvn");
    r.say("Both change the same row");
    r.write("ann/loans.csv", b"id,amount\n1,100\n2,300\n");
    r.run_in("ann", "commit -a -m \"Ann changes row 2\"");
    r.run_in("ann", "push");
    r.write("bob/loans.csv", b"id,amount\n1,100\n2,250\n");
    r.run_in("bob", "commit -a -m \"Bob changes row 2\"");
    r.run_in("bob", "status");
    r.run_in("bob", "push");
    r.run_in("bob", "push --json");
    r.run_in("bob", "fetch");
    r.run_in("bob", "fetch");
    r.run_in("bob", "fetch --json");
    r.run_in("bob", "status");
    r.run_in("bob", "status --json");
    r.run_in("bob", "pull --ff-only");
    r.run_in("bob", "pull");
    r.run_in("bob", "merge origin/main");
    r.run_in("bob", "pull");
    r.run_in("bob", "status");
    r.write("bob/loans.csv", b"id,amount\n1,100\n2,275\n");
    r.run_in("bob", "add loans.csv");
    r.run_in("bob", "merge --continue");
    r.run_in("bob", "tag agreed");
    r.run_in("bob", "push --tags");
    r.run_in("bob", "push");
    r.run_in("ann", "pull --json");
    r.run_in("ann", "log --oneline");
    r.run_in("bob", "log --oneline");
    r.say("A branch that is new there, and one that goes");
    r.run_in("bob", "switch -c side");
    r.run_in("bob", "push");
    r.run_in("bob", "push origin side");
    r.run_in("bob", "push -u origin side");
    r.run_in("bob", "status");
    r.run_in("ann", "fetch");
    r.run_in("ann", "branch -a");
    r.run_in("bob", "push --delete origin side --json");
    r.run_in("bob", "push --delete origin side");
    r.run_in("bob", "push --delete origin main");
    r.run_in("ann", "fetch");
    r.run_in("ann", "fetch --prune");
    r.run_in("bob", "switch main");
    r.say("Commits that are not here");
    r.write("ann/loans.csv", b"id,amount\n1,100\n2,275\n3,50\n");
    r.run_in("ann", "commit -a -m \"Ann adds a row\"");
    r.run_in("ann", "push");
    r.run_in("bob", "reset --hard HEAD~1");
    r.run_in("bob", "push");
    r.run_in("bob", "pull");
    r.run_in("bob", "reset --hard HEAD~1");
    r.run_in("bob", "push --force");
    r.run_in("ann", "pull");
    r.run_in("ann", "status");
    r.run_in("ann", "push");
    r.say("The names of other repositories");
    r.run_in("bob", "remote");
    r.run_in("bob", "remote -v");
    r.run_in("bob", "remote --json");
    r.run_in("bob", "remote add second ../ann");
    r.run_in("bob", "remote add second ../ann");
    r.run_in("bob", "remote add far ftp://example.org/loans.dvn");
    r.run_in("bob", "remote add a/b ../ann");
    r.run_in("bob", "fetch --all");
    r.run_in("bob", "switch -c second/mine");
    r.run_in("bob", "remote rename second other --json");
    r.run_in("bob", "remote set-url other ../mirror.dvn");
    r.run_in("bob", "remote -v");
    r.run_in("bob", "push other main");
    r.run_in("bob", "remote remove other");
    r.run_in("bob", "remote remove other");
    r.run_in("bob", "fetch other");
    r.say("Who commits");
    r.run_in("bob", "config user.name");
    r.run_in("bob", "config user.name \"Grace Hopper\"");
    r.run_in("bob", "config user.email grace@example.org --json");
    r.run_in("bob", "config user.name");
    r.run_in("bob", "config user.name --json");
    r.run_in("bob", "config --list");
    r.run_in("bob", "config --list --json");
    r.run_in("bob", "config --unset user.name");
    r.run_in("bob", "config --unset user.email --json");
    r.run_in("bob", "config core.bare true");
    r.run_in("bob", "config");
    r.say("A repository without working files");
    r.run_in("shared.dvn", "status");
    r.run_in("shared.dvn", "add .");
    r.run_in("shared.dvn", "log --oneline -n 2");
    r.run_in("shared.dvn", "branch");
    r.run_in("shared.dvn", "tag");
    r.run_in("shared.dvn", "config --list");
    r.run_in("mirror.dvn", "fsck");
    r.check("remote")
}

#[test]
fn damage_is_told_the_same() {
    damage(Record::new(false))
}

#[test]
fn damage_is_told_the_same_in_colour() {
    damage(Record::new(true))
}
fn damage(mut r: Record) {
    r.run("init");
    r.write("a.csv", b"a,b\n1,2\n");
    r.write("b.csv", b"a,b\n3,4\n");
    r.run("add a.csv b.csv");
    r.run("commit -m first");
    let packs = r.s.0.join(".dvn/packs");
    let mut packs = fs::read_dir(packs).unwrap().map(|p| p.unwrap().path());
    let pack = packs.find(|p| p.extension().is_some_and(|e| e == "pack"));
    let pack = pack.unwrap();
    let mut bytes = fs::read(&pack).unwrap();
    // The first byte of the first piece.
    bytes[44] ^= 1;
    fs::write(pack, bytes).unwrap();
    r.run("verify");
    r.run("verify --json");
    r.check("damage")
}
