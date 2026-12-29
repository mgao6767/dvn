"""Check Stata, SPSS and SAS transport files with ReadStat."""
from __future__ import annotations

import datetime as dt
import math
import os

from .cells import (
    NULL, Rules, c_date, c_float, c_int, c_stamp, c_tagged, c_text, c_time, days_of,
    nanos_of, time_nanos,
)
from .check import Broken, check_table, dvn_show, spelled
from .samples import PLAIN, holes, rng, some_floats, some_words


def plain(value):
    """A value of a library as a plain Python value. None for every kind of missing."""
    import numpy

    if value is None:
        return None
    if isinstance(value, numpy.generic):
        if isinstance(value, numpy.datetime64):
            if numpy.isnat(value):
                return None
            return value.astype("datetime64[us]").item()
        value = value.item()
    if isinstance(value, float) and math.isnan(value):
        return None
    if type(value).__name__ == "NaTType":
        return None
    if type(value).__name__ == "Timestamp":
        return value.to_pydatetime()
    return value


def readstat_cells(read, path, tagged):
    """The names and the cells of a Stata or SPSS file as pyreadstat reads it.

    Read with output_format="dict", so that pandas cannot turn integers and missing
    values into floats. Labels are not applied.
    Rule: the guide says dvn shows the stored number, not its label, and does not apply
    the ranges that an SPSS variable declares as missing. With user_missing=True the
    library leaves such values as they are stored.
    """
    data, meta = read(path, output_format="dict", user_missing=True)
    # Rule: the interface says special missing values of Stata keep their names. Only a
    # read with user_missing=True tells them apart, and it gives their letters as text.
    # For Stata that read is used for nothing else: every other value is taken from a
    # second read without it, which gives all missing values of Stata as NaN. The first
    # read gives a missing value without a letter as 0 in a column that has letters.
    usual = read(path, output_format="dict")[0] if tagged else data
    names = list(meta.column_names)
    columns = []
    for name in names:
        kind = meta.readstat_variable_types[name]
        cells = []
        for raw, value in zip(data[name], usual[name]):
            raw, value = plain(raw), plain(value)
            if kind == "string":
                # Neither format has a missing text. An empty one is "".
                cells.append(c_text(value if value is not None else ""))
            elif tagged and isinstance(raw, str):
                cells.append(c_tagged(raw))
            elif value is None:
                cells.append(NULL)
            elif isinstance(value, dt.datetime):
                cells.append(c_stamp(nanos_of(value)))
            elif isinstance(value, dt.date):
                cells.append(c_date(days_of(value)))
            elif isinstance(value, dt.time):
                cells.append(c_time(time_nanos(value)))
            elif isinstance(value, bool):
                raise AssertionError("no truth values in these formats")
            elif isinstance(value, int):
                cells.append(c_int(value))
            elif isinstance(value, float):
                cells.append(c_float(value, 32 if kind == "float" else 64))
            else:
                raise AssertionError(f"{name}: {type(value)}")
        columns.append(cells)
    rows = [list(row) for row in zip(*columns)] if columns else []
    if not rows and meta.number_rows:
        raise AssertionError("rows without columns")
    return names, rows, meta


def stat_frame(r, n, largest=math.inf):
    """Common types with missing values, as a frame that pyreadstat can write. No
    number is above `largest`: the writers refuse what a format cannot hold."""
    import pandas as pd

    day = dt.date(1960, 1, 1).toordinal()
    words = some_words(r, n)
    return pd.DataFrame({
        "id": list(range(n)),
        "whole": holes(r, [float(r.randrange(-(2**31) + 1, 2**31 - 100)) for _ in range(n)]),
        "real": holes(r, [min(v, largest) for v in some_floats(r, n)]),
        "word": words,
        "blank": holes(r, [r.choice(["", "a", " b"]) for _ in range(n)], 0.3),
        "day": holes(r, [dt.date.fromordinal(day + r.randrange(-30000, 30000)) for _ in range(n)]),
        "at": holes(r, [dt.datetime(1960, 1, 1) + dt.timedelta(milliseconds=r.randrange(-(10**12), 3 * 10**12)) for _ in range(n)]),
        "clock": holes(r, [dt.time(r.randrange(24), r.randrange(60), r.randrange(60)) for _ in range(n)]),
        "label": [float(r.randrange(1, 4)) for _ in range(n)],
    })


# The largest double of Stata. The numbers above it are its missing values.
STATA_LARGEST = 8.988465674311579e307


def run_stata(ctx):
    import numpy as np
    import pandas as pd
    import pyreadstat

    files = []  # (name, encoding of a file that names none)
    labels = {"label": {1: "low", 2: "middle", 3: "high"}}

    def by_pyreadstat(name, frame, encoding=None, **options):
        pyreadstat.write_dta(frame, os.path.join(ctx.folder, name), **options)
        files.append((name, encoding))

    def by_pandas(name, frame, encoding=None, **options):
        frame.to_stata(os.path.join(ctx.folder, name), write_index=False, **options)
        files.append((name, encoding))

    # pyreadstat writes format 114 for Stata 10 to 12, 117 for 13 and 118 for 14 and later.
    small = stat_frame(rng("stata small"), 60, STATA_LARGEST)
    by_pyreadstat("readstat_118.dta", small, version=15, variable_value_labels=labels)
    # Format 117 names no encoding. pyreadstat writes UTF-8 into it all the same.
    by_pyreadstat("readstat_117.dta", small, encoding="utf-8", version=13, variable_value_labels=labels)
    ascii_only = stat_frame(rng("stata ascii"), 60, STATA_LARGEST)
    ascii_only["word"] = some_words(rng("stata ascii words"), 60, PLAIN)
    by_pyreadstat("readstat_114.dta", ascii_only, version=12, variable_value_labels=labels)
    latin = ascii_only.copy()
    latin["word"] = some_words(rng("stata latin words"), 60, PLAIN + ["Zürich", "naïve", "señor", "crème brûlée"])
    by_pandas("pandas_114_latin1.dta", latin[["id", "real", "word"]], encoding="iso-8859-1", version=114)

    # Special missing values. A column of numbers with letters in it is how pyreadstat
    # takes them.
    special = pd.DataFrame({
        "whole": [1, "a", 3, None, "z", -7, "m"],
        "real": [1.5, "b", None, 2.5, -1.0, "z", 0.1],
        "word": ["a", "", "Zürich", "東京", "😀", " lead", "trail "],
    })
    by_pyreadstat("special_missing.dta", special, missing_user_values={"whole": ["a", "z", "m"], "real": ["b", "z"]})

    # The largest and smallest numbers of each type, and what lies next to the codes
    # for missing values.
    edges = pd.DataFrame({
        "real": [0.0, -0.0, 5e-324, 8.988465674311579e307, -8.988465674311579e307, 0.1, 1e16, 1 / 3],
        "whole": [-2147483647.0, 2147483620.0, 0.0, -1.0, 100.0, 101.0, 32740.0, 32741.0],
    })
    by_pyreadstat("edges_readstat.dta", edges)

    typed = pd.DataFrame({
        "i8": np.array([-127, 100, 0, 1, -1, 50], dtype="int8"),
        "i16": np.array([-32767, 32740, 0, 101, -128, 127], dtype="int16"),
        "i32": np.array([-2147483647, 2147483620, 0, 32741, -32768, 1], dtype="int32"),
        "i64": np.array([-(2**40), 2**53 - 1, 0, 2147483621, -2147483648, 1], dtype="int64"),
        "f32": np.array([0.1, -0.0, 1e-45, 1.7014117e38, np.nan, 16777216.0], dtype="float32"),
        "f64": np.array([0.1, -0.0, 5e-324, 8.988465674311579e307, np.nan, -1.7976931348623157e308], dtype="float64"),
        "text": ["", "a", " lead", "trail ", "x" * 244, "O'Neil"],
        "day": pd.to_datetime(["1960-01-01", "1959-12-31", "2024-02-29", None, "1700-01-01", "2200-12-31"]),
        "at": pd.to_datetime(["1960-01-01 00:00:00", "1959-12-31 23:59:59.999", "2024-02-29 12:34:56.789", None, "1700-01-01 00:00:00", "2200-12-31 23:59:59"], format="mixed"),
        "factor": pd.Categorical(["low", "high", None, "low", "middle", "high"]),
    })
    dates = {"day": "td", "at": "tc"}
    for version in (114, 117, 118, 119):
        by_pandas(f"pandas_{version}.dta", typed, convert_dates=dates, version=version)
    world = pd.DataFrame({
        "n": np.arange(6, dtype="int32"),
        "world": ["Zürich", "東京", "😀", "👩‍🔬", "", "한국어"],
        "lengthy": ["x" * 2045, "長" * 600, "", "😀" * 500, "a", "b"],
        "größe": np.array([1.5, np.nan, 0.0, -1.0, 2.0, 3.0]),
    })
    by_pandas("pandas_118_world.dta", world, version=118)
    # strL: texts of any length, which Stata keeps apart from the rows.
    long = pd.DataFrame({
        "n": np.arange(4, dtype="int32"),
        "lengthy": ["x" * 3000, "長" * 70000, "", "short"],
        "other": ["a", "b", "c", "d"],
    })
    by_pandas("pandas_117_strl.dta", long.assign(lengthy=["x" * 3000, "y" * 70000, "", "short"]), version=117, convert_strl=["lengthy"])
    by_pandas("pandas_118_strl.dta", long, version=118, convert_strl=["lengthy"])
    shared = long.assign(other=["short", "x" * 3000, "", "short"])
    by_pandas("pandas_119_strl.dta", shared, version=119, convert_strl=["lengthy", "other"])
    by_pyreadstat("readstat_strl.dta", long)
    # Other units of time, which Stata counts from 1960 in weeks, months, quarters and years.
    units = pd.DataFrame({
        "n": np.arange(4, dtype="int32"),
        "week": pd.to_datetime(["1960-01-01", "1999-12-24", "2024-02-26", None]),
        "month": pd.to_datetime(["1960-01-01", "1999-12-01", "2024-02-01", None]),
        "quarter": pd.to_datetime(["1960-01-01", "1999-10-01", "2024-01-01", None]),
        "year": pd.to_datetime(["1960-01-01", "1999-01-01", "2024-01-01", None]),
    })
    by_pandas("pandas_units.dta", units, version=118, convert_dates={"week": "tw", "month": "tm", "quarter": "tq", "year": "ty"})

    shapes = rng("stata shapes")
    by_pandas("pandas_zero_rows.dta", typed.iloc[:0][["i32", "f64", "text"]], version=118)
    by_pyreadstat("readstat_one_column.dta", pd.DataFrame({"only": holes(shapes, [float(i) for i in range(30)])}))
    wide = pd.DataFrame({f"c{i:03}": ([float(shapes.randrange(1000)) for _ in range(12)] if i % 3 else some_words(shapes, 12)) for i in range(300)})
    by_pyreadstat("readstat_wide.dta", wide)
    by_pandas("pandas_wide.dta", wide, version=118)
    big = stat_frame(rng("stata big"), 6000, STATA_LARGEST)
    by_pyreadstat("readstat_big.dta", big, variable_value_labels=labels)
    by_pandas(
        "pandas_big.dta",
        big.assign(day=pd.to_datetime(big["day"]), at=pd.to_datetime(big["at"])).drop(columns=["clock"]),
        version=118,
        convert_dates={"day": "td", "at": "tc"},
    )

    for name, encoding in files:
        path = os.path.join(ctx.folder, name)
        def read(path, **options):
            if encoding:
                options["encoding"] = encoding
            return pyreadstat.read_dta(path, **options)

        try:
            names, rows, meta = readstat_cells(read, path, tagged=True)
        except pyreadstat.ReadstatError as error:
            # The library does not read what a library wrote. That says nothing about dvn.
            ctx.tally.notes.append(f"{name}: pyreadstat does not read it back: {error}")
            continue
        try:
            head, got = dvn_show(ctx.dvn, ctx.folder, name)
        except Broken as error:
            ctx.broken("stata", name, error)
            continue
        rules = Rules(zero_sign=True, time_in_1960=True, legacy=encoding)
        check_table(ctx.tally, "stata", name, head, got, [spelled(n) for n in names], rows, rules, ctx.self_test)


# Two below the largest double. SPSS uses the largest one and, with a minus, the one
# below it as the ends of a range.
SPSS_LARGEST = 1.7976931348623153e308


def run_spss(ctx):
    import pandas as pd
    import pyreadstat

    files = []
    labels = {"label": {1: "low", 2: "middle", 3: "high"}}

    def write(name, frame, **options):
        pyreadstat.write_sav(frame, os.path.join(ctx.folder, name), **options)
        files.append(name)

    small = stat_frame(rng("spss small"), 60, SPSS_LARGEST)
    write("plain.sav", small, variable_value_labels=labels)
    write("packed.sav", small, variable_value_labels=labels, row_compress=True)
    write("plain.zsav", small, variable_value_labels=labels, compress=True)
    # Values that a variable declares as missing are stored like any other.
    declared = pd.DataFrame({"code": [1.0, 9.0, 3.0, None, 99.0, 95.5], "word": ["a", "NA", "", "b", "NA", "c"]})
    write("declared_missing.sav", declared, missing_ranges={"code": [9, {"lo": 90, "hi": 100}], "word": ["NA"]})
    edges = pd.DataFrame({
        "real": [0.0, -0.0, 5e-324, SPSS_LARGEST, -SPSS_LARGEST, 0.1, 1e16, 1 / 3, None],
        "whole": [-2147483648.0, 2147483647.0, 0.0, -1.0, 9007199254740992.0, -99.0, 251.0, 100.0, None],
    })
    write("edges.sav", edges)
    write("edges_packed.sav", edges, row_compress=True)
    write("edges.zsav", edges, compress=True)
    # The largest double, and the second lowest one. SPSS uses them as the ends of a
    # range, HIGHEST and LOWEST. Its missing value is the lowest double.
    ends = pd.DataFrame({"n": [1.0, 2.0, 3.0], "real": [1.7976931348623157e308, -1.7976931348623155e308, 2.5]})
    write("highest_lowest.sav", ends)
    formats = pd.DataFrame({"money": [1.5, -2.25, None, 1e6], "share": [0.1, 0.25, 1.0, None], "wide": [1.0, 22.0, 333.0, None]})
    write("formats.sav", formats, variable_format={"money": "DOLLAR12.2", "share": "PCT8.1", "wide": "N8"})
    world = pd.DataFrame({
        "n": [1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
        "world": ["Zürich", "東京", "😀", "👩‍🔬", "", "한국어"],
        "spaces": [" lead", "trail ", "  ", "", "a  b", "x"],
        # Texts over 255 bytes are stored in several pieces.
        "long": ["x" * 3000, "長" * 3000, "", "😀" * 2000, "y" * 255, "z" * 256],
        "longest": ["w" * 32767, "", "a", "b" * 300, "c", "d"],
    })
    write("world.sav", world)
    write("world_packed.sav", world, row_compress=True)
    write("world.zsav", world, compress=True)
    shapes = rng("spss shapes")
    write("zero_rows.sav", small.iloc[:0])
    write("one_column.sav", pd.DataFrame({"only": holes(shapes, [float(i) for i in range(30)])}))
    wide = pd.DataFrame({f"c{i:03}": ([float(shapes.randrange(1000)) for _ in range(12)] if i % 3 else some_words(shapes, 12)) for i in range(300)})
    write("wide.sav", wide)
    write("wide.zsav", wide, compress=True)
    big = stat_frame(rng("spss big"), 6000, SPSS_LARGEST)
    write("big.sav", big, variable_value_labels=labels)
    write("big_packed.sav", big, variable_value_labels=labels, row_compress=True)
    write("big.zsav", big, variable_value_labels=labels, compress=True)

    for name in files:
        path = os.path.join(ctx.folder, name)
        names, rows, _ = readstat_cells(pyreadstat.read_sav, path, tagged=False)
        if name == "highest_lowest.sav":
            # ReadStat reports the two range endpoints as missing. Check all three
            # uncompressed records against the writer and use their actual doubles.
            import struct

            with open(path, "rb") as data:
                data.seek(-16 * len(ends), os.SEEK_END)
                records = list(struct.iter_unpack("=dd", data.read()))
            assert records == list(ends.itertuples(index=False, name=None))
            assert len(rows) == len(records)
            rows = [[c_float(n), c_float(value)] for n, value in records]
        try:
            head, got = dvn_show(ctx.dvn, ctx.folder, name)
        except Broken as error:
            ctx.broken("spss", name, error)
            continue
        rules = Rules(zero_sign=True, seconds_in_double=10**6)
        check_table(ctx.tally, "spss", name, head, got, [spelled(n) for n in names], rows, rules, ctx.self_test)


# ---------------------------------------------------------------------------------
# SAS transport files, with pyreadstat.
# ---------------------------------------------------------------------------------


def read_xport(path, **options):
    """pyreadstat.read_xport, which has no user_missing: it gives every missing value
    of a transport file as NaN."""
    import pyreadstat

    options.pop("user_missing", None)
    return pyreadstat.read_xport(path, **options)


def run_xpt(ctx):
    import pandas as pd
    import pyreadstat

    files = []

    def write(name, frame, version=5, **options):
        pyreadstat.write_xport(frame, os.path.join(ctx.folder, name), file_format_version=version, **options)
        files.append(name)

    # readstat does not write the numbers of the highest power of 16 as they are.
    small = stat_frame(rng("xpt small"), 60, 4e74)
    write("plain.xpt", small)
    edges = pd.DataFrame({
        "real": [0.0, -0.0, 5.4e-79, 4e74, -4e74, math.inf, -math.inf, 0.1, 1e16, 1 / 3, None],
        "whole": [-2147483648.0, 2147483647.0, 0.0, -1.0, 9007199254740992.0, -99.0, 251.0, 100.0, 7.0, 8.0, None],
    })
    write("edges.xpt", edges)
    formats = pd.DataFrame({"money": [1.5, -2.25, None, 1e6], "share": [0.1, 0.25, 1.0, None], "wide": [1.0, 22.0, 333.0, None]})
    write("formats.xpt", formats, variable_format={"money": "DOLLAR12.2", "share": "PERCENT8.1", "wide": "Z8"})
    # Rows of nothing but blanks. Those at the end may be what fills the last record, so
    # the last row here is none of them.
    words = pd.DataFrame({"a": ["x", "", "", " y", "", "z"], "b": ["", "", "", "", "", "end"]})
    write("words.xpt", words)
    shapes = rng("xpt shapes")
    write("one_column.xpt", pd.DataFrame({"only": holes(shapes, [float(i) for i in range(30)])}))
    wide = pd.DataFrame({f"c{i:03}": ([float(shapes.randrange(1000)) for _ in range(12)] if i % 3 else some_words(shapes, 12)) for i in range(300)})
    write("wide.xpt", wide)
    write("big.xpt", stat_frame(rng("xpt big"), 6000, 4e74))
    # Version 8: names of up to 32 bytes, labels in a part of their own, and a count of
    # the rows, so that rows of blanks at the end are rows.
    write("plain_8.xpt", small, version=8)
    write("edges_8.xpt", edges, version=8)
    long_names = {name: f"{name}_with_a_name_of_up_to_32"[:32] for name in formats}
    write("names_8.xpt", formats.rename(columns=long_names), version=8,
          variable_format={long_names["money"]: "DOLLAR12.2", long_names["wide"]: "Z8"},
          column_labels=["m" * 100, "", "a short label"])
    write("words_8.xpt", pd.DataFrame({"a": ["x", "", "", " y", "", ""], "b": ["", "", "", "", "", ""]}), version=8)
    write("big_8.xpt", stat_frame(rng("xpt big 8"), 6000, 4e74), version=8)

    for name in files:
        path = os.path.join(ctx.folder, name)
        try:
            names, rows, _ = readstat_cells(read_xport, path, tagged=False)
        except pyreadstat.ReadstatError as error:
            ctx.tally.notes.append(f"{name}: pyreadstat does not read it back: {error}")
            continue
        try:
            head, got = dvn_show(ctx.dvn, ctx.folder, name)
        except Broken as error:
            ctx.broken("xpt", name, error)
            continue
        rules = Rules(zero_sign=True, seconds_in_double=10**6, family="xpt")
        check_table(ctx.tally, "xpt", name, head, got, [spelled(n) for n in names], rows, rules, ctx.self_test)
