"""Find and check native statistical files supplied locally."""
from __future__ import annotations

import os
import re
import shutil
import subprocess

from .cells import NESTED, NULL, Rules, c_int, compare
from .check import Broken, check_table, dvn_show, spelled
from .stat import plain, read_xport, readstat_cells


def native_files(extra):
    """Sample files that libraries bring along: the packages foreign and haven of R,
    and linearmodels and pyfixest of Python. Nothing is fetched: what is not installed
    is not checked."""
    import importlib.util

    folders = list(extra)
    if shutil.which("Rscript"):
        ask = "for (p in c('haven', 'foreign')) cat(system.file(package = p), ';')"
        done = subprocess.run([shutil.which("Rscript"), "--vanilla", "-e", ask], capture_output=True)
        folders += [part.strip() for part in done.stdout.decode("utf-8", "replace").split(";") if part.strip()]
    for module in ("linearmodels", "pyfixest"):
        spec = importlib.util.find_spec(module)
        if spec and spec.submodule_search_locations:
            folders += list(spec.submodule_search_locations)
    found = []
    for folder in folders:
        for at, _, names in os.walk(folder):
            found += [os.path.join(at, name) for name in names if name.lower().endswith((".dta", ".sav", ".zsav", ".sas7bdat", ".xpt"))]
    return sorted(found)


def stata_version(path):
    with open(path, "rb") as file:
        start = file.read(32)
    tagged = re.match(rb"<stata_dta><header><release>(\d+)", start)
    return int(tagged[1]) if tagged else start[0]


def without_deleted(got, rows, rules):
    """The rows of dvn that are the rows of the library, in their order, or None if
    some row of the library is not among them."""
    kept, at = [], 0
    for want in rows:
        while at < len(got):
            values = got[at].get("values", [])
            at += 1
            if len(values) == len(want) and all(compare(v, r, rules) is None for v, r in zip(values, want)):
                kept.append({"type": "row", "row": len(kept) + 1, "values": values})
                break
        else:
            return None
    return kept


def run_native(ctx):
    import pyreadstat

    files = native_files(ctx.native)
    if not files:
        ctx.tally.notes.append("files of Stata, SAS and SPSS themselves: no library that brings some is installed")
        return
    unread = []
    for path in files:
        folder, name = os.path.split(path)
        label = f"{os.path.basename(os.path.dirname(folder))}/{os.path.basename(folder)}/{name}"
        if os.path.getsize(path) == 0:
            continue
        kind = name.lower().rsplit(".", 1)[1]
        family = {"dta": "stata", "sas7bdat": "sas", "xpt": "xpt"}.get(kind, "spss")
        read = {"dta": pyreadstat.read_dta, "sas7bdat": pyreadstat.read_sas7bdat, "xpt": read_xport}.get(kind, pyreadstat.read_sav)
        try:
            names, rows, meta = readstat_cells(read, path, tagged=family in ("stata", "sas"))
        except Exception:
            # The library does not read the file, so there is nothing to compare with.
            unread.append(label)
            continue
        try:
            head, got = dvn_show(ctx.dvn, folder, name)
        except Broken as error:
            # Rule: the guide says a transport file with more than one table is not read.
            # dvn says so.
            if kind == "xpt" and "more than one table" in str(error):
                ctx.tally.notes.append(f"{label}: {str(error).rsplit(': ', 1)[-1]}")
                continue
            ctx.broken("native", label, error)
            continue
        # Rule: a time with leap seconds (%tC of Stata) is shown as the number that is
        # stored, as the reader says: turning it into a moment needs a table of them.
        for n, column in enumerate(names):
            if (getattr(meta, "original_variable_types", {}).get(column) or "").startswith("%tC"):
                stored = read(path, output_format="dict", disable_datetime_conversion=True)[0][column]
                for row, value in zip(rows, stored):
                    row[n] = c_int(int(value)) if plain(value) is not None else NULL
        # Rule: up to version 105 of Stata the missing value of a double is 2 to the power
        # of 333, as pandas reads it and as the files of Stata's own tests name the column
        # that holds it. readstat gives that number. dvn shows a missing value.
        if family == "stata" and stata_version(path) <= 105:
            for row in rows:
                for n, cell in enumerate(row):
                    if cell[0] == "float" and cell[1] == 2.0 ** 333:
                        row[n] = NULL
        # Stata files name no encoding. Since version 118 their text is UTF-8.
        modern = family == "stata" and stata_version(path) >= 118
        encoding = meta.file_encoding or ("utf-8" if modern else "latin-1")
        if family == "stata":
            rules = Rules(zero_sign=True, time_in_1960=True, legacy=encoding, family=family)
        else:
            rules = Rules(zero_sign=True, seconds_in_double=10**6, legacy=encoding, family=family)
        # A native file may hold binary or oversized strL sections. The generated
        # files above must give every value, including references across columns.
        types = [column.get("type") for column in head["columns"]]
        for n, column in enumerate(types[: len(names)]):
            if column not in ("number", "text", "date", "datetime", "time") and meta.readstat_variable_types[names[n]] == "string":
                for row in rows:
                    row[n] = NESTED
        # Rule: SAS leaves a row that was deleted where it is and marks it. dvn shows
        # such rows as well, and says so. Every row of the library must then be among
        # those of dvn, in the same order.
        if len(got) > len(rows) and any("marked as deleted" in note for note in head.get("notes", [])):
            kept = without_deleted(got, rows, rules)
            if kept is not None:
                ctx.tally.notes.append(f"{label}: dvn shows {len(got) - len(rows)} rows more, which the file marks as deleted, and says so")
                head, got = dict(head, rows=len(kept)), kept
        check_table(ctx.tally, "native", label, head, got, [spelled(n) for n in names], rows, rules, ctx.self_test)
    if unread:
        ctx.tally.notes.append(f"{len(unread)} files that pyreadstat does not read: nothing to compare with")
