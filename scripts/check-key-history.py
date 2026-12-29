"""Check a Git tag's row history against independent readings of every export.

    python scripts/check-key-history.py target/release/dvn
"""

import csv
import io
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq


KEY = "001004"
FILES = ("loans.csv", "loans.parquet")


def write(root, rows):
    with (root / FILES[0]).open("w", newline="", encoding="utf-8") as out:
        csv.writer(out).writerows([("loan", "rate"), *rows])
    loans, rates = zip(*rows)
    table = pa.table({"loan": loans, "rate": rates})
    pq.write_table(table, root / FILES[1], row_group_size=1)


def read(name, data):
    if name.endswith(".csv"):
        rows = csv.DictReader(io.StringIO(data.decode("utf-8"), newline=""))
    else:
        rows = pq.read_table(io.BytesIO(data)).to_pylist()
    return [(r["loan"], r["rate"]) for r in rows]


def check_change(lines, old, new):
    expected = []
    if old != new:
        change = "added" if old is None else "removed" if new is None else "changed"
        expected.append((change, old, new))
    changes = [(line["change"], line.get("old"), line.get("new"))
               for line in lines if line["type"] == "row"]
    summary, end = lines[0], lines[-1]
    for kind in ("added", "removed", "changed"):
        if summary[kind] != sum(change == kind for change, _, _ in expected):
            raise ValueError(f"wrong {kind} count for {expected}: {summary}")
    if summary["compared"] != "rows" or changes != expected or not end["complete"]:
        raise ValueError(f"expected {expected}, got {lines}")


def check_file(dvn, name, versions):
    history = []
    previous = None
    for rev, originals in versions:
        data = dvn("checkout", rev, "--output", "-", "--", name)
        if data != originals[name]:
            raise ValueError(f"{name} at {rev} was not restored exactly")
        rows = read(name, data)
        matches = [[key, rate] for key, rate in rows if key == KEY]
        if rev == versions[-1][0]:
            if len(matches) != 2:
                raise ValueError(f"{name}: expected two copies of {KEY}")
            break
        # An absent row differs from both a CSV empty field and a Parquet null.
        (value,) = matches or [None]
        if previous is None:
            old = None
        else:
            before, old = previous
            lines = dvn("diff", "--json", "--key", "loan", before, rev, "--", name)
            check_change(lines, old, value)
        if old != value:
            history.append((rev, {"path": name, "key": {"loan": KEY},
                                  "old": None if old is None else {"rate": old[1]},
                                  "new": None if value is None else {"rate": value[1]}}))
        previous = rev, value

    args = ["--key", f"loan={KEY}", "--columns", "rate", "--", name]
    lines = dvn("log", "--json", "git:submitted", *args)
    found = [(line["id"], line["observation"]) for line in lines if line["type"] == "commit"]
    if found != history[::-1] or lines[-1]["commits"] != len(history) or not lines[-1]["complete"]:
        raise ValueError(f"{name}: expected {history[::-1]}, got {lines}")

    # Only the later, untagged revision has a duplicate.
    error = dvn("log", "--json", *args, status=2)
    if error["error"] != "duplicate-key":
        raise ValueError(error)
    lines = dvn("diff", "--json", "--key", "loan", "HEAD~1", "HEAD", "--", name)
    if lines[0]["changed"] is not None or not any("--key" in s for s in lines[0]["notes"]):
        raise ValueError(f"{name}: expected a duplicate key diagnostic, got {lines}")


def commands(exe, root):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "DVN_"))}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               GIT_AUTHOR_NAME="Test", GIT_AUTHOR_EMAIL="test@example.org",
               GIT_COMMITTER_NAME="Test", GIT_COMMITTER_EMAIL="test@example.org",
               PATH=str(exe.parent) + os.pathsep + os.environ["PATH"])

    def git(*args, status=0):
        p = subprocess.run(["git", *args], cwd=root, env=env, capture_output=True, timeout=60)
        if p.returncode != status:
            raise ValueError(f"git {args} exited {p.returncode}: {p.stderr!r}")

    def dvn(*args, status=0):
        p = subprocess.run([exe, *args], cwd=root, env=env, capture_output=True, timeout=60)
        if p.returncode != status:
            raise ValueError(f"{args} exited {p.returncode}: {p.stderr!r}")
        if status:
            return json.loads(p.stderr)
        if "--json" in args:
            return [json.loads(line) for line in p.stdout.splitlines()]
        return p.stdout

    return env, git, dvn


def commit(dvn, message):
    lines = dvn("commit", "--json", "-m", message)
    # Updating .gitignore can produce notices before the commit.
    (rev,) = [r["id"] for r in lines if r["type"] == "commit" and r["new"]]
    return rev


def run(exe, root):
    _, git, dvn = commands(exe, root)
    git("init", "-q", "-b", "main")
    dvn("init")
    versions = []
    for message, rate in [("first", "3.5"), ("reorder", "3.5"), ("missing", None),
                          ("removed", None), ("correction", "9"), ("withdraw", "3.5"),
                          ("duplicate", "3.5")]:
        rows = [("1004", "5.5")]
        if message != "removed":
            rows.append((KEY, rate))
        if len(versions) % 2:
            rows.reverse()
        if message == "duplicate":
            rows.append((KEY, "1"))
        write(root, rows)
        if not versions:
            dvn("add", *FILES)
        rev = commit(dvn, message)
        if not versions:
            dvn("git", "on")
        git("add", "dvn.lock")
        git("commit", "-q", "-m", message)
        if message == "withdraw":
            git("tag", "submitted")
        versions.append((rev, {name: (root / name).read_bytes() for name in FILES}))
    dvn("fsck")
    for name in FILES:
        check_file(dvn, name, versions)


def check_merge(exe, root, choice):
    # Each side changes the same key. Resolve the lock in Git and ask a
    # fresh clone about the tagged result, without the writer's reflogs.
    writer = root / "writer"
    writer.mkdir()
    env, git, dvn = commands(exe, writer)
    git("init", "-q", "-b", "main")
    dvn("init")
    dvn("init", "--bare", "../data.dvn")
    dvn("remote", "add", "origin", "../data.dvn")

    def save(author, rate):
        env["GIT_AUTHOR_NAME"] = author
        write(writer, [(KEY, rate), ("1004", "5.5")])
        if author == "Base":
            dvn("add", *FILES)
        rev = commit(dvn, author)
        if author == "Base":
            dvn("git", "on")
        git("add", "dvn.lock")
        git("commit", "-q", "-m", author)
        return rev, author, {name: (writer / name).read_bytes() for name in FILES}

    base = save("Base", "3.5")
    git("switch", "-c", "side")
    theirs = save("Alice", "7.5")
    git("switch", "main")
    ours = save("Bob", "6")
    env["GIT_AUTHOR_NAME"] = "Resolver"
    git("merge", "side", status=1)
    git("checkout", "--" + choice, "--", "dvn.lock")
    git("add", "dvn.lock")
    git("commit", "-q", "-m", "resolve")
    git("tag", "result")
    dvn("push")

    git("clone", "-q", ".", "../reader")
    _, _, reader = commands(exe, root / "reader")
    reader("git", "on")
    reader("remote", "add", "origin", "../data.dvn")
    reader("fetch")
    reader("checkout", "--lock")
    selected = ours if choice == "ours" else theirs
    for name in FILES:
        expected = []
        old = None
        for rev, author, files in (base, selected):
            data = reader("checkout", rev, "--output", "-", "--", name)
            if data != files[name]:
                raise ValueError(f"{name}: wrong bytes at {rev}")
            (rate,) = [v for k, v in read(name, data) if k == KEY]
            new = {"rate": rate}
            expected.append((rev, author, old, new))
            old = new
        if (root / "reader" / name).read_bytes() != selected[2][name]:
            raise ValueError(f"{name}: wrong working file after choosing {choice}")
        lines = reader("log", "--json", "git:result", "--key", f"loan={KEY}",
                       "--columns", "rate", "--", name)
        found = [(r["id"], r["author"], r["observation"]["old"], r["observation"]["new"])
                 for r in lines if r["type"] == "commit"]
        if found != expected[::-1] or lines[-1]["commits"] != 2 or not lines[-1]["complete"]:
            raise ValueError(f"{name} ({choice}): expected {expected[::-1]}, got {lines}")
    reader("verify")
    reader("fsck")


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(prefix="dvn-key-history-") as folder:
        run(binary, Path(folder))
    for resolution in ("ours", "theirs"):
        with tempfile.TemporaryDirectory(prefix="dvn-key-merge-") as folder:
            check_merge(binary, Path(folder), resolution)
    print("CSV and Parquet histories and merge authors matched the exported versions")
