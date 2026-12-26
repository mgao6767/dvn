"""Measure growth from one random eight-byte edit per 256 KiB block of a sparse NTFS file.

Usage: python scripts/sparse-growth.py DVN_EXE SCRATCH_DIR [GIB]

Prints JSON rows: one after the measurements and a complete one after verification. The
default is 100 GiB, which stores about 50 GB and took under two hours on a hard disk.
Stops when the test stores more than 100 GB, or when free space falls by more than 130 GB
or below 50 GB.
"""
import ctypes, json, os, random, shutil, statistics, subprocess, sys, threading, time
from pathlib import Path

BLOCK = 256 * 1024
if len(sys.argv) not in (3, 4):
    raise SystemExit(__doc__)
BINARY = str(Path(sys.argv[1]).resolve())
ROOT = Path(sys.argv[2]).resolve()
# Windows reserves the full size of a sparse file once it is read, so free space falls by
# more than the files use. Limit both.
LIMIT = 130 * 10**9
STORED = 100 * 10**9
FLOOR = 50 * 10**9
gib = float(sys.argv[3]) if len(sys.argv) == 4 else 100
blocks = int(gib * (1 << 30)) // BLOCK
work = ROOT / f"large-{os.getpid()}"
start_free = shutil.disk_usage(ROOT).free
peak = {"free_space_drop": 0, "stored": 0}
child = None
stopped = None
done = threading.Event()


def guard():
    global stopped
    turn = 0
    while not done.wait(0.5):
        turn += 1
        if turn % 10 == 0:
            used = 0
            for p in work.rglob("*"):
                try:
                    used += allocated(p) if p.is_file() else 0
                except OSError:
                    pass
            peak["stored"] = max(peak["stored"], used)
            if used > STORED and not stopped:
                stopped = f"the test stored {used} bytes"
        free = shutil.disk_usage(ROOT).free
        peak["free_space_drop"] = max(peak["free_space_drop"], start_free - free)
        if (start_free - free > LIMIT or free < FLOOR) and not stopped:
            stopped = f"{free} bytes are left, {start_free} at the start"
        if stopped and child and child.poll() is None:
            child.kill()


def check():
    if stopped:
        raise SystemExit(f"stopped by the disk guard: {stopped}")


def dvn(*args):
    global child
    check()
    clock = time.perf_counter()
    child = subprocess.Popen([BINARY, *args], cwd=work, stdout=subprocess.PIPE)
    out = child.communicate()[0].decode()
    check()
    if child.returncode:
        raise SystemExit(f"{args} failed with {child.returncode}: {out}")
    return time.perf_counter() - clock, out


def allocated(path):
    high = ctypes.c_ulong()
    low = ctypes.windll.kernel32.GetCompressedFileSizeW(str(path), ctypes.byref(high))
    if low == -1:
        return 0
    return (high.value << 32) + (low & 0xFFFFFFFF)


def usage():
    return sum(p.stat().st_size for p in (work / ".dvn").rglob("*") if p.is_file())


def log(text):
    print(f"[{time.strftime('%H:%M:%S')}] {text}", file=sys.stderr, flush=True)


work.mkdir()
threading.Thread(target=guard, daemon=True).start()
try:
    rng = random.Random(42)
    data = work / "data"
    data.touch()
    subprocess.run(["fsutil", "sparse", "setflag", str(data)], check=True, stdout=subprocess.DEVNULL)
    with open(data, "r+b") as f:
        # truncate() would write real zeros on Windows. Seeking past the end leaves holes.
        for n in range(blocks):
            if n % 4096 == 0:
                check()
            f.seek(n * BLOCK)
            f.write(rng.randbytes(4096))
        f.seek(blocks * BLOCK - 1)
        f.write(b"\0")
        f.flush()
        os.fsync(f.fileno())
    used = allocated(data)
    log(f"fixture uses {used} bytes on disk")
    if used > blocks * BLOCK // 2:
        raise SystemExit("the fixture is not sparse")
    row = {"fixture_allocated_bytes": used, "schema_version": 1, "case": "sparse-large", "os": "windows", "size": blocks * BLOCK,
           "profile": "fixed", "blocks": blocks, "fixture": "sparse file, 4 KiB random page per block"}
    log("fixture written")
    dvn("init", "--profile", "fixed")
    dvn("add", "--", "data")
    row["initial_commit_s"], _ = dvn("commit", "-a", "-m", "initial")
    before = usage()
    log("first commit done")
    undo = []
    with open(data, "r+b") as f:
        for n in range(blocks):
            if n % 4096 == 0:
                check()
            at = n * BLOCK + rng.randrange(BLOCK // 8) * 8
            f.seek(at)
            undo.append((at, f.read(8)))
            f.seek(at)
            f.write(rng.randbytes(8))
        f.flush()
        os.fsync(f.fileno())
    row["edited_allocated_bytes"] = allocated(data)
    log("edits written")
    row["changed_commit_s"], summary = dvn("commit", "-a", "-m", "edited")
    after = usage()
    row.update(summary=summary.strip(), initial_repository_bytes=before, growth_bytes=after - before)
    log(f"growth {after - before}")
    times = [dvn("diff", "HEAD~1", "HEAD") for _ in range(12)]
    row["historical_summary_ms"] = statistics.median(t for t, _ in times) * 1000
    row["historical_summary"] = times[0][1].strip()
    print(json.dumps(row), flush=True)
    row["verify_s"], row["verify"] = dvn("fsck")
    log("history verified")
    # Undoing the edits must give the first version's ID again. With verify, that shows the
    # stored first version is the original file.
    with open(data, "r+b") as f:
        for at, old in undo:
            f.seek(at)
            f.write(old)
        f.flush()
        os.fsync(f.fileno())
    dvn("commit", "-a", "-m", "undone")
    row["original_ids_match"] = dvn("diff", "HEAD~2", "HEAD")[1].strip() == ""
    row["peak_extra_bytes"] = peak
    print(json.dumps(row), flush=True)
finally:
    done.set()
    if child and child.poll() is None:
        child.kill()
        child.wait()
    shutil.rmtree(work)
    log("fixture deleted")
