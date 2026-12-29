"""Compare two builds on the same history. Both must support log --key.

    python scripts/history-bench.py BEFORE AFTER [ROWS] [COMMITS] [RUNS]

Needs numpy, pandas and pyarrow. Times include process startup. Warm each
build once, then alternate which goes first and report median milliseconds.
The two builds must give identical answers, including diagnostics. The fetch
and expiry cases use a separate repository with up to 320 topic branches.
"""

import os
import re
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import numpy as np
import pandas as pd


def run(binary, repo, args):
    start = time.perf_counter()
    done = subprocess.run([binary, *args], cwd=repo, env=ENV, capture_output=True, check=True)
    return (time.perf_counter() - start) * 1000, (done.stdout, done.stderr)


def measure(repo, *args):
    times = ([], [])
    expected = None
    for trial in range(RUNS + 1):
        for i in ((0, 1) if trial % 2 else (1, 0)):
            elapsed, answer = run(BUILDS[i], repo, args)
            if expected is None:
                expected = answer
            if answer != expected:
                raise ValueError(f"different answers for {args}")
            if trial:
                times[i].append(elapsed)
    before, after = map(statistics.median, times)
    print(f"| {' '.join(args)} | {before:.1f} | {after:.1f} |", flush=True)


def rates(repo, commits, topics=False):
    repo.mkdir()
    run(BUILDS[0], repo, ["init"])
    (repo / "fixed.csv").write_bytes(b"id,n\n1,1\n")
    for i in range(commits):
        (repo / "rates.csv").write_bytes(f"id,n\n1,{i}\n".encode())
        if i == 0:
            run(BUILDS[0], repo, ["add", "rates.csv", "fixed.csv"])
        run(BUILDS[0], repo, ["commit", "-am", f"rate {i}"])
        if topics:
            run(BUILDS[0], repo, ["branch", f"topic-{i}"])


def history(repo, commits):
    rates(repo, commits)
    # Give the new build a chance to index this history before timing it.
    run(BUILDS[1], repo, ["gc"])
    measure(repo, "log", "--oneline", "-n", "1")
    measure(repo, "log", "-n", "5")
    if commits > 12:
        measure(repo, "log", "--oneline", "HEAD~12..HEAD")
    measure(repo, "log", "--graph", "--oneline", "-n", "5")
    measure(repo, "log", "--json")
    measure(repo, "log", "--oneline", "--", "rates.csv")
    measure(repo, "log", "--oneline", "--", "fixed.csv")
    measure(repo, "fsck")
    measure(repo, "gc", "--dry-run")
    # One commit ahead of a long, shared upstream history.
    local = repo.parent / "local"
    run(BUILDS[1], repo.parent, ["clone", str(repo), local.name])
    (local / "rates.csv").write_bytes(f"id,n\n1,{commits}\n".encode())
    run(BUILDS[1], local, ["commit", "-am", "next rate"])
    measure(local, "status")


def branches(repo, commits):
    rates(repo, commits, topics=True)
    reader = repo.parent / "reader"
    run(BUILDS[0], repo.parent, ["clone", str(repo), reader.name])
    measure(reader, "fetch")
    # At 45 days only reachable entries survive. All of these should stay,
    # so each run gets exactly the same reflogs as the first.
    stamp = str(time.time_ns() - 45 * 86400 * 10**9).encode()
    logs = {}
    for path in (repo / ".dvn/logs/heads").iterdir():
        data, count = re.subn(rb" [0-9]+\t", b" " + stamp + b"\t", path.read_bytes())
        if not count:
            raise ValueError(f"no timestamps in {path}")
        path.write_bytes(data)
        logs[path] = data
    measure(repo, "reflog", "expire", "--all")
    if any(path.read_bytes() != data for path, data in logs.items()):
        raise ValueError("a reachable reflog entry changed")


def tables(repo, rows):
    repo.mkdir()
    run(BUILDS[0], repo, ["init"])
    x = np.arange(rows, dtype=np.int32)
    at = rows * 4 // 5
    other = {f"v{i:02}": (x * (17 + i) + i) % 65017 for i in range(30)}
    data = pd.DataFrame({"id": x, "amount": x % 15000 + 1, **other})
    for revision in (1, 2):
        data.loc[at, "amount"] = 17 * revision
        data.to_stata(repo / "wide.dta", write_index=False, version=118)
        data.to_csv(repo / "wide.csv", index=False, lineterminator="\n")
        data.to_parquet(repo / "wide.parquet", index=False, compression="snappy", row_group_size=40000)
        data.to_feather(repo / "wide.feather", compression="lz4")
        run(BUILDS[0], repo, ["add", "."])
        run(BUILDS[0], repo, ["commit", "-m", f"version{revision}"])
    for kind in ("csv", "dta", "parquet", "feather"):
        name = f"wide.{kind}"
        measure(repo, "log", "--key", f"id={at}", "--columns", "amount", "--", name)
        measure(repo, "show", f"HEAD:{name}", "--columns", "id,amount", "--rows", "1:1000")


if __name__ == "__main__":
    if not 3 <= len(sys.argv) <= 6:
        sys.exit(__doc__)
    BUILDS = [Path(path).resolve(strict=True) for path in sys.argv[1:3]]
    ROWS = int(sys.argv[3]) if len(sys.argv) > 3 else 150_000
    COMMITS = int(sys.argv[4]) if len(sys.argv) > 4 else 320
    RUNS = int(sys.argv[5]) if len(sys.argv) > 5 else 7
    if min(ROWS, COMMITS, RUNS) < 1:
        sys.exit(__doc__)
    ENV = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "DVN_"))}
    with tempfile.TemporaryDirectory(prefix="dvn-history-") as folder:
        ENV.update(GIT_CEILING_DIRECTORIES=folder, GIT_CONFIG_GLOBAL=os.devnull,
                   GIT_CONFIG_NOSYSTEM="1", NO_COLOR="1")
        print(f"{COMMITS} commits, {ROWS:,} rows by 32 columns, {RUNS} timed runs\n")
        print("| Command | Before, ms | After, ms |\n|---|---:|---:|", flush=True)
        history(Path(folder) / "history", COMMITS)
        branches(Path(folder) / "branches", min(COMMITS, 320))
        tables(Path(folder) / "data", ROWS)
