#!/usr/bin/env python3
"""Check the changes reported by dvn against both versions read by other libraries.

    python scripts/check-diff.py target/release/dvn [ROUNDS [FIRST]]

Run a round again by its number. The writers choose how to lay out each table
or grid on disk. Check the values, columns and counts, both as two files and
through history. Then recover both versions.

Needs the Python libraries of crosscheck.py, including pyreadstat >= 1.3.9.
"""

import base64
import json
import subprocess
import sys
import tempfile
from decimal import Decimal
from pathlib import Path

import numpy as np
import pandas as pd
import pyreadstat


def table(path, values, case):
    """Columns with names. Keep the first value of each row as a unique key."""
    frame = pd.DataFrame(values, columns=["id", "east", "west", "north"])
    ext = path.suffix
    if ext in (".csv", ".tsv"):
        sep = "," if ext == ".csv" else "\t"
        frame.to_csv(path, index=False, sep=sep)
        read = pd.read_csv(path, sep=sep)
    elif ext == ".parquet":
        frame.to_parquet(path, row_group_size=7, compression="zstd")
        read = pd.read_parquet(path)
    elif ext == ".feather":
        frame.to_feather(path, chunksize=8, compression="lz4")
        read = pd.read_feather(path)
    elif ext == ".rds":
        import pyreadr
        pyreadr.write_rds(str(path), frame, compress="gzip" if case % 2 else None)
        read = pyreadr.read_r(str(path))[None]
        # pyreadr writes the row names as text.
        return [[str(i), *row] for i, row in zip(read.index, read.to_numpy().tolist(), strict=True)]
    elif ext == ".dta":
        frame.to_stata(path, write_index=False, version=(114, 117, 118, 119)[case % 4])
        read, _ = pyreadstat.read_dta(path)
    elif ext == ".sas7bdat":
        pyreadstat.write_sas7bdat(frame, path, is_64bit=bool(case % 2), row_compress=case % 3 == 1)
        read, _ = pyreadstat.read_sas7bdat(path)
    elif ext == ".xpt":
        pyreadstat.write_xport(frame, path, file_format_version=5 if case % 2 else 8)
        read, _ = pyreadstat.read_xport(path)
    elif ext in (".sav", ".zsav"):
        pyreadstat.write_sav(frame, path, compress=ext == ".zsav",
                             row_compress=ext == ".sav" and bool(case % 2))
        read, _ = pyreadstat.read_sav(path)
    elif ext == ".xlsx":
        frame.to_excel(path, index=False, engine="xlsxwriter")
        read = pd.read_excel(path)
    elif ext == ".xls":
        import xlwt
        import xlrd
        book = xlwt.Workbook()
        sheet = book.add_sheet("Data")
        for i, row in enumerate([frame.columns, *values]):
            for j, value in enumerate(row):
                sheet.write(i, j, value)
        book.save(str(path))
        sheet = xlrd.open_workbook(path).sheet_by_index(0)
        return [sheet.row_values(i) for i in range(1, sheet.nrows)]
    else:
        raise ValueError(ext)
    return read.to_numpy().tolist()


def nested(path, values, case):
    """A missing parent, an empty list and missing members are distinct.
    Check each leaf of Parquet and each whole value of Feather."""
    import pyarrow as pa
    import pyarrow.feather as pf
    import pyarrow.parquet as pq

    old = path.parent.name == "old"
    tags = [["a", "b"], [], None, [None], ["null"], ["a,b"], ['"'], ["東京"]]
    points = [{"x": 1}, None, {"x": None}, None] * 2
    pairs = [[("a", 1), ("a", 2)], [], None, [("b", None)]] * 2
    if not old:
        tags[0], tags[1], tags[2], tags[3] = ["a,b"], None, [None], []
        points[5], points[6] = points[6], points[5]
        pairs[4] = [("a", 2), ("a", 1)]
        pairs[7] = [("different", None)]
    # With no non-null element Arrow gives the child the type Null.
    empty = [[None] if old else [], [], None, [None, None]] * 2
    table = pa.table({"id": range(8), "tags": tags, "point": points, "empty": empty,
                      "pairs": pa.array(pairs, pa.map_(pa.string(), pa.int64()))})
    parquet = path.suffix == ".parquet"
    if parquet:
        pq.write_table(table, path, row_group_size=3 if old else 5, use_dictionary=old,
                       compression="brotli" if old else "zstd", data_page_version="1.0" if old else "2.0")
        rows = pq.read_table(path).to_pylist()
    else:
        pf.write_feather(table, path, chunksize=3 if old else 5, compression="lz4" if old else "zstd")
        rows = pf.read_table(path).to_pylist()

    def text(v):
        return None if v is None else json.dumps(v, ensure_ascii=False, separators=(",", ":"))

    result = []
    for row in rows:
        pairs = row["pairs"]
        tail = [text(pairs)]
        if parquet:
            tail = [None if pairs is None else text([p[i] for p in pairs]) for i in range(2)]
        result.append([row["id"], text(row["tags"]), text(row["point"]), text(row["empty"]), *tail])
    return result


def parquet_columns(path, values, case):
    """Null, padding and zero bytes are distinct. Lists can be null or empty at each depth."""
    import pyarrow as pa
    import pyarrow.parquet as pq

    old = path.parent.name == "old"
    if "fixed" in path.name:
        width = (2, 7, 16)[case % 3]
        kind = pa.binary(width)
        cells = [b"a ".ljust(width), b" a".ljust(width), None, bytes(width),
                 b"\xff".ljust(width, b"\0"), b"ab".ljust(width), b"ab".ljust(width)]
    elif "profiles" in path.name:
        kind = pa.struct([("n", pa.list_(pa.int32()))])
        cells = [None, {"n": None}, {"n": []}, {"n": [None]}, {"n": [1, None]}, {"n": [2, 3]}]
        if case % 2:
            kind = pa.list_(kind)
            cells = [[None, v, {"n": []}] for v in cells]
    elif "records" in path.name:
        kind = pa.list_(pa.struct([("n", pa.int32())]))
        cells = [None, [], [None], [{"n": None}], [{"n": 1}], [None, {"n": None}],
                 [{"n": 2}, None], [{"n": None}, {"n": 2}]]
        if case % 2:
            kind = pa.list_(kind)
            cells = [[v] for v in cells]
    else:
        kind = pa.list_(pa.list_(pa.int32()))
        cells = [[[1, 2], [3]], [[1], [2, 3]], None, [], [None], [[]], [[None]], [[None]]]
        if case % 2:
            kind = pa.list_(kind)
            cells = [[v] for v in cells]
    if not old:
        cells = cells[1:] + cells[:1]
    table = pa.table({"id": range(len(cells)), "value": pa.array(cells, kind)})
    pq.write_table(table, path, row_group_size=3 if old else 5, use_dictionary=old,
                   data_page_version="1.0" if old else "2.0")

    def text(v):
        if isinstance(v, bytes):
            try:
                return v.decode()
            except UnicodeDecodeError:
                return {"base64": base64.b64encode(v).decode()}
        return None if v is None else json.dumps(v, separators=(",", ":"))

    return [[row["id"], text(row["value"])] for row in pq.read_table(path).to_pylist()]


def grid(path, values, case):
    """The first axis varies fastest in NIfTI, the last one in a C-order NumPy file."""
    if path.suffix == ".npy":
        a = values.astype(">f8" if case % 2 else "<i8")
        np.save(path, a)
        return np.load(path).tolist()
    if path.suffix == ".fits":
        from astropy.io import fits
        hdu = fits.PrimaryHDU(values.astype("i4"))
        hdu.header["BSCALE"] = 0.25
        hdu.header["BZERO"] = -100
        hdu.writeto(path)
        return fits.getdata(path).tolist()
    if path.suffix in (".nii", ".gz"):
        import nibabel as nib
        image = nib.Nifti2Image if case % 2 else nib.Nifti1Image
        data = image(values.T.astype("i4"), np.eye(4))
        data.header.set_slope_inter(0.5, 2)
        nib.save(data, path)
        return nib.load(path).get_fdata().T.tolist()
    import mrcfile
    with mrcfile.new(str(path)) as f:
        f.set_data(values.astype("f4"))
    with mrcfile.open(str(path)) as f:
        return f.data.tolist()


def arrays(path, values, case):
    """Keep the array name and subscripts with each reading."""
    name = "signal"
    extra = np.array([[8, 9]], dtype="i4")
    ext = path.suffix
    if ext == ".npz":
        np.savez_compressed(path, signal=values, base=extra)
        with np.load(path) as f:
            a = f[name]
    elif ext == ".mat":
        import scipy.io
        scipy.io.savemat(path, {name: values, "base": extra}, do_compression=bool(case % 2))
        a = scipy.io.loadmat(path)[name]
    elif ext == ".h5":
        import h5py
        name = "/run/signal"
        with h5py.File(path, "w") as f:
            f.create_dataset(name, data=values, chunks=(4, 2), compression="gzip", shuffle=True)
            f["base"] = extra
        with h5py.File(path) as f:
            a = f[name][:]
    else:
        import netCDF4
        fmt = "NETCDF4" if ext == ".nc4" else "NETCDF3_CLASSIC"
        with netCDF4.Dataset(str(path), "w", format=fmt) as f:
            f.createDimension("t", None)
            f.createDimension("x", values.shape[1])
            v = f.createVariable(name, "i4", ("t", "x"), zlib=ext == ".nc4")
            v[:] = values
            # A sample becomes missing when only the list of codes changes.
            # Conversely, switching between two missing codes changes no reading.
            old = path.parent.name == "old"
            v[1, 1] = -3
            v[2, 2] = -1 if old or case % 4 == 0 else -2
            codes = [-1, -2] if old or case % 2 else [-1, -2, -3]
            v.missing_value = np.array(codes, dtype="i4")
            v.scale_factor = 0.25
            f.createVariable("base", "i4", ("t",))[:] = values[:, 0]
        with netCDF4.Dataset(str(path)) as f:
            a = f[name][:]
    return [[name, f"{i+1},{j+1}", None if np.ma.is_masked(a[i, j]) else a[i, j].item()]
            for i, j in np.ndindex(a.shape)]


WRITERS = [
    (table, "csv tsv dta sas7bdat xpt sav zsav rds parquet feather xls xlsx"),
    (nested, "nested.parquet nested.feather"),
    (parquet_columns, "fixed.parquet lists.parquet records.parquet profiles.parquet"),
    (grid, "npy fits nii nii.gz mrc"),
    (arrays, "npz mat h5 nc nc4"),
]


def changes(before, after):
    return [(a, b, [i for i, (x, y) in enumerate(zip(a, b, strict=True)) if x != y])
            for a, b in zip(before, after, strict=True) if a != b]


def values(row, sample):
    # The JSON interface spells numbers as text. Names, indices and R row
    # names are text even when they happen to look like numbers.
    return [Decimal(x) if x is not None and not isinstance(v, (str, dict)) else x
            for x, v in zip(row, sample, strict=True)]


def check(lines, expected):
    """Group the lines of one diff by file. Rows of a workspace may be in storage order."""
    found = {}
    for line in lines:
        if line["type"] == "file":
            path = Path(line["path"]).name
            if path in found:
                raise ValueError(f"{path} was listed twice")
            count = len(expected[path])
            for field, want in [("changed", count), ("added", 0), ("removed", 0),
                                ("shown", count), ("matching", count)]:
                if line.get(field) != want:
                    raise ValueError(f"{path}: expected {field}={want}, got {line}")
            totals = [sum(i in diff for _, _, diff in expected[path])
                      for i in range(len(expected[path][0][0]))]
            if [c["changed"] for c in line["columns"]] != totals:
                raise ValueError(f"{path}: expected column counts {totals}, got {line}")
            # A changed column may start with a missing list or record.
            # Take its type from the first present value on either side.
            rows = (row for old, new, _ in expected[path] for row in (old, new))
            sample = [next((v for v in column if v is not None), None)
                      for column in zip(*rows, strict=True)]
            found[path] = []
        elif line["type"] == "row":
            if line["change"] != "changed" or line["n"] != len(found[path]) + 1:
                raise ValueError(f"{path}: unexpected change {line}")
            found[path].append((values(line["old"], sample), values(line["new"], sample), line["differs"]))
        elif line["type"] == "end":
            if not line["complete"] or not line["different"] or line["files"] != len(expected):
                raise ValueError(line)
    if lines[-1]["type"] != "end" or found.keys() != expected.keys():
        raise ValueError(f"expected {list(expected)}, got {list(found)}")
    for path, want in expected.items():
        got = found[path]
        for change in want:
            if change not in got:
                raise ValueError(f"{path}: missing {change} in {got}")
            got.remove(change)
        if got:
            raise ValueError(f"{path}: unexpected {got}")


def run(dvn, root, case):
    def command(*args, status=0):
        done = subprocess.run([dvn, *args], cwd=root, capture_output=True, timeout=60)
        if done.returncode != status:
            raise ValueError(f"{args} exited {done.returncode}: {done.stderr!r} {done.stdout[:500]!r}")
        return [json.loads(line) for line in done.stdout.splitlines()] if "--json" in args else None

    rng = np.random.default_rng(case)
    n = int(rng.integers(12, 121))
    before = rng.integers(10, 10000, size=(n, 4)).astype("f8")
    before[:, 0] = np.arange(1, n + 1)
    after = before.copy()
    for i in [0, n - 1, *rng.choice(np.arange(1, n - 1), size=case % 7, replace=False)]:
        after[i, rng.integers(1, 4)] *= -1
    after[n - 1, 3] = -2
    command("init")
    expected = {}
    damaged = {}
    for folder in ("old", "new"):
        (root / folder).mkdir()
    for write, types in WRITERS:
        for ext in types.split():
            name = f"data.{ext}"
            a = write(root / "old" / name, before, case)
            # With only a change of missing_value, even a whole block of
            # identical samples can have a different reading.
            metadata = ext in ("nc", "nc4") and case % 4 == 0
            b = write(root / "new" / name, before if metadata else after, case)
            want = changes(a, b)
            expected[name] = want
            lines = command("diff", "--files", "old/" + name, "new/" + name,
                            "--json", "--exit-code", status=1)
            check(lines, {name: want})
            if write == parquet_columns:
                check(command("diff", "--files", "old/" + name, "new/" + name,
                              "--json", "--memory", "32MiB"), {name: want})
                # Damage only the value page, leaving the schema and id column readable.
                import pyarrow.parquet as pq
                path = root / "new" / name
                offset = pq.ParquetFile(path).metadata.row_group(0).column(1).data_page_offset
                bad = bytearray(path.read_bytes())
                bad[offset:offset + 8] = b"\xff" * 8
                (root / name).write_bytes(bad)
                file, end = command("diff", "--files", "new/" + name, name, "--json", "--memory", "32MiB")
                if (file["compared"] != "columns" or file["changed"] is not None
                        or not any("damaged" in note for note in file["notes"])
                        or file["old_id"] != lines[0]["new_id"] or not end["different"]):
                    raise ValueError(file)
                damaged[name] = (file["new_id"], bad)

    for folder in ("old", "new"):
        for name in expected:
            (root / name).write_bytes((root / folder / name).read_bytes())
        command("add", "--", *expected)
        command("commit", "-m", folder)
    check(command("diff", "--json", "HEAD~1", "HEAD"), expected)
    command("fsck")
    for rev, folder in [("HEAD~1", "old"), ("HEAD", "new")]:
        command("checkout", "--force", rev, "--", *expected)
        for name in expected:
            if (root / name).read_bytes() != (root / folder / name).read_bytes():
                raise ValueError(f"{name}: {rev} was not restored exactly")
    for name, (_, data) in damaged.items():
        (root / name).write_bytes(data)
    command("add", "--", *damaged)
    command("commit", "-m", "damaged")
    lines = command("diff", "--json", "--memory", "32MiB", "HEAD~1", "HEAD")
    found = {Path(line["path"]).name: line["new_id"] for line in lines if line["type"] == "file"}
    if found != {name: file_id for name, (file_id, _) in damaged.items()}:
        raise ValueError(found)
    command("fsck")
    for name in damaged:
        (root / name).unlink()
    command("checkout", "--force", "--memory", "32MiB", "HEAD", "--", *damaged)
    for name, (_, data) in damaged.items():
        if (root / name).read_bytes() != data:
            raise ValueError(f"{name}: damaged file was not restored exactly")
    return len(expected), sum(map(len, expected.values())), len(damaged)


if __name__ == "__main__":
    dvn = Path(sys.argv[1]).resolve()
    rounds = int(sys.argv[2]) if len(sys.argv) > 2 else 1
    first = int(sys.argv[3]) if len(sys.argv) > 3 else 0
    pairs = changed = damaged = 0
    for case in range(first, first + rounds):
        print(f"Round {case}", flush=True)
        with tempfile.TemporaryDirectory(prefix="dvn-pairs-") as folder:
            count, rows, broken = run(dvn, Path(folder), case)
        pairs += count
        changed += rows
        damaged += broken
    print(f"{pairs} pairs, {changed} changed rows, {2 * pairs} restores, plus {damaged} damaged files restored")
