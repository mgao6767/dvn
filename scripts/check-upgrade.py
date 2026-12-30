"""Exercise upgrades from published dvn wheels to the current package.

    python scripts/check-upgrade.py dist/dvn-...whl [--releases DIR]

With --releases, read the two older wheels from DIR instead of GitHub.
The package smoke test covers pip installation. Here each build needs a
separate directory on PATH so Git hooks also switch at the upgrade.
"""

import argparse
import hashlib
import io
from pathlib import Path
import tempfile
import urllib.request
import zipfile

from git_project import clone, commands, commit


def executable(folder, name, data):
    version = name.split("-")[1]
    exe = folder / ("dvn.exe" if name.endswith("-win_amd64.whl") else "dvn")
    folder.mkdir()
    with zipfile.ZipFile(io.BytesIO(data)) as wheel:
        exe.write_bytes(wheel.read(f"dvn-{version}.data/scripts/{exe.name}"))
    exe.chmod(0o755)
    _, _, dvn = commands(exe, folder)
    if dvn("--version").strip() != f"dvn {version}".encode():
        raise ValueError(f"wrong executable in {name}")
    return exe


def released(folder, version, platform, releases):
    name = f"dvn-{version}-py3-none-{platform}.whl"
    checksums = Path(__file__).with_name("upgrade-wheels.sha256")
    entries = (line.split() for line in checksums.read_text().splitlines())
    hashes = {file: digest for digest, file in entries}
    expected = hashes[name]
    if releases:
        data = (releases / name).read_bytes()
    else:
        url = f"https://github.com/mgao6767/dvn/releases/download/v{version}/{name}"
        with urllib.request.urlopen(url, timeout=90) as response:
            data = response.read()
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError(f"checksum mismatch for {name}")
    return executable(folder / version, name, data)


def graph(dvn, rev):
    lines = dvn("log", "--json", rev)
    commits = {r["id"]: (r.get("parent"), *r.get("merged", []))
               for r in lines if r["type"] == "commit"}
    if not lines[-1]["complete"] or len(commits) != lines[-1]["commits"]:
        raise ValueError(f"incomplete history at {rev}: {lines}")
    return commits


def check_saves(dvn, saves):
    for rev, data in saves:
        if dvn("checkout", rev, "--output", "-", "--", "loans.csv") != data:
            raise ValueError(f"wrong bytes for correction {rev}")


def record(git, message):
    git("add", "-A", ".")
    git("commit", "-q", "-m", message)


def publish(writer, publisher, omitted):
    writer.mkdir()
    _, git, dvn = commands(publisher, writer)
    git("init", "-q", "-b", "main")
    dvn("init")
    dvn("init", "--bare", "../data.dvn")
    dvn("remote", "add", "origin", "../data.dvn")
    table = writer / "loans.csv"
    code = writer / "code.py"
    code.write_bytes(b"print(1)\n")

    def save(message, rate):
        table.write_bytes(f"loan,rate\n1004,{rate}\n".encode())
        return commit(dvn, message), table.read_bytes()

    table.write_bytes(b"loan,rate\n1004,4.0\n")
    dvn("add", table.name)
    base = commit(dvn, "base")
    dvn("git", "on")
    record(git, "base")
    dvn("push")
    git("switch", "-c", "side")
    theirs, _ = save("side", "9.25")
    record(git, "side")
    git("switch", "main")
    ours, _ = save("main", "6.5")
    record(git, "main")
    git("merge", "side", status=1)
    git("checkout", "--ours", "--", "dvn.lock")
    git("add", "dvn.lock")
    saves = [save("original", "4.0"), save("try again", "7.5"), save("withdraw", "4.0")]
    record(git, "resolve")
    git("tag", "submitted")
    dvn("push")

    # Determine the edges from what the writer actually saved. A merge
    # published by 0.8.0 can bypass the three saves made before resolution.
    merge = dvn("show", "--json", "git:submitted")[0]["id"]
    expected = {base: (None,), ours: (base,), theirs: (base,)}
    first = ours
    if not omitted:
        for rev, _ in saves:
            expected[rev] = (first,)
            first = rev
    expected[merge] = (first, theirs)
    if graph(dvn, "git:submitted") != expected:
        raise ValueError(f"{publisher} published unexpected parents for {merge}")

    return expected, saves


def check(root, publisher, candidate, omitted):
    writer = root / "writer"
    expected, saves = publish(writer, publisher, omitted)
    table = writer / "loans.csv"
    code = writer / "code.py"

    def recipient(name):
        # No local objects or tags can mask a missing parent in a new clone.
        reader = clone(candidate, writer, root / name)
        if graph(reader, "git:submitted") != expected:
            raise ValueError(f"{name} received different parents")
        if not omitted:
            check_saves(reader, saves)
        if (root / name / table.name).read_bytes() != table.read_bytes():
            raise ValueError(f"{name} received different working bytes")
        reader("verify")
        reader("fsck")

    recipient("before")
    _, git, dvn = commands(candidate, writer)
    code.write_bytes(b"print(2)\n")
    git("add", code.name)
    staged = git("write-tree")
    code.write_bytes(b"print(3)\n")
    table.write_bytes(b"loan,rate\n1004,8.5\n")
    lock = writer / "dvn.lock"
    original = lock.read_bytes()

    def check_edits():
        if (git("show", ":code.py") != b"print(2)\n" or code.read_bytes() != b"print(3)\n"
                or table.read_bytes() != b"loan,rate\n1004,8.5\n"):
            raise ValueError("upgrade changed staged or working bytes")

    if omitted:
        error = dvn("commit", "--json", "-m", "next", status=3)
        if error["error"] != "unprotected-corrections":
            raise ValueError(error)
        if (git("write-tree") != staged or lock.read_bytes() != original
                or graph(dvn, "HEAD") != expected):
            raise ValueError("refused upgrade changed the index, lock or history")
        check_edits()
        dvn("tag", "saved-corrections", saves[-1][0])
    commit(dvn, "next")
    check_edits()
    record(git, "next")
    dvn("reflog", "expire", "--all", "--expire", "now")
    dvn("gc")
    check_saves(dvn, saves)
    dvn("fsck")
    dvn("push")

    if graph(dvn, "git:submitted") != expected:
        raise ValueError("upgrade changed the submitted history")
    recipient("after")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wheel", type=Path)
    parser.add_argument("--releases", type=Path)
    args = parser.parse_args()
    platform = args.wheel.stem.split("-")[-1]
    with tempfile.TemporaryDirectory(prefix="dvn-upgrade-") as tmp:
        root = Path(tmp).resolve()
        candidate = executable(root / "candidate", args.wheel.name, args.wheel.read_bytes())
        for version in ("0.8.0", "0.9.0"):
            publisher = released(root, version, platform, args.releases)
            project = root / f"from-{version}"
            project.mkdir()
            check(project, publisher, candidate, version == "0.8.0")
            print(f"Verified {version} to {args.wheel.name} on {platform}", flush=True)


if __name__ == "__main__":
    main()
