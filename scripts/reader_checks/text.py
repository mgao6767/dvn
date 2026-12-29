"""Compare delimited files with Python's CSV reader and fixed-width IPAC with Astropy."""
from __future__ import annotations

import csv
import datetime as dt
import os

from .cells import NULL, Rules, c_float, c_int, c_text
from .check import Broken, check_table, dvn_show, short, spelled
from .samples import AWKWARD_NAMES, WORDS, holes, rng, some_floats, some_words


def unquoted(field):
    """Rule: the interface says a value of delimited text comes as the characters
    between the delimiters, with their quotes. RFC 4180 says what they stand for."""
    if len(field) >= 2 and field[0] == '"' and field[-1] == '"':
        return field[1:-1].replace('""', '"')
    return field


def run_text(ctx):
    import pandas as pd

    r = rng("text")
    cases = []  # (name, delimiter, whether line 1 holds the names, format that dvn names)

    def write(name, frame, header=True, sep=",", **options):
        path = os.path.join(ctx.folder, name)
        # pandas ends a line as the system does unless it is told.
        options.setdefault("lineterminator", "\n")
        frame.to_csv(path, index=False, sep=sep, header=header, **options)
        return path

    n = 40
    typed = pd.DataFrame({
        "id": range(n),
        "whole": pd.array(holes(r, [r.randrange(-(2**63), 2**63) for _ in range(n)]), dtype="Int64"),
        "real": holes(r, some_floats(r, n)),
        "flag": pd.array(holes(r, [r.random() < 0.5 for _ in range(n)]), dtype="boolean"),
        "word": holes(r, some_words(r, n)),
        "code": [f"{r.randrange(1000):05}" for _ in range(n)],
        "day": holes(r, [dt.date(1990 + r.randrange(40), 1 + r.randrange(12), 1 + r.randrange(28)).isoformat() for _ in range(n)]),
        "empty": [""] * n,
    })
    write("typed.csv", typed)
    cases.append(("typed.csv", ",", True, "csv"))
    write("typed.tsv", typed, sep="\t")
    cases.append(("typed.tsv", "\t", True, "tsv"))
    write("typed_semicolon.csv", typed, sep=";")
    cases.append(("typed_semicolon.csv", ";", True, "csv"))
    write("typed_pipe.txt", typed, sep="|")
    cases.append(("typed_pipe.txt", "|", True, "csv"))
    write("typed_crlf.csv", typed, lineterminator="\r\n")
    cases.append(("typed_crlf.csv", ",", True, "csv"))
    write("typed_all_quoted.csv", typed, quoting=csv.QUOTE_ALL)
    cases.append(("typed_all_quoted.csv", ",", True, "csv"))

    quoting = pd.DataFrame({
        "n": range(8),
        "text": ["plain", "comma, inside", 'quote "inside"', "", " lead", "trail ", "'apostrophe", "semi;colon|pipe"],
        "world": ["Zürich", "東京", "😀", "👩‍🔬", "naïve", "", "한국어", "Łódź"],
    })
    write("quoting.csv", quoting)
    cases.append(("quoting.csv", ",", True, "csv"))
    write("quoting.tsv", quoting, sep="\t")
    cases.append(("quoting.tsv", "\t", True, "tsv"))

    names = pd.DataFrame({name: [r.randrange(100) for _ in range(5)] for name in AWKWARD_NAMES})
    write("names.csv", names)
    cases.append(("names.csv", ",", True, "csv"))

    long = pd.DataFrame({"n": [1, 2, 3], "text": ["x" * 3000, "長" * 70000, "😀" * 3000]})
    write("long.csv", long)
    cases.append(("long.csv", ",", True, "csv"))

    wide = pd.DataFrame({f"c{i:03}": [r.randrange(1000) if i % 2 else r.choice(WORDS) for _ in range(10)] for i in range(300)})
    write("wide.csv", wide)
    cases.append(("wide.csv", ",", True, "csv"))

    m = 6000
    big = pd.DataFrame({
        "id": range(m),
        "real": holes(r, some_floats(r, m)),
        "word": holes(r, some_words(r, m)),
        "note": holes(r, [r.choice(["a, b", 'say "hi"', "plain", "東京, 日本"]) for _ in range(m)]),
    })
    write("big.csv", big)
    cases.append(("big.csv", ",", True, "csv"))
    write("big.tsv", big, sep="\t")
    cases.append(("big.tsv", "\t", True, "tsv"))

    # Rule: the guide says the first row gives the names if it holds only texts above
    # a row with a number. A table of texts alone has no such row, so all its lines
    # are rows and its columns have no names.
    words = pd.DataFrame({"a": ["x", "y"], "b": ["Zürich", "東京"]})
    write("only_text.csv", words)
    cases.append(("only_text.csv", ",", False, "csv"))
    # The same holds for names without a row below them.
    write("zero_rows.csv", typed.iloc[:0])
    cases.append(("zero_rows.csv", ",", False, "csv"))
    write("no_names.csv", typed[["id", "real", "word"]], header=False)
    cases.append(("no_names.csv", ",", False, "csv"))

    # The first number follows a quoted line break. A line inside the next field
    # looks like a record on its own, and two quotes stand for a single one.
    for delimiter, kind in [(",", "csv"), ("\t", "tsv"), (";", "csv"), ("|", "csv")]:
        name = f"line_break_{ord(delimiter)}.{kind}"
        with open(os.path.join(ctx.folder, name), "w", newline="", encoding="utf-8") as file:
            writer = csv.writer(file, delimiter=delimiter, lineterminator="\r\n")
            writer.writerows([["note", "id"], ["first\nsecond", 1],
                              [f'東京\r\nsay{delimiter}"hi"\nlast', 2], ["plain", 3]])
        cases.append((name, delimiter, True, kind))

    for name, delimiter, named, kind in cases:
        path = os.path.join(ctx.folder, name)
        with open(path, newline="", encoding="utf-8") as file:
            reader = csv.reader(file, delimiter=delimiter)
            records, lines = [], [1]
            for record in reader:
                records.append(record)
                lines.append(reader.line_num + 1)
        try:
            head, rows = dvn_show(ctx.dvn, ctx.folder, name)
        except Broken as error:
            ctx.broken("text", name, error)
            continue
        found = []
        if head.get("format") != kind:
            found.append(("text", name, "-", "-", f"format {head.get('format')}", f"format {kind}", "another format"))
        got = [column.get("name") for column in head["columns"]]
        if named:
            # Rule: a name is written so that it stays in one line, as `spelled` says.
            want = [spelled(field) for field in records[0]]
            got = [None if g is None else unquoted(g) for g in got]
            body, first = records[1:], 2
        else:
            want = [None] * len(records[0])
            body, first = records, 1
        if got != want:
            found.append(("text", name, "names", "names", short(got, 200), short(want, 200), "other names, or another view of line 1"))
        if len(rows) != len(body):
            found.append(("text", name, "-", "-", f"{len(rows)} rows", f"{len(body)} rows", "another number of rows"))
        cells = 0
        seen = False
        for i, (row, record) in enumerate(zip(rows, body)):
            line = lines[i + first - 1]
            values = row.get("values", [])
            if row.get("line") != line or len(values) != len(record) or row.get("irregular"):
                found.append(("text", name, line, "-", short(values, 120), short(record, 120), "another line or another number of values"))
                continue
            for column, (value, field) in enumerate(zip(values, record)):
                # Text has no types and no missing value: every cell is a string, and
                # it must be the field that the csv module reads, quotes resolved.
                ok = isinstance(value, str) and unquoted(value) == field
                if not ok:
                    found.append(("text", name, line, column + 1, short(value), short(field), "another text"))
                cells += 1
                if ctx.self_test and not seen and ok:
                    seen = True
                    ctx.tally.mutations += 1
                    if unquoted(value) == field + "x":
                        ctx.tally.missed.append((name, line, column + 1, field))
        ctx.tally.add("text", files=1, cells=cells)
        ctx.tally.mismatches.extend(found)


def run_ipac(ctx):
    from astropy.io import ascii
    from astropy.table import MaskedColumn, Table
    import io
    import numpy as np

    source = Table({
        "id": ["001004", "001005", "001006", "001007"],
        "caption": ['"a|b"|c|d|e', "a|b|c|d", "alpha", "two words"],
        "count": MaskedColumn([7, 0, -5, 9007199254740993], mask=[0, 1, 0, 0]),
        "flux": MaskedColumn([1.25, -2.3e-7, 0.0, 5.5], mask=[0, 0, 1, 0], unit="Jy"),
    })
    out = io.StringIO()
    ascii.write(source, out, format="ipac")
    lines = out.getvalue().splitlines()
    for i in range(8):
        name = f"observations-{i}.tbl"
        ending = "\r\n" if i & 1 else "\n"
        prefix = ["\\ Observations"] if i & 2 else []
        data = ending.join(prefix + lines) + ("" if i & 4 else ending)
        path = os.path.join(ctx.folder, name)
        with open(path, "wb") as file:
            file.write(data.encode("ascii"))
        ref = ascii.read(path, format="ipac", guess=False)
        try:
            head, got = dvn_show(ctx.dvn, ctx.folder, name)
            if head.get("format") != "ipac":
                raise Broken("the four-line header was not recognised")
        except Broken as error:
            ctx.broken("ipac", name, error)
            continue
        kinds = [c_text, c_text, c_int, c_float]
        rows = [[NULL if np.ma.is_masked(v) else cell(v) for v, cell in zip(row, kinds)]
                for row in ref]
        check_table(ctx.tally, "ipac", name, head, got, ref.colnames, rows, Rules(), ctx.self_test)
