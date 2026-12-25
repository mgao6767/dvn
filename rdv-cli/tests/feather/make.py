"""Write the Feather files of the tests with pyarrow. Run with a folder to write into."""
import datetime as dt
import decimal
import sys
import pyarrow as pa
import pyarrow.feather as feather

out = sys.argv[1]
day, moment = dt.date, dt.datetime
utc = dt.timezone.utc


def table(share, last, story, integers):
    firm = [101, 102, 103, last]
    return pa.table({
        "firm": pa.array(firm, pa.int64() if integers else pa.float64()),
        "name": pa.array(["Acme, Inc", "007", None, "null"]),
        "joined": pa.array([day(2020, 3, 1), day(2021, 7, 15), None, day(9999, 12, 31)]),
        "share": pa.array([share, 5.0, 0.30000000000000004, None]),
        "seen": pa.array([moment(2024, 2, 29, 13, 5, 9, 250000), None,
                          moment(1999, 12, 31, 23, 59, 59), moment(9999, 12, 31)], pa.timestamp("us")),
        "at": pa.array([moment(2024, 2, 29, 13, 5, 9, tzinfo=utc)] * 4, pa.timestamp("s", tz="UTC")),
        "open": pa.array([True, False, None, True]),
        "state": pa.array(["NY", "TX", "NY", None]).dictionary_encode(),
        "big": pa.array([2**63 - 1, -(2**53) - 1, 7, None], pa.int64()),
        "huge": pa.array([2**64 - 1, 0, 1, 2], pa.uint64()),
        "price": pa.array([decimal.Decimal("12.50"), decimal.Decimal("-0.05"), None,
                           decimal.Decimal("1000000.00")], pa.decimal128(12, 2)),
        "clock": pa.array([dt.time(9, 30), dt.time(23, 59, 59), None, dt.time(0, 0)], pa.time64("us")),
        "story": pa.array(["short", story, "", "a text that is longer than a cell, by a few bytes"]),
        "tags": pa.array([[1, 2], [], None, [3]], pa.list_(pa.int32())),
    })


old = table(0.5, 104, "x" * 300 + "END", True)
new = table(0.75, 105, "x" * 300 + "end", False)
feather.write_feather(old, f"{out}/old.feather", compression="uncompressed")
feather.write_feather(new, f"{out}/new.feather", compression="lz4")
feather.write_feather(old, f"{out}/old-zstd.feather", compression="zstd")

# Many batches, so that rows are found in the middle of a file.
n = 6000
many = {
    "id": list(range(n)),
    "zero": [0.0] * n,
    "big": [i * 1000.5 for i in range(n)],
    "tag": [f"row {i % 97}" for i in range(n)],
}
feather.write_feather(pa.table(many), f"{out}/many.feather", compression="lz4", chunksize=500)
many["big"][5432] = -1.0
for column in many.values():
    del column[777]
feather.write_feather(pa.table(many), f"{out}/many2.feather", compression="zstd", chunksize=700)
