"""Generate and read Parquet and Feather files with PyArrow."""
from __future__ import annotations

import datetime as dt
import json
import os
from decimal import Decimal

from .cells import (
    FIRST_DAY, LAST_DAY, NULL, Rules, c_bool, c_bytes, c_date, c_decimal, c_float, c_int,
    c_stamp, c_text, c_time,
)
from .check import Broken, check_table, dvn_show, spelled
from .samples import AWKWARD_NAMES, WORDS, holes, rng, some_floats, some_words


def arrow_cells(table):
    """The names and the cells of a table that pyarrow read.

    Values are taken from typed arrays. Dates and times are cast to the integers that
    the file holds, so nothing goes through pandas or through Python's datetime, which
    cannot hold nanoseconds.
    """
    import pyarrow as pa
    import pyarrow.types as t

    columns = []
    for field, chunked in zip(table.schema, table.columns):
        kind = field.type
        column = chunked.combine_chunks() if chunked.num_chunks != 1 else chunked.chunk(0)
        if t.is_dictionary(kind):
            column = column.dictionary_decode()
            kind = column.type
        if t.is_null(kind):
            cells = [NULL] * len(column)
        elif t.is_integer(kind):
            cells = [NULL if v is None else c_int(v) for v in column.to_pylist()]
        elif t.is_floating(kind):
            bits = kind.bit_width
            cells = [NULL if v is None else c_float(v, bits) for v in column.to_pylist()]
        elif t.is_boolean(kind):
            cells = [NULL if v is None else c_bool(v) for v in column.to_pylist()]
        elif t.is_string(kind) or t.is_large_string(kind):
            cells = [NULL if v is None else c_text(v) for v in column.to_pylist()]
        elif t.is_binary(kind) or t.is_large_binary(kind) or t.is_fixed_size_binary(kind):
            cells = [NULL if v is None else c_bytes(v) for v in column.to_pylist()]
        elif t.is_date32(kind):
            cells = [NULL if v is None else c_date(v) for v in column.cast(pa.int32()).to_pylist()]
        elif t.is_date64(kind):
            # Milliseconds. A date64 that is no whole day would be a fault of the writer.
            cells = []
            for v in column.cast(pa.int64()).to_pylist():
                assert v is None or v % 86_400_000 == 0
                cells.append(NULL if v is None else c_date(v // 86_400_000))
        elif t.is_timestamp(kind):
            step = {"s": 10**9, "ms": 10**6, "us": 10**3, "ns": 1}[kind.unit]
            zone = kind.tz is not None
            cells = [NULL if v is None else c_stamp(v * step, zone) for v in column.cast(pa.int64()).to_pylist()]
        elif t.is_time(kind):
            step = {"s": 10**9, "ms": 10**6, "us": 10**3, "ns": 1}[kind.unit]
            whole = pa.int32() if t.is_time32(kind) else pa.int64()
            cells = [NULL if v is None else c_time(v * step) for v in column.cast(whole).to_pylist()]
        elif t.is_duration(kind):
            # Rule: a length of time is shown as the number that is stored, in the unit
            # of the column.
            cells = [NULL if v is None else c_int(v) for v in column.cast(pa.int64()).to_pylist()]
        elif t.is_decimal(kind):
            cells = [NULL if v is None else c_decimal(v, kind.scale) for v in column.to_pylist()]
        elif t.is_nested(kind):
            cells = column.to_pylist()
        else:
            raise ValueError(f"unhandled Arrow type {kind}")
        columns.append(cells)
    names = [field.name for field in table.schema]
    rows = [list(row) for row in zip(*columns)] if columns else []
    return names, rows


def nested_cells(table, names, rows, parquet):
    """Rule: a nested cell is compact JSON text. A missing parent stays missing.
    Parquet names each leaf by its path, so a map gives two lists in entry order
    and a struct gives one object per member, even when the member is null."""
    import pyarrow.types as t

    if not any(t.is_nested(field.type) for field in table.schema):
        return [spelled(n) for n in names], rows

    def cell(value):
        return NULL if value is None else c_text(json.dumps(value, ensure_ascii=False, separators=(",", ":")))

    def leaves(kind, path, steps=()):
        if t.is_list(kind) or t.is_fixed_size_list(kind):
            yield from leaves(kind.value_type, path + ".list.element", (*steps, None))
        elif t.is_struct(kind):
            for child in kind:
                yield from leaves(child.type, path + "." + child.name, (*steps, child.name))
        else:
            yield path, steps

    def project(value, steps):
        if value is None or not steps:
            return value
        name, *rest = steps
        if name is None:
            return [project(item, rest) for item in value]
        return {name: project(value[name], rest)}

    columns, paths = [], []
    for n, field in enumerate(table.schema):
        kind = field.type
        values = [row[n] for row in rows]
        if not t.is_nested(kind):
            paths.append(names[n])
            columns.append(values)
        elif parquet and t.is_map(kind):
            for i, part in enumerate(("key", "value")):
                paths.append(f"{field.name}.key_value.{part}")
                columns.append([NULL if v is None else cell([pair[i] for pair in v]) for v in values])
        elif parquet:
            for path, steps in leaves(kind, field.name):
                paths.append(path)
                columns.append([cell(project(v, steps)) for v in values])
        else:
            paths.append(field.name)
            columns.append([cell(v) for v in values])
    return [spelled(n) for n in paths], [list(row) for row in zip(*columns)]


def arrow_types_table(r):
    """One column for every type that both formats hold, with the edges of each."""
    import pyarrow as pa

    D = dt.date
    T = dt.datetime
    cols = {}
    for bits in (8, 16, 32, 64):
        lo, hi = -(2 ** (bits - 1)), 2 ** (bits - 1) - 1
        cols[f"i{bits}"] = pa.array([lo, hi, 0, -1, None, 1], getattr(pa, f"int{bits}")())
        cols[f"u{bits}"] = pa.array([0, 2**bits - 1, 1, None, 2 ** (bits - 1), 7], getattr(pa, f"uint{bits}")())
    cols["f64"] = pa.array([0.0, -0.0, float("nan"), float("inf"), float("-inf"), None], pa.float64())
    cols["f64 edges"] = pa.array([5e-324, 1.7976931348623157e308, -2.2250738585072014e-308, 0.1, 1e16, 1 / 3], pa.float64())
    cols["f64 plain"] = pa.array([1e15, 1e-5, 9.999e-6, 123456.789, -1.5, 9007199254740993.0], pa.float64())
    cols["f32"] = pa.array([0.1, -0.0, float("nan"), float("inf"), None, 3.4028234663852886e38], pa.float32())
    cols["f32 edges"] = pa.array([1e-45, 16777217.0, 1 / 3, -2.5, 1e10, 1.17549435e-38], pa.float32())
    cols["bool"] = pa.array([True, False, None, True, False, None])
    cols["date"] = pa.array([D(1970, 1, 1), D(1, 1, 1), D(9999, 12, 31), None, D(1960, 1, 1), D(2024, 2, 29)])
    cols["date64"] = pa.array([D(1970, 1, 2), None, D(1582, 10, 15), D(1900, 2, 28), D(2000, 2, 29), D(1969, 12, 31)], pa.date64())
    stamps = [T(2020, 1, 2, 3, 4, 5), T(1969, 12, 31, 23, 59, 59), None, T(1960, 1, 1), T(1, 1, 1), T(9999, 12, 31, 23, 59, 59)]
    cols["ts s"] = pa.array(stamps, pa.timestamp("s"))
    cols["ts ms"] = pa.array([s and s.replace(microsecond=123000) for s in stamps], pa.timestamp("ms"))
    cols["ts us"] = pa.array([s and s.replace(microsecond=123456) for s in stamps], pa.timestamp("us"))
    cols["ts ns"] = pa.array([1, -1, None, 10**18 + 7, -(2**63) + 1, 2**63 - 1], pa.timestamp("ns"))
    cols["ts utc"] = pa.array(stamps, pa.timestamp("ms", tz="UTC"))
    cols["ts zone"] = pa.array(stamps, pa.timestamp("us", tz="+09:00"))
    cols["time s"] = pa.array([0, 86399, None, 3723, 1, 43200], pa.time32("s"))
    cols["time ms"] = pa.array([0, 86399999, None, 3723004, 1, 500], pa.time32("ms"))
    cols["time us"] = pa.array([0, 86399999999, None, 3723000004, 1, 500000], pa.time64("us"))
    cols["time ns"] = pa.array([0, 86399999999999, None, 3723000000004, 1, 500000000], pa.time64("ns"))
    cols["duration"] = pa.array([0, -5, None, 2**40, 1, 86400000], pa.duration("ms"))
    cols["dec"] = pa.array([Decimal("1.50"), Decimal("-0.01"), None, Decimal("99999999.99"), Decimal("0.00"), Decimal("-99999999.99")], pa.decimal128(10, 2))
    cols["dec wide"] = pa.array(
        [Decimal("12345678901234567890123456789.012345678"), Decimal("-0.000000001"), None, Decimal("1.000000000"), Decimal("0E-9"), Decimal("-1.5")],
        pa.decimal128(38, 9),
    )
    cols["dec whole"] = pa.array([Decimal(5), Decimal(-5), None, Decimal(0), Decimal(123456789), Decimal(1)], pa.decimal128(9, 0))
    cols["text"] = pa.array(["", "Zürich", None, "東京", "👩‍🔬 a🙂b", " lead and trail "])
    cols["large text"] = pa.array(["a", "", None, "b\nc", "tab\there", 'q"uote'], pa.large_string())
    cols["long text"] = pa.array(["x" * 3000, "長" * 70000, None, "", "y", "😀" * 3000])
    cols["binary"] = pa.array([b"", b"\xff\x00\xfe", None, b"plain", "é".encode(), b"\x00"], pa.binary())
    cols["fixed"] = pa.array([b"ab", b"\xff\xff", None, b"cd", b"\x00\x01", b"zz"], pa.binary(2))
    cols["dictionary"] = pa.array(["a", "b", None, "a", "東京", ""]).dictionary_encode()
    cols["list"] = pa.array([[1, 2], [], None, [3], [None], [4, 5, 6]], pa.list_(pa.int64()))
    cols["struct"] = pa.array([{"x": 1, "y": "a"}, None, {"x": 3, "y": None}] * 2, pa.struct([("x", pa.int64()), ("y", pa.string())]))
    cols["map"] = pa.array([[("k", 1)], None, [], [("a", 2), ("b", 3)], [], None], pa.map_(pa.string(), pa.int64()))
    cols["nothing"] = pa.array([None] * 6, pa.null())
    cols["all missing"] = pa.array([None] * 6, pa.float64())
    for name in AWKWARD_NAMES:
        cols[name] = pa.array([r.randrange(100) for _ in range(6)], pa.int32())
    return pa.table(cols)


def beyond_years():
    """Days and moments before the year 1 and after the year 9999, and the last and the
    first ones within them."""
    import pyarrow as pa

    return pa.table({
        "n": pa.array([1, 2, 3, 4, 5], pa.int8()),
        "day": pa.array([FIRST_DAY - 1, LAST_DAY + 1, -1_000_000, FIRST_DAY, LAST_DAY], pa.date32()),
        "at": pa.array([FIRST_DAY * 86_400_000_000 - 1, (LAST_DAY + 1) * 86_400_000_000, -(10**17), FIRST_DAY * 86_400_000_000, (LAST_DAY + 1) * 86_400_000_000 - 1], pa.timestamp("us")),
        "seconds": pa.array([FIRST_DAY * 86_400 - 1, (LAST_DAY + 1) * 86_400, 10**12, FIRST_DAY * 86_400, (LAST_DAY + 1) * 86_400 - 1], pa.timestamp("s")),
    })


def arrow_big_table(r, n):
    """Several thousand rows of the common types, with missing values in every column."""
    import pyarrow as pa

    day = dt.date(1990, 1, 1).toordinal()
    return pa.table({
        "id": pa.array(range(n), pa.int64()),
        "group": pa.array(holes(r, [r.randrange(12) for _ in range(n)]), pa.int16()),
        "value": pa.array(holes(r, some_floats(r, n)), pa.float64()),
        "single": pa.array(holes(r, [r.uniform(-100, 100) for _ in range(n)]), pa.float32()),
        "flag": pa.array(holes(r, [r.random() < 0.5 for _ in range(n)]), pa.bool_()),
        "name": pa.array(holes(r, some_words(r, n)), pa.string()),
        "few": pa.array(holes(r, [r.choice(WORDS[:6]) for _ in range(n)]), pa.string()),
        "day": pa.array(holes(r, [dt.date.fromordinal(day + r.randrange(20000)) for _ in range(n)]), pa.date32()),
        "at": pa.array(holes(r, [r.randrange(-(10**15), 2 * 10**15) for _ in range(n)]), pa.timestamp("us")),
        "money": pa.array(holes(r, [Decimal(r.randrange(-(10**9), 10**9)).scaleb(-2) for _ in range(n)]), pa.decimal128(12, 2)),
        "big": pa.array(holes(r, [r.randrange(-(2**63), 2**63) for _ in range(n)]), pa.int64()),
        "sorted": pa.array([1000 + i // 7 for i in range(n)], pa.int32()),
    })


def arrow_shapes(r):
    """Tables with no rows, one column, one cell, and many columns."""
    import pyarrow as pa

    wide = {}
    for i in range(300):
        kind = i % 4
        if kind == 0:
            wide[f"c{i:03}"] = pa.array(holes(r, [r.randrange(-1000, 1000) for _ in range(20)]), pa.int32())
        elif kind == 1:
            wide[f"c{i:03}"] = pa.array(holes(r, some_floats(r, 20)), pa.float64())
        elif kind == 2:
            wide[f"c{i:03}"] = pa.array(holes(r, some_words(r, 20)), pa.string())
        else:
            wide[f"c{i:03}"] = pa.array(holes(r, [r.random() < 0.5 for _ in range(20)]), pa.bool_())
    return {
        "zero_rows": pa.table({"a": pa.array([], pa.int64()), "b": pa.array([], pa.string()), "c": pa.array([], pa.float64())}),
        "one_column": pa.table({"only": pa.array(holes(r, some_words(r, 50)))}),
        "one_cell": pa.table({"x": pa.array([None], pa.float64())}),
        "wide": pa.table(wide),
    }


def run_arrow(ctx, fmt, files):
    """files: (name, the table that was written, how to read it back)."""
    rules = Rules(zero_sign=fmt == "parquet", beyond=fmt)
    for name, written, read in files:
        table = read(os.path.join(ctx.folder, name))
        names, rows = arrow_cells(table)
        # Only a few options change what is stored, and those say so in their name.
        # The cells are compared as text, in which NaN equals NaN.
        if "int96" not in name and "v1" not in name and repr(arrow_cells(written)) != repr((names, rows)):
            ctx.tally.notes.append(f"{name}: the library reads back another table than it was given")
        try:
            head, got = dvn_show(ctx.dvn, ctx.folder, name)
        except Broken as error:
            ctx.broken(fmt, name, error)
            continue
        names, rows = nested_cells(table, names, rows, fmt == "parquet")
        check_table(ctx.tally, fmt, name, head, got, names, rows, rules, ctx.self_test)


def parquet_files(ctx):
    import pyarrow as pa
    import pyarrow.parquet as pq

    out = []

    def write(name, table, **options):
        pq.write_table(table, os.path.join(ctx.folder, name), **options)
        out.append((name, table, pq.read_table))

    types = arrow_types_table(rng("arrow types"))
    write("types.parquet", types)
    # A null at each depth, empty lists and lists continued within one row.
    groups = [None, [], [None], [[]], [[None]], [[1, None], [], None, [2, 3]]]
    record = pa.struct([("n", pa.int32()), ('a"b', pa.string())])
    observations = [None, [], [None], [{"n": None, 'a"b': None}],
                    [{"n": 3, 'a"b': "東京"}, None], [None, {"n": None, 'a"b': "null"}]]
    profile = pa.struct([("samples", pa.list_(record))])
    profiles = [None, *({"samples": v} for v in observations[:5])]
    lists = pa.table({
        "groups": pa.array(groups, pa.list_(pa.list_(pa.int32()))),
        "three": pa.array([groups, None, [], [[[]]], [None], [[[1, 2], [3]]]],
                          pa.list_(pa.list_(pa.list_(pa.int32())))),
        "pairs": pa.array([[1, None], [2, 3], [None, None]] * 2, pa.list_(pa.int32(), 2)),
        "records": pa.array(observations, pa.list_(record)),
        "batches": pa.array([[v] for v in observations], pa.list_(pa.list_(record))),
        "profile": pa.array(profiles, profile),
        "profiles": pa.array([[v, None, {"samples": []}] for v in profiles], pa.list_(profile)),
    })
    for version in ("1.0", "2.0"):
        write(f"lists_{version}.parquet", lists, data_page_version=version,
              row_group_size=4, use_dictionary=version == "1.0")
        # A long row can continue at either list level on a later page.
        runs = [list(range(n)) for n in range(70)]
        long = [None if i % 7 == 0 else {"n": i, 'a"b': str(i)} for i in range(2400)]
        pages = pa.table({
            "runs": pa.array(groups + [runs] + groups, pa.list_(pa.list_(pa.int32()))),
            "records": pa.array(observations + [long] + observations, pa.list_(record)),
            "profile": pa.array(profiles + [{"samples": long}] + profiles, profile),
        })
        write(f"list_pages_{version}.parquet", pages, data_page_version=version,
              data_page_size=512, write_batch_size=16, use_dictionary=False)
    import numpy

    half = pa.table({"n": pa.array([1, 2, 3, 4], pa.int8()), "f16": pa.array([numpy.float16(1.5), None, numpy.float16(0.1), numpy.float16(-0.0)], pa.float16())})
    write("float16.parquet", half)
    write("beyond_years.parquet", beyond_years())
    write("types_v1_pages.parquet", types, data_page_version="1.0", compression="NONE")
    # The first version of the format has no nanoseconds and no unsigned 32 bits.
    older = types.drop_columns(["ts ns", "time ns"])
    write("types_v1_format.parquet", older, version="1.0")
    write("types_v2_pages.parquet", types, data_page_version="2.0", compression="ZSTD")
    write("types_plain.parquet", types, use_dictionary=False, compression="SNAPPY")
    # Timestamps as the 12 bytes that older writers used: a day and the nanoseconds of
    # it. pyarrow reads them as nanoseconds since 1970, which hold only the years 1678
    # to 2261, so this table stays within them.
    T = dt.datetime
    moments = [T(2020, 1, 2, 3, 4, 5, 123456), T(1969, 12, 31, 23, 59, 59, 999999), None, T(1960, 1, 1), T(1700, 1, 1, 0, 0, 1), T(2200, 12, 31, 23, 59, 59)]
    stamps = pa.table({
        "ts us": pa.array(moments, pa.timestamp("us")),
        "ts ms": pa.array([m and m.replace(microsecond=5000) for m in moments], pa.timestamp("ms")),
        "ts utc": pa.array(moments, pa.timestamp("us", tz="UTC")),
        "ts ns": pa.array([1, -1, None, 10**18 + 7, -(2**62), 2**62], pa.timestamp("ns")),
    })
    write("types_int96.parquet", stamps, use_deprecated_int96_timestamps=True)
    for name, table in arrow_shapes(rng("arrow shapes")).items():
        write(f"{name}.parquet", table)
    big = arrow_big_table(rng("arrow big"), 5000)
    # Small groups of rows and small pages, so that a column is many pages in many groups.
    for codec in ("NONE", "SNAPPY", "GZIP", "ZSTD", "LZ4"):
        for dictionary in (True, False):
            write(
                f"big_{codec.lower()}_{'dict' if dictionary else 'plain'}.parquet",
                big,
                compression=codec,
                use_dictionary=dictionary,
                row_group_size=700,
                data_page_size=2048,
                data_page_version="2.0" if codec in ("ZSTD", "GZIP") else "1.0",
            )
    write("big_brotli.parquet", big.slice(0, 50), compression="BROTLI")
    write("big_one_group.parquet", big, row_group_size=len(big), compression="ZSTD")
    write("big_small_dictionary.parquet", big, dictionary_pagesize_limit=512, row_group_size=2000)
    write("big_split_floats.parquet", big, use_dictionary=False, use_byte_stream_split=["value", "single"], row_group_size=900)
    write(
        "big_delta.parquet",
        big,
        use_dictionary=False,
        row_group_size=900,
        data_page_size=4096,
        column_encoding={
            "id": "DELTA_BINARY_PACKED",
            "group": "DELTA_BINARY_PACKED",
            "big": "DELTA_BINARY_PACKED",
            "sorted": "DELTA_BINARY_PACKED",
            "name": "DELTA_BYTE_ARRAY",
            "few": "DELTA_LENGTH_BYTE_ARRAY",
        },
    )
    write("big_no_statistics.parquet", big, write_statistics=False, row_group_size=1500)
    return out


def feather_files(ctx):
    import pyarrow.feather as pf

    out = []

    def write(name, table, **options):
        pf.write_feather(table, os.path.join(ctx.folder, name), **options)
        out.append((name, table, pf.read_table))

    types = arrow_types_table(rng("arrow types"))
    write("types.feather", types, compression="uncompressed")
    write("beyond_years.feather", beyond_years(), compression="uncompressed")
    write("types_lz4.feather", types, compression="lz4")
    write("types_zstd.feather", types, compression="zstd")
    for name, table in arrow_shapes(rng("arrow shapes")).items():
        write(f"{name}.feather", table)
    big = arrow_big_table(rng("arrow big"), 5000)
    write("big_plain.feather", big, compression="uncompressed", chunksize=700)
    write("big_lz4.feather", big, compression="lz4", chunksize=700)
    write("big_zstd.feather", big, compression="zstd", chunksize=1024)
    write("big_one_batch.feather", big, compression="uncompressed")
    return out


def run_parquet(ctx):
    run_arrow(ctx, "parquet", parquet_files(ctx))


def run_feather(ctx):
    run_arrow(ctx, "feather", feather_files(ctx))
