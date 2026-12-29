"""Check failed temporary writes and retries during a large keyed diff on Linux.

    python3 scripts/check-pair-space.py PATH_TO_DVN

Requires unprivileged user namespaces, unshare and mount. Only the
child sees the small tmpfs. Sample the logical size of its anonymous
files in /proc on the unrestricted retry.
"""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path


def inputs(folder, rows=250000):
    for path, start in [("a.csv", 0), ("b.csv", 225000)]:
        with (folder / path).open("w", encoding="ascii") as out:
            out.write("code,id,amount\n")
            for n in range(start, start + rows):
                out.write(f"{n // 1000:040},{n % 1000},{n % 17}\n")


def checksums(folder):
    return [hashlib.sha256((folder / name).read_bytes()).digest() for name in ("a.csv", "b.csv")]


def limited(args, size):
    # Check for leaks before the private mount disappears on exit.
    run = """
        mount -t tmpfs -o "$1" tmpfs "$TMPDIR"
        shift
        before=$(stat -f -c '%a %d' "$TMPDIR")
        status=0
        "$@" || status=$?
        if [ "$before" != "$(stat -f -c '%a %d' "$TMPDIR")" ]; then
            echo 'temporary blocks or inodes remain' >&2
            exit 1
        fi
        exit "$status"
    """
    return [
        "unshare", "--user", "--map-root-user", "--mount", "--propagation", "private",
        "sh", "-ec", run, "sh", f"size={size}M", *args,
    ]


def space(pid, scratch):
    total = 0
    seen = set()
    for entry in Path(f"/proc/{pid}/fd").iterdir():
        try:
            if Path(os.readlink(entry)).parent == scratch:
                info = entry.stat()
                if info.st_ino not in seen:
                    total += info.st_size
                    seen.add(info.st_ino)
        except FileNotFoundError:
            # A completed run can disappear between enumeration and stat.
            continue
    return total


def measure(process, scratch):
    peak = 0
    while True:
        try:
            output, error = process.communicate(timeout=.005)
            return output, error, peak
        except subprocess.TimeoutExpired:
            pass
        try:
            peak = max(peak, space(process.pid, scratch))
        except (FileNotFoundError, PermissionError):
            # The child's fd directory can disappear or lose access on exit.
            continue


def compare(binary, folder, size, limit, *, offset=0, full=False):
    scratch = folder / "scratch"
    env = {k: v for k, v in os.environ.items() if not k.startswith(("DVN_", "GIT_"))}
    env.update(TMPDIR=str(scratch), GIT_CEILING_DIRECTORIES=str(folder),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
    args = [binary, "--threads", "1", "--memory", "32MiB", "--json", "diff",
            "--key", "code,id", "--limit", str(limit)]
    if offset:
        args.extend(["--changes", f"{offset + 1}:"])
    args.extend(["--no-index", "a.csv", "b.csv"])
    if size:
        args = limited(args, size)
    with subprocess.Popen(args, cwd=folder, env=env, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as process:
        if size:
            output, error = process.communicate()
        else:
            output, error, peak = measure(process, scratch)
    if any(scratch.iterdir()):
        raise ValueError("temporary files remain")
    if full:
        if process.returncode != 5 or output or json.loads(error)["error"] != "no-space":
            raise ValueError((process.returncode, output[:400], error[:400]))
        if b"temporary file for pairing rows" not in error:
            raise ValueError(error[:400])
        print(f"{size} MiB: no-space, no partial output", flush=True)
    else:
        if process.returncode or error:
            raise ValueError((process.returncode, error[:400]))
        result, *rows, end = map(json.loads, output.splitlines())
        fields = ("added", "removed", "changed", "matching", "shown")
        if [result[k] for k in fields] != [225000, 225000, 0, 450000, limit]:
            raise ValueError(result)
        if end["type"] != "end" or len(rows) != limit:
            raise ValueError(output[:400])
        for i, row in enumerate(rows):
            kind, line, first = ("removed", "old_line", offset - 225000 + 2) if offset else (
                "added", "new_line", 25002)
            if row["n"] != offset + i + 1 or row["change"] != kind or row[line] != first + i:
                raise ValueError(row)
        if size:
            print(f"{size} MiB: limit {limit} fits", flush=True)
        elif not peak:
            raise ValueError("no temporary files observed during the retry")
        else:
            print("limit", limit, "peak temporary bytes", peak, flush=True)


def main():
    if len(sys.argv) != 2 or not sys.platform.startswith("linux"):
        sys.exit(__doc__)
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="dvn-keys-") as tmp:
        folder = Path(tmp).resolve()
        (folder / "scratch").mkdir()
        def check(size, limit, **options):
            original = checksums(folder)
            compare(binary, folder, size, limit, **options)
            if checksums(folder) != original:
                raise ValueError("a comparison changed its inputs")

        # The fingerprints consume 18,500,000 bytes. Both the summary
        # and the first three additions should now fit at 19 MiB.
        inputs(folder)
        check(1, 3, full=True)
        for limit in (3, 0):
            check(19, limit)
            check(None, limit)

        # At a deep offset the first sort fits (29,600,000 bytes),
        # but the second fills the volume. Retry into the removals.
        inputs(folder, 400000)
        check(29, 3, offset=300000, full=True)
        check(None, 3, offset=300000)


if __name__ == "__main__":
    main()
