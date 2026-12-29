"""Check whether equivalent tables have the same table ID."""
from __future__ import annotations

import datetime as dt
import json
import os
import subprocess

from .check import Broken
from .samples import rng


def dvn_table_id(dvn, folder, name):
    """What `dvn show --table-id --json` gives for a file."""
    done = subprocess.run([dvn, "show", name, "--table-id", "--json"], cwd=folder, capture_output=True)
    if done.returncode != 0:
        raise Broken(f"exit code {done.returncode}: {done.stderr.decode('utf-8', 'replace').strip()}")
    lines = [json.loads(line) for line in done.stdout.decode("utf-8").splitlines()]
    found = [line["id"] for line in lines if line.get("type") == "table_id"]
    if len(found) != 1 or not found[0].startswith("t1:"):
        raise Broken(f"no line of the type table_id with an ID of the scheme t1: {found}")
    return found[0]


def run_table_id(ctx):
    """One table in the formats that keep its types, in other orders of its rows and its
    columns and stored in other ways: all of them have one ID. The same table with one
    other value has another ID in every format."""
    import numpy
    import pandas
    import pyarrow as pa
    import pyarrow.feather as pf
    import pyarrow.parquet as pq
    import pyreadstat

    r = rng("table id")
    n = 3000
    frame = pandas.DataFrame({
        "id": numpy.arange(n, dtype="int64"),
        "firm": [f"F{i % 97:03d}" for i in range(n)],
        "price": [round(r.gauss(50, 10), 4) for _ in range(n)],
        "ret": [r.gauss(0, 0.02) for _ in range(n)],
        "tiny": [r.gauss(0, 1e-7) for _ in range(n)],
        "vol": [r.randrange(10**12) for _ in range(n)],
        "day": [dt.date(2020, 1, 1) + dt.timedelta(days=i % 700) for i in range(n)],
        "note": [None if i % 7 == 0 else f"n {i}, \u00fc" for i in range(n)],
    })
    frame.loc[5, "price"] = numpy.nan
    turned = frame.sample(frac=1, random_state=3)[list(reversed(frame.columns))]
    changed = frame.copy()
    changed.loc[1234, "vol"] += 1

    def write(tag, table):
        arrow = pa.Table.from_pandas(table, preserve_index=False)
        path = lambda name: os.path.join(ctx.folder, name)
        pq.write_table(arrow, path(f"id_{tag}_groups.parquet"), compression="zstd", row_group_size=700)
        pq.write_table(arrow, path(f"id_{tag}_plain.parquet"), compression="snappy", use_dictionary=False)
        pf.write_feather(arrow, path(f"id_{tag}_lz4.feather"), compression="lz4", chunksize=500)
        pf.write_feather(arrow, path(f"id_{tag}.feather"), compression="uncompressed")
        days = table.assign(day=pandas.to_datetime(table["day"]))
        days.to_stata(path(f"id_{tag}.dta"), write_index=False, convert_dates={"day": "td"}, version=118)
        pyreadstat.write_sav(table, path(f"id_{tag}.sav"))
        return [f"id_{tag}_groups.parquet", f"id_{tag}_plain.parquet", f"id_{tag}_lz4.feather", f"id_{tag}.feather", f"id_{tag}.dta", f"id_{tag}.sav"]

    ids = {}
    for tag, table in (("first", frame), ("turned", turned), ("changed", changed)):
        for name in write(tag, table):
            try:
                ids[name] = dvn_table_id(ctx.dvn, ctx.folder, name)
            except Broken as error:
                ctx.broken("table ID", name, error)
                return
            # Every cell of the table is in its ID.
            ctx.tally.add("table ID", files=1, cells=table.size)
    # A number of 32 bits is itself in every format, and it is not the number of 64 bits
    # that is written with the same digits.
    narrow = pa.table({"x": pa.array([0.1, 2.5, None, -7.0, 1e-20], pa.float32())})
    pq.write_table(narrow, os.path.join(ctx.folder, "id_narrow.parquet"))
    pf.write_feather(narrow, os.path.join(ctx.folder, "id_narrow.feather"))
    narrow.to_pandas().to_stata(os.path.join(ctx.folder, "id_narrow.dta"), write_index=False, version=118)
    pq.write_table(narrow.cast(pa.schema([("x", pa.float64())])), os.path.join(ctx.folder, "id_widened.parquet"))
    pq.write_table(pa.table({"x": pa.array([0.1, 2.5, None, -7.0, 1e-20], pa.float64())}), os.path.join(ctx.folder, "id_wide.parquet"))
    sides = {}
    for name in ("id_narrow.parquet", "id_narrow.feather", "id_narrow.dta", "id_widened.parquet", "id_wide.parquet"):
        try:
            sides[name] = dvn_table_id(ctx.dvn, ctx.folder, name)
        except Broken as error:
            ctx.broken("table ID", name, error)
            return
        ctx.tally.add("table ID", files=1, cells=5)
    first = ids["id_first.feather"]
    other = ids["id_changed.feather"]
    found = []
    for name, value in ids.items():
        want = other if "changed" in name else first
        if value != want:
            found.append(("table ID", name, "-", None, value, want, "another ID than the same table has in Feather"))
    for name, value in sides.items():
        if name != "id_wide.parquet" and value != sides["id_narrow.parquet"]:
            found.append(("table ID", name, "-", None, value, sides["id_narrow.parquet"], "another ID than the same numbers of 32 bits have in Parquet"))
    if sides["id_wide.parquet"] == sides["id_narrow.parquet"]:
        found.append(("table ID", "id_wide.parquet", "-", None, sides["id_wide.parquet"], "another ID", "numbers of 64 bits have the ID of other numbers of 32 bits"))
    if other == first:
        found.append(("table ID", "id_changed.feather", "-", None, other, "another ID", "a table with another value has the same ID"))
    ctx.tally.mismatches.extend(found)
