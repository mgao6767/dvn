"""Check one value through Stata, Parquet or Feather revisions and measure the lookup.

    python scripts/observation-bench.py BEFORE AFTER [ROWS] [COMMITS] [RUNS] [MODE]

The default runs sparse edits and rewrites. Use mixed for scattered edits,
insertions, deletions and moves with a 32 MiB lookup budget. The layout
case makes the same edits and also alternates the order of the columns.
Use pressure to compare local edits with a history whose newer half
rewrites the table. Both use fixed chunks and a 32 MiB lookup budget.

Use parquet or feather to move rows and columns in a wide table. Alternate
Parquet page versions and row group sizes or Feather batch sizes and
dictionary encodings. Use groups to edit a nearby column under both chunk
profiles, vary the second or third field of a Parquet key, and put both
key columns in a shared piece. All three modes also need PyArrow.

Needs numpy, pandas and psutil. Times include process startup. The first query
uses a fresh process after the last commit. The OS cache is not cleared.
Read bytes and process memory are sampled and depend on the operating system.
Use the same build twice to measure a single version.
"""

import datetime
import filecmp
import json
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
import psutil


KEY = {"gvkey": "001004", "fyear": "2020"}
MIB = 1 << 20


def run(repo, *args, code=0, binary=None):
    result = subprocess.run([binary or DVN, *args], cwd=repo, env=ENV, capture_output=True, text=True)
    if result.returncode != code:
        raise ValueError((args, result.returncode, result.stdout, result.stderr))
    return result.stderr if code == 2 else result.stdout


def table(rows):
    n = np.arange(rows, dtype=np.int64)
    firms = [f"{i + 1004:06}" for i in range((rows + 9) // 10)]
    return pd.DataFrame({"gvkey": np.repeat(firms, 10)[:rows], "fyear": 2020 - n % 10,
                         "at": 500 + n % 7919})


def save(repo, frame, message, second=False):
    if FILE.endswith(".feather"):
        data = frame.reset_index(drop=True)
        if second:
            data["gvkey"] = data["gvkey"].astype("category")
        data.to_feather(repo / FILE, compression="lz4", chunksize=8191 if second else 16383)
    elif FILE.endswith(".parquet"):
        frame.to_parquet(repo / FILE, index=False, engine="pyarrow", row_group_size=32771 if second else 8191,
                         data_page_version="2.0" if second else "1.0", data_page_size=65536,
                         use_dictionary=not second)
    else:
        frame.to_stata(repo / FILE, write_index=False, version=118,
                       time_stamp=datetime.datetime(2020, 1, 1))
    return record(repo, message)


def record(repo, message):
    start = time.perf_counter()
    run(repo, "add", FILE)
    line = run(repo, "commit", "-m", message, "--json").splitlines()[0]
    saved = json.loads(line)
    if not saved["new"]:
        raise ValueError(f"{repo.name}: {message} made no new revision")
    return saved["id"], 1000 * (time.perf_counter() - start)


def value(amount):
    return None if amount is None else {"at": str(amount)}


def log_args(key=KEY):
    fields = ",".join(f"{name}={value}" for name, value in key.items())
    return ["log", "--key", fields, "--columns", "at", "--", FILE]


def check_json(output, expected, key=KEY):
    entries = [json.loads(line) for line in output.splitlines()]
    end = entries.pop()
    if (len(entries), end["shown"], end["commits"]) != (len(expected),) * 3 or not end["complete"]:
        raise ValueError((end, len(expected)))
    for entry, (commit, message, old, new) in zip(entries, reversed(expected)):
        change = dict(path=FILE, key=key, old=value(old), new=value(new))
        if (entry["id"], entry["message"], entry["observation"]) != (commit, message, change):
            raise ValueError((entry, commit, message, change))


def check_text(repo, expected, binary=None, limits=(), key=KEY):
    # Text normally stops at 20 changes. Ask for one extra so an
    # unexpected older change would also fail the comparison.
    output = run(repo, *limits, "log", "-n", str(len(expected) + 1), *log_args(key)[1:], binary=binary)
    commits = re.findall(r"^commit (\w+)", output, re.M)
    fields = ", ".join(f"{name}={key[name]}" for name in sorted(key))
    changes = re.findall(rf"^    {re.escape(FILE)}  {re.escape(fields)}  at: (\S+) -> (\S+)", output, re.M)
    if commits != [c[:12] for c, *_ in reversed(expected)]:
        raise ValueError(output)

    def text(v):
        return "(absent)" if v is None else str(v)

    if changes != [(text(old), text(new)) for _, _, old, new in reversed(expected)]:
        raise ValueError(output)


def example(repo):
    repo.mkdir()
    run(repo, "init")
    frame = table(8192)
    # Make the target a padded string. Neither a longer identifier with
    # the same prefix nor the same number without leading zeros matches.
    frame.loc[3, ["gvkey", "fyear"]] = ["0010041", 2020]
    frame.loc[4, ["gvkey", "fyear"]] = ["1004", 2020]
    expected = []

    def edit(message, before, after):
        commit, _ = save(repo, frame, message)
        if before != after:
            expected.append((commit, message, before, after))

    edit("source", None, 500)
    frame.loc[1, "at"] = 999
    edit("another year", 500, 500)
    frame = frame.iloc[::-1]
    edit("reorder", 500, 500)
    frame.loc[0, "at"] = 505
    edit("correction", 500, 505)
    frame.loc[0, "at"] = 500
    edit("reversal", 505, 500)
    row = frame.loc[[0]]
    frame = frame.drop(0)
    edit("remove", 500, None)
    frame = pd.concat([row, frame])
    edit("restore", None, 500)

    run(repo, "switch", "-c", "review")
    frame.loc[0, "at"] = 510
    edit("reviewer's correction", 500, 510)
    run(repo, "switch", "main")
    run(repo, "merge", "--no-ff", "review")
    run(repo, "switch", "-c", "other")
    frame.loc[2, "at"] = 888
    edit("another observation", 510, 510)
    run(repo, "switch", "main")
    frame.loc[2, "at"] = 502
    frame.loc[0, "at"] = 520
    edit("new estimate", 510, 520)
    run(repo, "merge", "other", code=1)
    frame.loc[2, "at"] = 888
    frame.loc[0, "at"] = 500
    edit("resolve", 520, 500)

    copy = repo.parent / "reader"
    run(repo.parent, "clone", str(repo), copy.name)
    if not filecmp.cmp(repo / FILE, copy / FILE, shallow=False):
        raise ValueError("clone changed the file")
    for place in (repo, copy):
        limits = ["--memory", "32MiB", "--threads", "1"] if place == copy else []
        check_json(run(place, "--json", *limits, *log_args()), expected)
        check_text(place, expected)
        run(place, "fsck")
        # The first and last rows now have the same key.
        save(place, pd.concat([frame, frame.loc[[0]]]), "duplicate")
        error = json.loads(run(place, "--json", *log_args(), code=2))
        if error["error"] != "duplicate-key" or "duplicate-key" not in run(place, *log_args(), code=2):
            raise ValueError(error)
    print(f"Checked {len(expected)} changes, both merges and a duplicate in both repositories.", flush=True)


def query(binary, repo, expected, limits=(), key=KEY):
    with tempfile.TemporaryFile() as out:
        start = time.perf_counter()
        with psutil.Popen([binary, *limits, "--json", *log_args(key)], cwd=repo, env=ENV, stdout=out) as child:
            read = peak = 0
            while child.poll() is None:
                try:
                    mem = child.memory_info()
                    peak = max(peak, getattr(mem, "peak_wset", mem.rss))
                    if hasattr(child, "io_counters"):
                        read = max(read, child.io_counters().read_bytes)
                except psutil.NoSuchProcess:
                    break
                time.sleep(.002)
            elapsed = 1000 * (time.perf_counter() - start)
            if child.returncode:
                raise ValueError(child.returncode)
        out.seek(0)
        check_json(out.read(), expected, key)
    return elapsed, read / MIB if read else float("nan"), peak / MIB


def edit(frame, n, rows, moving):
    """Keep the target at label zero even when its physical position changes."""
    at = (104729 * n) % rows
    frame.loc[1 + at % (rows - 1), "at"] = 9000 + n
    if not moving or n == 0:
        return frame
    if n % 4 == 1:
        extra = pd.DataFrame({"gvkey": ["extra"], "fyear": [2020], "at": [1]}, index=[-1])
        return pd.concat([frame.iloc[:at], extra, frame.iloc[at:]])
    if n % 4 == 2:
        return pd.concat([frame.iloc[at:], frame.iloc[:at]])
    if n % 4 == 3:
        return frame.drop(-1)
    return frame


def groups(repo, rows, commits, runs):
    """Change a later key field or a nearby value, keeping earlier fields fixed."""
    import pyarrow as pa
    import pyarrow.parquet as pq

    repo.mkdir()
    profile = ("--profile", "fixed") if repo.name.endswith("-fixed") else ()
    run(repo, "init", *profile)
    group_size = 32768
    by_venue = repo.name == "venues-fixed"
    key = KEY
    others = {}
    if by_venue:
        # Every group contains the firm, but only the first contains
        # the firm and year together. Keep edits outside their pieces.
        rng = np.random.default_rng(582)
        key = {**KEY, "venue": "1"}
        seq = np.arange(rows, dtype=np.int64)
        margin = pa.array(rng.integers(1 << 50, 1 << 60, size=rows, dtype=np.int64))
        columns = {"left": margin,
                   "gvkey": pa.array([f"{i % group_size // 10 + 1004:06}" for i in seq]),
                   "fyear": pa.array(2020 - seq % 10 - seq // group_size * 10),
                   "right": margin}
        amount = seq
    elif repo.name in ("adjacent-fixed", "absent-fixed", "wide-fixed"):
        # Only row zero matches both fields. In the first case every
        # group needs the year. In the controls the firm rules most out.
        rng = np.random.default_rng(274)
        amount = rng.integers(0, 100007, size=rows, dtype=np.int32)
        firm = "001004" if repo.name == "adjacent-fixed" else "001005"
        years = np.full(rows, 2019, dtype=np.int32)
        years[0] = 2020
        columns = {"gvkey": pa.array(["001004"] + [firm] * (rows - 1)),
                   "fyear": pa.array(years)}
    else:
        rng = np.random.default_rng(227)
        keys = table(rows)[["gvkey", "fyear"]]
        columns = {name: pa.array(keys[name]) for name in KEY}
        amount = rng.integers(0, 100007, size=rows, dtype=np.int32)
        others = {f"o{i}": pa.array(rng.integers(0, 100007, size=rows, dtype=np.int32))
                  for i in range(4)}
    match = [(name, "=", v if name == "gvkey" else int(v)) for name, v in key.items()]
    expected, times = [], []
    before = None
    for n in range(commits):
        values = amount.copy()
        if repo.name.startswith("local"):
            # Row zero is the observation set separately below.
            at = (n * 74917) % rows
            values[at or 1] += n
        else:
            values += n * 100 if by_venue else n
        after = 505 if n % 5 == 3 else 500
        values[0] = after
        if repo.name == "years":
            years = keys["fyear"].to_numpy(copy=True)
            years[1:] -= 10 * n
            columns["fyear"] = pa.array(years)
        elif repo.name in ("wide-years", "wide-fixed"):
            # A large second key column that a failed first field can skip.
            years = rng.integers(5000, 1 << 60, size=rows, dtype=np.int64)
            years[0] = 2020
            columns["fyear"] = pa.array(years)
        elif by_venue:
            venues = rng.integers(5000, 1 << 60, size=rows, dtype=np.int64)
            venues[0] = 1
            columns["venue"] = pa.array(venues)
        data = pa.table({**columns, "at": values, **others})
        pq.write_table(data, repo / FILE, data_page_version="2.0", compression="snappy",
                       row_group_size=group_size, use_dictionary=list(KEY))
        found = pq.read_table(repo / FILE, columns=["at"], filters=match)
        if found["at"].to_pylist() != [after]:
            raise ValueError((repo.name, n, found))
        message = f"revision {n}"
        commit, elapsed = record(repo, message)
        times.append(elapsed)
        if before != after:
            expected.append((commit, message, before, after))
        before = after
    run(repo, "fsck")
    compare(repo, expected, times, runs, ("--memory", "32MiB"), key)


def measure(repo, rows, commits, runs):
    repo.mkdir()
    fixed = repo.name in ("local", "pressure")
    profile = ("--profile", "fixed") if fixed else ()
    run(repo, "init", *profile)
    frame = table(rows)
    wide = repo.name in ("parquet", "feather")
    moving = wide or repo.name in ("mixed", "layout")
    if wide:
        for i in range(16):
            frame[f"other{i}"] = frame["at"] * (i + 1)
    limits = ("--memory", "32MiB") if moving or fixed else ()
    expected, times = [], []
    before = None
    for n in range(commits):
        if repo.name == "rewrite" or (repo.name == "pressure" and n >= commits // 2):
            frame["at"] = (frame["at"] + 19) % 10007
        elif moving or fixed:
            frame = edit(frame, n, rows, moving)
        else:
            frame.loc[1, "at"] = 501 + n
        after = 505 if n % 8 == 3 else 500
        frame.loc[0, "at"] = after
        message = f"revision {n}"
        # Keep the expected answers independent of the order on disk.
        written = frame
        if n % 2:
            if repo.name == "layout":
                written = frame[["at", "gvkey", "fyear"]]
            elif wide:
                written = frame.iloc[:, ::-1]
        commit, elapsed = save(repo, written, message, second=bool(n % 2))
        times.append(elapsed)
        if before != after:
            expected.append((commit, message, before, after))
        before = after
    compare(repo, expected, times, runs, limits)
    if moving or fixed:
        duplicates(repo, frame, limits)


def compare(repo, expected, times, runs, limits, key=KEY):
    samples = ([], [])
    for trial in range(runs + 1):
        for i in ((1, 0) if trial % 2 else (0, 1)):
            samples[i].append(query(BUILDS[i], repo, expected, limits, key))
    for binary in BUILDS:
        check_text(repo, expected, binary, limits, key)
    size = sum(p.stat().st_size for p in (repo / ".dvn").rglob("*") if p.is_file())
    print(repo.name, "add + commit median ms", round(statistics.median(times), 1),
          "repository MiB", round(size / MIB, 2), flush=True)
    print("  ms, read MiB, peak MiB for each build", flush=True)
    for n, pair in enumerate(zip(*samples)):
        label = "repeat" if n else "first"
        print(f"  {label:6}", *(round(v, 2) for triple in pair for v in triple), flush=True)


def duplicates(repo, frame, limits):
    # Walk back from a unique key. The matching block in the clean
    # version must still count when a second match appears.
    for first in (False, True):
        pair = [frame, frame.loc[[0]]]
        commit, _ = save(repo, pd.concat(pair[::-1] if first else pair), "duplicate")
        save(repo, frame, "unique again")
        for binary in BUILDS:
            error = json.loads(run(repo, *limits, "--json", "log", "-n", "1",
                                   *log_args()[1:], code=2, binary=binary))
            # An older duplicate elsewhere in the history must not
            # make this check pass if we missed the new one.
            if error["error"] != "duplicate-key" or commit[:12] not in error["message"]:
                raise ValueError(error)


if __name__ == "__main__":
    cases = {name: (name,) for name in ("mixed", "layout", "parquet", "feather")}
    cases["pressure"] = ("local", "pressure")
    cases["groups"] = ("local", "rewrite", "local-fixed", "rewrite-fixed", "years",
                       "wide-years", "venues-fixed", "adjacent-fixed", "absent-fixed", "wide-fixed")
    if not 3 <= len(sys.argv) <= 7 or (len(sys.argv) == 7 and sys.argv[6] not in cases):
        sys.exit(__doc__)
    BUILDS = [Path(path).resolve(strict=True) for path in sys.argv[1:3]]
    case = sys.argv[6] if len(sys.argv) == 7 else None
    modes = cases.get(case, ("sparse", "rewrite"))
    suffix = {"parquet": "parquet", "groups": "parquet", "feather": "feather"}.get(case, "dta")
    FILE = f"funda.{suffix}"
    DVN = BUILDS[1]
    rows = int(sys.argv[3]) if len(sys.argv) > 3 else 100_000
    commits = int(sys.argv[4]) if len(sys.argv) > 4 else 16
    runs = int(sys.argv[5]) if len(sys.argv) > 5 else 3
    if rows < 2 or min(commits, runs) < 1:
        sys.exit(__doc__)
    ENV = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "DVN_"))}
    with tempfile.TemporaryDirectory(prefix="dvn-observation-") as tmp:
        ENV.update(GIT_CEILING_DIRECTORIES=tmp, GIT_CONFIG_GLOBAL=os.devnull,
                   GIT_CONFIG_NOSYSTEM="1", NO_COLOR="1")
        print(f"{rows:,} rows, {commits} commits, {runs} repeats", flush=True)
        example(Path(tmp) / "example")
        benchmark = groups if case == "groups" else measure
        for mode in modes:
            benchmark(Path(tmp) / mode, rows, commits, runs)
