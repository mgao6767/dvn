"""Check a Git tag's row history against independent readings of every export.

    python scripts/check-key-history.py target/release/dvn
"""

import csv
import io
import sys
import tempfile
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.parquet as pq

from git_project import clone, commands, commit, graph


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


class Save(NamedTuple):
    rev: str
    author: str
    files: dict[str, bytes]


def check_merge(exe, root, choice, resolution):
    # Each side changes the same key. Resolve the lock in Git and ask a
    # fresh clone about the tagged result, without the writer's reflogs.
    writer = root / "writer"
    writer.mkdir()
    env, git, dvn = commands(exe, writer)
    git("init", "-q", "-b", "main")
    dvn("init")
    dvn("init", "--bare", "../data.dvn")
    dvn("remote", "add", "origin", "../data.dvn")

    other = ("1004", "5.5")

    def snapshot(message):
        rev = commit(dvn, message)
        files = {name: (writer / name).read_bytes() for name in FILES}
        return Save(rev, env["GIT_AUTHOR_NAME"], files)

    def save(author, rows, *, first=False):
        env["GIT_AUTHOR_NAME"] = author
        write(writer, rows)
        if first:
            dvn("add", *FILES)
        saved = snapshot(author)
        if first:
            dvn("git", "on")
        git("add", "dvn.lock")
        git("commit", "-q", "-m", author)
        return saved

    base = save("Base", [(KEY, "3.5"), other], first=True)
    converge = resolution == "converge"
    alice = [(KEY, "7.5"), other]
    bob = [(KEY, "6"), other]
    if converge:
        alice = [(KEY, "6"), ("1004", "8.5")]
        bob = [(KEY, "6"), ("1004", "4.5")]
    elif resolution == "remove":
        alice = [other]
    git("switch", "-c", "side")
    theirs = save("Alice", alice)
    git("switch", "main")
    ours = save("Bob", bob)
    env["GIT_AUTHOR_NAME"] = "Resolver"
    git("merge", "side", status=1)
    git("checkout", "--" + choice, "--", "dvn.lock")
    git("add", "dvn.lock")
    parents = {"ours": ours, "theirs": theirs}
    selected = [base, parents[choice]]
    edges = {base.rev: (None,), ours.rev: (base.rev,), theirs.rev: (base.rev,)}

    def save_on_selected_side(message):
        saved = snapshot(message)
        git("add", "dvn.lock")
        edges[saved.rev] = (parents[choice].rev,)
        parents[choice] = saved
        selected.append(saved)

    if resolution in ("correct", "withdraw"):
        # Git has only changed the lock. Bring the chosen side's bytes
        # along before moving both rows and changing just one rate.
        dvn("checkout", "--lock")
        original = parents[choice].files
        write(writer, [other, (KEY, "8.75")])
        save_on_selected_side("correct rate")
        if resolution == "withdraw":
            # Restore the exact bytes, even the Parquet metadata.
            for name, data in original.items():
                (writer / name).write_bytes(data)
            save_on_selected_side("withdraw correction")
    git("commit", "-q", "-m", "resolve")
    git("tag", "result")
    dvn("push")
    merge = dvn("show", "--json", "git:result")[0]["id"]
    edges[merge] = (parents["ours"].rev, parents["theirs"].rev)

    reader = clone(exe, writer, root / "reader")
    found = graph(reader, "git:result")
    if found != edges:
        raise ValueError(f"{choice} ({resolution}): expected graph {edges}, got {found}")
    # Like Git's path history, a key that matches both parents follows
    # the first one, even when the complete file came from the second.
    paths = {KEY: [base, ours] if converge else selected, "1004": selected}
    for name in FILES:
        if (root / "reader" / name).read_bytes() != selected[-1].files[name]:
            raise ValueError(f"{name}: wrong working file after choosing {choice}")
        check_merged_file(reader, name, paths)
    reader("verify")
    reader("fsck")


def check_merged_file(reader, name, paths):
    rows = {}
    for key, path in paths.items():
        old = None
        history = []
        for rev, author, files in path:
            if rev not in rows:
                data = reader("checkout", rev, "--output", "-", "--", name)
                if data != files[name]:
                    raise ValueError(f"{name}: wrong bytes at {rev}")
                rows[rev] = read(name, data)
            (new,) = [{"rate": v} for k, v in rows[rev] if k == key] or [None]
            if new != old:
                history.append((rev, author, old, new))
                old = new

        lines = reader("log", "--json", "git:result", "--key", f"loan={key}",
                       "--columns", "rate", "--", name)
        found = [(r["id"], r["author"], r["observation"]["old"], r["observation"]["new"])
                 for r in lines if r["type"] == "commit"]
        if found != history[::-1] or lines[-1]["commits"] != len(history) or not lines[-1]["complete"]:
            raise ValueError(f"{name} ({key}): expected {history[::-1]}, got {lines}")


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(prefix="dvn-key-history-") as folder:
        run(binary, Path(folder))
    for side in ("ours", "theirs"):
        for resolution in ("keep", "correct", "withdraw", "converge", "remove"):
            with tempfile.TemporaryDirectory(prefix="dvn-key-merge-") as folder:
                check_merge(binary, Path(folder), side, resolution)
    print("CSV and Parquet histories and merge authors matched the exported versions")
