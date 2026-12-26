"""Measure commits and diffs of a made-up table as CSV, Stata and Parquet, and print Markdown.

Usage: python scripts/table-bench.py target/release/dvn [ROWS] [KINDS]

KINDS is a list such as csv,dta,parquet, which is also what it is without one. Needs numpy
and pandas, and pyarrow for Parquet. Every version is committed on top of the first one in a new
repository, exported again and compared with its source.
"""

import filecmp
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import numpy as np
import pandas as pd


def table(rows):
    """Loans with a few payments each, in the order of the loans."""
    r = np.random.default_rng(42)
    loan = np.sort(r.integers(100_000, 100_000 + rows // 20, rows))
    states = np.array(["CA", "FL", "IL", "NY", "OH", "TX", "WA"])
    return pd.DataFrame({
        "loan": loan,
        "lender": np.char.add("Lender ", (loan % 977).astype(str)),
        "state": states[loan % 7],
        "month": r.integers(1, 301, rows),
        "balance": np.round(r.lognormal(11, 1, rows)),
        "rate": np.round(r.gamma(9, 0.5, rows), 2),
        "late": r.integers(0, 2, rows),
    })


def versions(first):
    r = np.random.default_rng(43)
    rows = len(first)
    new = first.iloc[np.sort(r.integers(0, rows, 100))].assign(balance=1.0)
    more = pd.concat([first, new]).sort_index(kind="stable")
    fee = np.round(r.gamma(3, 10, rows), 2)
    keep = r.random(rows) < 0.7
    yield "100 rows inserted at random places", more
    yield "30% of the rows removed", first[keep]
    yield "Columns in reverse order", first[first.columns[::-1]]
    yield "A column of random numbers added", first.assign(fee=fee)
    yield "A column removed", first.drop(columns="balance")
    yield "One column recomputed", first.assign(rate=np.round(first.rate * 1.01, 4))
    yield "A column added and 30% of the rows removed", first.assign(fee=fee)[keep]


def write(data, path):
    if path.suffix == ".csv":
        data.to_csv(path, index=False, lineterminator="\n")
    elif path.suffix == ".parquet":
        data.to_parquet(path, index=False)
    else:
        data.to_stata(path, write_index=False, version=118)


def run(*args, cwd):
    start = time.perf_counter()
    out = subprocess.run([DVN, *map(str, args)], cwd=cwd, capture_output=True, check=True)
    return time.perf_counter() - start, out.stdout.decode()


def packed(repo):
    return sum(f.stat().st_size for f in (repo / ".dvn").rglob("*") if f.is_file()) / 1e6


def measure(kind, first, scratch):
    source = scratch / f"first.{kind}"
    write(first, source)
    name = f"loans.{kind}"
    print(f"\n{kind}: {len(first):,} rows, {source.stat().st_size / 1e6:.0f} MB\n")
    took, said = min(run("show", source, "--table-id", cwd=scratch) for _ in range(3))
    print(f"Table ID: {took:.2f} s, {said.split('table ID: ')[1].strip()[:15]}...\n")
    print("| Version | Added, MB | Commit, s | `diff`, s | Rows added, removed, changed |")
    print("|---|---:|---:|---:|---|")
    shown = False
    for n, (what, data) in enumerate(versions(first)):
        repo = scratch / f"{kind}{n}"
        repo.mkdir()
        run("init", cwd=repo)
        os.link(source, repo / name)
        run("add", "--", name, cwd=repo)
        took, _ = run("commit", "-a", "-m", "first", cwd=repo)
        before = packed(repo)
        if not shown:
            print(f"| First version | {before:.1f} | {took:.2f} | | |")
            shown = True
        (repo / name).unlink()
        write(data, repo / name)
        took, _ = run("commit", "-a", "-m", what, cwd=repo)
        added = packed(repo) - before
        for rev, expected in (("HEAD~1", source), ("HEAD", repo / name)):
            run("checkout", rev, "--output", f"{rev}.out", "--", name, cwd=repo)
            assert filecmp.cmp(expected, repo / f"{rev}.out", shallow=False), what
        spent, said = min(run("diff", "HEAD~1", "HEAD", cwd=repo) for _ in range(3))
        counts = re.search(r"rows: ([\d,]+) added, ([\d,]+) removed, ([\d,]+) changed", said)
        print(f"| {what} | {added:.2f} | {took:.2f} | {spent:.2f} | {' / '.join(counts.groups())} |", flush=True)


if __name__ == "__main__":
    DVN = str(Path(sys.argv[1]).resolve())
    first = table(int(sys.argv[2]) if len(sys.argv) > 2 else 2_000_000)
    with tempfile.TemporaryDirectory() as scratch:
        for kind in (sys.argv[3] if len(sys.argv) > 3 else "csv,dta,parquet").split(","):
            measure(kind, first, Path(scratch))
