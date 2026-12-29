"""Measure a one-byte edit with two release builds on the same drive.

    python scripts/small-edit-bench.py PREVIOUS CURRENT [ROUNDS]

Print one JSON object per trial. Uses the table-bench.py generator.
On Windows, read_bytes counts all process reads, including metadata and
cached reads. It does not measure physical disk traffic.
"""

import ctypes
import json
import os
import random
import runpy
import subprocess
import sys
import tempfile
import time
from pathlib import Path


LOANS = "loans.csv"


def measure(exe, root, *args):
    env = dict(os.environ, DVN_AUTHOR="Test <test@example.org>",
               GIT_CEILING_DIRECTORIES=str(root.parent))
    start = time.perf_counter_ns()
    with subprocess.Popen([exe, "--threads", "4", "--json", *args], cwd=root, env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
        out, err = process.communicate(timeout=90)
        cost = {"ms": round((time.perf_counter_ns() - start) / 1e6, 3)}
        if process.returncode:
            raise ValueError(f"{args} exited {process.returncode}: {err!r}")
        if sys.platform == "win32":
            # The process handle stays valid after exit until the context closes.
            counters = (ctypes.c_ulonglong * 6)()
            handle = ctypes.c_void_p(int(process._handle))
            if not ctypes.windll.kernel32.GetProcessIoCounters(handle, ctypes.byref(counters)):
                raise ctypes.WinError()
            cost["read_bytes"] = counters[3]
    return [json.loads(line) for line in out.splitlines()], cost


def size(root):
    return sum(p.stat().st_size for p in (root / ".dvn").rglob("*") if p.is_file())


def trial(exe, root, untouched, before, after, mode):
    def run(*args):
        return measure(exe, root, *args)

    run("init")
    for name, data in untouched.items():
        (root / name).write_bytes(data)
    csv = root / LOANS
    csv.write_bytes(before)
    run("add", LOANS, *untouched)
    run("commit", "-m", "first")
    cost = {}
    initial = size(root)
    result, cost["unchanged"] = run("commit", "-a", "-m", "unchanged")
    assert not result[0]["new"]
    base = size(root)
    cost["unchanged_growth"] = base - initial

    stamp = csv.stat()
    csv.write_bytes(after)
    os.utime(csv, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
    assert csv.stat().st_mtime_ns == stamp.st_mtime_ns
    if mode == "staged":
        result, cost["add"] = run("add", "--", LOANS)
        assert result[-1]["staged"] == 1
        result, cost["commit"] = run("commit", "-m", "edit")
    elif mode == "path":
        result, cost["path"] = run("commit", "-m", "edit", "--", LOANS)
    else:
        result, cost["full"] = run("commit", "-a", "-m", "edit")
    assert result[0]["new"] and result[0]["modified"] == 1
    cost["growth"] = size(root) - base

    log, _ = run("log")
    ids = [item["data"] for item in log if item["type"] == "commit"]
    assert len(ids) == 2 and ids[0] != ids[1]
    for rev, want in [("HEAD~1", before), ("HEAD", after)]:
        dest = root / ("source" if rev == "HEAD~1" else "edited")
        run("checkout", rev, "--into", str(dest))
        assert {p.name for p in dest.iterdir()} == {LOANS, *untouched}
        assert (dest / LOANS).read_bytes() == want
        assert all((dest / p).read_bytes() == data for p, data in untouched.items())
    run("fsck")
    return ids, cost


def main(previous, current, rounds):
    table = runpy.run_path(str(Path(__file__).with_name("table-bench.py")))["table"](50_000)
    table.loc[25_000, "rate"] = 5.25
    before = table.to_csv(index=False, lineterminator="\n").encode()
    table.loc[25_000, "rate"] = 5.75
    after = table.to_csv(index=False, lineterminator="\n").encode()
    assert sum(a != b for a, b in zip(before, after, strict=True)) == 1

    for mib, count in [(4, 1), (32, 1), (32, 128)]:
        payload = random.Random(42).randbytes(mib << 20)
        width = len(payload) // count
        untouched = {f"part-{i:03}.bin": payload[i * width:(i + 1) * width] for i in range(count)}
        expected = None
        for number in range(rounds):
            order = -1 if number % 2 else 1
            for build, exe in [("previous", previous), ("current", current)][::order]:
                for mode in ["full", "staged", "path"][::order]:
                    with tempfile.TemporaryDirectory(prefix="dvn-edit-") as folder:
                        ids, cost = trial(exe, Path(folder), untouched, before, after, mode)
                    if expected is None:
                        expected = ids
                    if ids != expected:
                        raise ValueError(f"{build} {mode}: expected {expected}, got {ids}")
                    print(json.dumps(dict(mib=mib, files=count, trial=number, build=build,
                                          mode=mode, csv_bytes=len(before), **cost)), flush=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(),
         int(sys.argv[3]) if len(sys.argv) > 3 else 5)
