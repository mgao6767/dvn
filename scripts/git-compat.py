"""Compare standalone dvn with the installed Git in disposable local repositories.

    python scripts/git-compat.py target/release/dvn

This is an audit, not a pass/fail compatibility gate. Compare decisions and
file contents, since hashes, wording and the two exit-code schemes differ.
A failed setup step aborts the comparison. No third-party modules required.
"""

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


class Project:
    def __init__(self, binary, path):
        self.binary = binary
        self.path = path

    def attempt(self, *args):
        return subprocess.run([self.binary, *args], cwd=self.path, env=ENV,
                              stdin=subprocess.DEVNULL, capture_output=True, timeout=60)

    def run(self, *args):
        result = self.attempt(*args)
        if result.returncode:
            raise RuntimeError(f"{self.binary} {args}: {result.stderr!r}")
        return result.stdout

    def decision(self, *args):
        result = self.attempt(*args)
        if b"panicked at" in result.stderr or result.returncode < 0:
            return "panic"
        return "refuse" if result.returncode else "accept"

    def change(self, path, value):
        (self.path / path).write_bytes(f"id,value\n1,{value}\n".encode())

    def value(self, path):
        return (self.path / path).read_bytes().split(b",")[-1].strip().decode()

    def commit(self, path, value):
        self.change(path, value)
        self.run("add", "--", path)
        self.run("commit", "-m", value)

    def clone(self):
        name = self.path.with_name(self.path.name + "-copy")
        self.run("clone", str(self.path), str(name))
        return Project(self.binary, name)

    def staged(self, path):
        result = self.attempt("diff", "--staged", "--exit-code", "--", path)
        if result.returncode not in (0, 1):
            raise RuntimeError(result.stderr)
        return ("clean", "staged")[result.returncode]


def basics(p):
    p.commit("a.csv", "first")
    yield "init existing repository", p.decision("init")
    p.run("add", "a.csv")
    yield "commit identical staged content", p.decision("commit", "-m", "repeat")
    p.change("loose.csv", "loose")
    result = p.decision("commit", "-am", "tracked only")
    loose = any(b"loose.csv" in line and b"??" in line for line in p.run("status", "-s").splitlines())
    yield "commit -a with only an untracked file", f"{result}, {'untracked' if loose else 'check status'}"
    yield "tag release/v1", p.decision("tag", "release/v1")
    p.commit("a.csv", "second")
    yield "diff HEAD~1..HEAD", p.decision("diff", "HEAD~1..HEAD")
    p.run("revert", "HEAD")
    yield "revert last edit", p.value("a.csv")


def root_commit(p):
    p.commit("a.csv", "first")
    result = p.decision("revert", "HEAD")
    present = (p.path / "a.csv").exists()
    yield "revert root", f"{result}, file {'present' if present else 'absent'}"


def cases(p):
    p.commit("a.csv", "base")
    p.commit("b.csv", "second")
    for rev in ("HEAD~1", "HEAD^0", "HEAD~1é", "refs/heads/main", "main@{1}", "HEAD~1..HEAD"):
        yield "log " + rev, p.decision("log", "-n", "1", rev)
    yield "log -- .", p.decision("log", "--", ".")
    yield "diff HEAD -- .", p.decision("diff", "HEAD", "--", ".")
    yield "pick HEAD again", p.decision("cherry-pick", "HEAD")
    p.attempt("cherry-pick", "--abort")

    for flag in ("-u", "-A"):
        p.change("a.csv", "new a")
        p.change("b.csv", "new b")
        outcome = p.decision("add", flag, "--", "a.csv")
        yield f"add {flag} -- a.csv", f"{outcome}, b {p.staged('b.csv')}"
        p.run("reset", "--hard", "HEAD")
    p.change("b.csv", "new b")
    result = p.decision("add", "-A", "--", "absent.csv")
    yield "add -A unmatched path", f"{result}, b {p.staged('b.csv')}"
    p.run("reset", "--hard", "HEAD")
    p.change("b.csv", "new b")
    result = p.decision("add", "--", "*.csv")
    yield "add wildcard", f"{result}, b {p.staged('b.csv')}"
    p.run("reset", "--hard", "HEAD")
    p.change("a.csv", "stage")
    p.run("add", "a.csv")
    p.change("a.csv", "later")
    yield "rm --cached with a third version", p.decision("rm", "--cached", "a.csv")
    p.run("restore", "a.csv")
    yield "restore from index", p.value("a.csv")
    for flags in ([], ["-f"]):
        p.change("a.csv", "stage")
        p.run("add", "a.csv")
        p.change("a.csv", "later")
        args = ["checkout", *flags, "--", "a.csv"]
        result = p.decision(*args)
        yield " ".join(args), f"{result}, {p.value('a.csv')}, {p.staged('a.csv')}"
        p.run("reset", "--hard", "HEAD")
    p.change("a.csv", "stage")
    p.run("add", "a.csv")
    p.change("a.csv", "later")
    p.run("stash", "push")
    p.run("stash", "pop", "--index")
    yield "stash pop --index", p.staged("a.csv")
    p.run("reset", "--hard", "HEAD")

    p.run("branch", "topic")
    yield "branch topic/sub beside topic", p.decision("branch", "topic/sub")
    p.run("switch", "topic")
    p.commit("stale.csv", "side")
    p.run("switch", "main")
    local = p.clone()
    local.run("branch", "track", "origin/topic")
    local.run("switch", "track")
    yield "branch from origin/topic then pull", local.decision("pull")
    local.run("switch", "main")
    yield "switch unique remote topic", local.decision("switch", "topic")
    local.run("switch", "main")
    yield "log @{u}", local.decision("log", "-n", "1", "@{u}")
    p.run("branch", "-D", "topic")
    for args in (("pull",), ("pull", "--rebase")):
        result = local.decision(*args, "origin", "topic")
        present = (local.path / "stale.csv").exists()
        yield " ".join(args) + " deleted topic", f"{result}, file {'present' if present else 'absent'}"
        local.run("reset", "--hard", "origin/main")

    local.commit("private.csv", "local")
    local.run("branch", "work")
    local.run("branch", "-u", "origin/main", "work")
    yield "branch -d before upstream has work", local.decision("branch", "-d", "work")
    p.commit("foreign.csv", "remote")
    yield "pull divergent main", local.decision("pull")
    local.run("reset", "--hard", "origin/main")
    local.run("switch", "-c", "scratch")
    local.commit("scratch.csv", "scratch")
    local.run("switch", "main")
    local.run("branch", "-m", "scratch", "renamed")
    yield "log renamed@{1}", local.decision("log", "-n", "1", "renamed@{1}")
    yield "branch -d unique history", local.decision("branch", "-d", "renamed")
    local.run("branch", "sent", "origin/main")
    local.run("branch", "-u", "origin/main", "sent")
    local.run("reset", "--hard", "HEAD~1")
    yield "branch -d when only upstream has tip", local.decision("branch", "-d", "sent")


def undo(p):
    p.commit("a.csv", "base")
    p.commit("a.csv", "second")
    p.run("reset", "--soft", "HEAD~1")
    yield "soft reset", p.staged("a.csv")
    yield "log ORIG_HEAD after reset", p.decision("log", "-n", "1", "ORIG_HEAD")
    p.run("reset", "--mixed", "HEAD")
    yield "mixed reset", p.staged("a.csv")
    p.run("reset", "--hard", "HEAD")
    p.run("switch", "-c", "temp")
    p.run("switch", "main")
    yield "log @{-1}", p.decision("log", "-n", "1", "@{-1}")
    yield "checkout -", p.decision("checkout", "-")


def merges(p):
    p.commit("a.csv", "base")
    p.run("switch", "-c", "edit")
    p.commit("a.csv", "changed")
    p.run("switch", "main")
    (p.path / "a.csv").rename(p.path / "new.csv")
    p.run("add", "-A")
    p.run("commit", "-m", "move")
    result = p.decision("merge", "edit")
    changed = b"changed" in (p.path / "new.csv").read_bytes()
    yield "merge rename with edit", f"{result}, new.csv {'updated' if changed else 'unchanged'}"


def rebase(p):
    p.commit("a.csv", "base")
    p.run("switch", "-c", "topic")
    p.commit("a.csv", "same")
    p.run("switch", "main")
    p.change("a.csv", "same")
    p.run("commit", "-am", "independent")
    p.commit("a.csv", "later")
    for args in (["missing", "topic"], ["--onto", "missing", "main", "topic"]):
        result = p.decision("rebase", *args)
        head = p.run("symbolic-ref", "HEAD").strip().decode().split("/")[-1]
        yield "rebase " + " ".join(args), f"{result}, {head}, {p.value('a.csv')}"
        p.run("switch", "main")
    p.run("switch", "topic")
    yield "rebase already applied edit", p.decision("rebase", "main")


def probe(binary, folder, git):
    folder.mkdir()
    answers = {}
    for scenario in (basics, root_commit, cases, undo, merges, rebase):
        p = Project(binary, folder / scenario.__name__)
        p.path.mkdir()
        p.run("init", *(["-b", "main"] if git else []))
        answers.update(scenario(p))
    return answers


if __name__ == "__main__":
    if len(sys.argv) != 2 or not shutil.which("git"):
        sys.exit(__doc__)
    dvn = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="dvn-compat-") as directory:
        root = Path(directory)
        ENV = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "DVN_"))}
        ENV.update(GIT_CEILING_DIRECTORIES=str(root), GIT_CONFIG_GLOBAL=os.devnull,
                   GIT_CONFIG_NOSYSTEM="1", GIT_AUTHOR_NAME="Test", GIT_COMMITTER_NAME="Test",
                   GIT_AUTHOR_EMAIL="author@example.org", GIT_COMMITTER_EMAIL="test@example.org",
                   GIT_MERGE_AUTOEDIT="no", GIT_EDITOR="true", NO_COLOR="1")
        sys.stdout.reconfigure(errors="backslashreplace")
        print(subprocess.check_output(["git", "--version"], env=ENV, text=True).strip())
        git = probe("git", root / "git", True)
        data = probe(dvn, root / "dvn", False)
        assert git.keys() == data.keys()
        different = sum(git[name] != data[name] for name in git)
        print(f"{len(git)} cases, {different} different answers")
        print("| Case | Git | dvn |\n|---|---|---|")
        for name, answer in git.items():
            print(f"| {name} | {answer} | {data[name]} |")
