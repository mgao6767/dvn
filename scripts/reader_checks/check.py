"""Run dvn, check the shape and cells of each table and record discrepancies."""
from __future__ import annotations

import datetime as dt
import json
import subprocess
import unicodedata

from .cells import DAY_NS, EPOCH, FIRST_DAY, LAST_DAY, compare, mutated


class Broken(Exception):
    """dvn did not answer as the interface says."""


def dvn_show(dvn, folder, name, sheet=None):
    """The columns and the rows that `dvn show --json` gives for a file.

    With --json there is no limit unless one is given, so this is the whole table. The
    last line must say so: type "end" with "complete" true.
    """
    command = [dvn, "show", name, "--json"]
    if sheet is not None:
        command += ["--sheet", sheet]
    done = subprocess.run(command, cwd=folder, capture_output=True)
    if done.returncode != 0:
        raise Broken(f"exit code {done.returncode}: {done.stderr.decode('utf-8', 'replace').strip()}")
    try:
        lines = [json.loads(line) for line in done.stdout.decode("utf-8").splitlines()]
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise Broken(f"the answer is no JSON in UTF-8: {error}") from None
    if len(lines) < 2 or lines[0].get("type") != "file" or lines[-1].get("type") != "end":
        raise Broken("the answer does not start with a file line and end with an end line")
    head, rows, end = lines[0], lines[1:-1], lines[-1]
    if any(row.get("type") != "row" for row in rows):
        raise Broken("a line between the first and the last is no row")
    if end.get("complete") is not True:
        raise Broken(f"the answer is not complete: {'; '.join(head.get('notes', []))}")
    if end.get("shown") != len(rows):
        raise Broken(f"end says {end.get('shown')} rows, and {len(rows)} came")
    return head, rows


# ---------------------------------------------------------------------------------
# The result of a run.
# ---------------------------------------------------------------------------------


class Tally:
    def __init__(self):
        self.files = {}
        self.cells = {}
        self.unread = {}
        self.mismatches = []  # (format, file, row, column, dvn, library, why)
        self.skipped = []  # (format, why)
        self.notes = []
        self.mutations = 0
        self.missed = []

    def add(self, fmt, files=0, cells=0, unread=0):
        self.files[fmt] = self.files.get(fmt, 0) + files
        self.cells[fmt] = self.cells.get(fmt, 0) + cells
        self.unread[fmt] = self.unread.get(fmt, 0) + unread


def short(value, most=70):
    text = value if isinstance(value, str) else json.dumps(value, ensure_ascii=False)
    text = repr(text) if isinstance(value, str) else text
    return text if len(text) <= most else f"{text[:most]}... ({len(text)} characters)"


def show_ref(ref):
    kind = ref[0]
    if kind == "null":
        return "missing"
    if kind == "nested":
        return "a nested value"
    if kind == "date":
        if not FIRST_DAY <= ref[1] <= LAST_DAY:
            return f"day {ref[1]} since 1970"
        return f"date {dt.date.fromordinal(ref[1] + EPOCH)}"
    if kind == "stamp":
        days, rest = divmod(ref[1], DAY_NS)
        if not FIRST_DAY <= days <= LAST_DAY:
            return f"moment {ref[1]}ns since 1970"
        return f"moment {dt.date.fromordinal(days + EPOCH)} +{rest}ns{' with zone' if ref[2] else ''}"
    if kind == "time":
        return f"time {ref[1]}ns after midnight"
    if kind == "float":
        return f"float{ref[2]} {ref[1]!r}"
    if kind in ("text", "bytes"):
        return f"{kind} {short(ref[1]) if kind == 'text' else short(repr(ref[1]))}"
    return f"{kind} {ref[1]}"


def spelled(name):
    """Rule: the name of a column of a typed format is written so that it stays in one
    line and other bytes always give another name: a backslash twice, a tab as \\t, a
    line break as \\n or \\r, and a character that controls a terminal as \\u{...}
    with its number in hexadecimal. Values are not written like this, only names."""
    out = []
    for c in name:
        if c == "\\":
            out.append("\\\\")
        elif c in "\t\r\n":
            out.append({"\t": "\\t", "\r": "\\r", "\n": "\\n"}[c])
        elif unicodedata.category(c) == "Cc" or c in UNSEEN:
            out.append("\\u{%x}" % ord(c))
        else:
            out.append(c)
    return "".join(out)


UNSEEN = set("\u200b\u200e\u200f\u061c\ufeff") | {chr(c) for c in range(0x2028, 0x202F)} | {chr(c) for c in range(0x2060, 0x206A)}


def check_table(tally, fmt, file, head, rows, names, table, rules, self_test, row_key="row", first_row=1):
    """Compare what dvn gave with the names and the cells of the reference. The names
    are as dvn writes them: see `spelled`."""
    found = []

    def differs(row, column, dvn, library, why):
        found.append((fmt, file, row, column, dvn, library, why))

    got_names = [column.get("name") for column in head.get("columns", [])]
    if got_names != names:
        if len(got_names) != len(names):
            differs("-", "-", f"{len(got_names)} columns", f"{len(names)} columns", "another number of columns")
        for n, (a, b) in enumerate(zip(got_names, names)):
            if a != b:
                differs("names", n + 1, short(a), short(b), "another name")
    counted = head.get("rows", head.get("lines"))
    if len(rows) != len(table):
        differs("-", "-", f"{len(rows)} rows", f"{len(table)} rows", "another number of rows")
    if "rows" in head and counted != len(table):
        differs("-", "-", f"rows: {counted}", f"{len(table)} rows", "the file line counts other rows")
    cells = unread = 0
    seen = set()
    for n, (row, want) in enumerate(zip(rows, table)):
        if row.get(row_key) != n + first_row:
            differs(n + first_row, "-", f"{row_key} {row.get(row_key)}", f"{row_key} {n + first_row}", "another number of the row")
        values = row.get("values", [])
        if len(values) != len(want):
            differs(n + first_row, "-", f"{len(values)} values", f"{len(want)} values", "another number of values")
            continue
        for column, (value, ref) in enumerate(zip(values, want)):
            why = compare(value, ref, rules)
            label = names[column] if column < len(names) and names[column] is not None else column + 1
            if why:
                differs(n + first_row, label, short(value), show_ref(ref), why)
            if isinstance(value, dict) and "not_read" in value:
                unread += 1
            else:
                cells += 1
            if self_test and (column, ref[0]) not in seen:
                # One cell of every kind in every column: the comparison must notice
                # if the reference is another value.
                seen.add((column, ref[0]))
                tally.mutations += 1
                if not why and compare(value, mutated(ref), rules) is None:
                    tally.missed.append((file, n + first_row, label, show_ref(ref)))
    tally.add(fmt, files=1, cells=cells, unread=unread)
    tally.mismatches.extend(found)


class Context:
    def __init__(self, dvn, folder, tally, self_test, native):
        self.native = native
        self.dvn, self.folder, self.tally, self.self_test = dvn, folder, tally, self_test

    def broken(self, fmt, file, error):
        """dvn gave no table for a file. That counts as a mismatch of the whole file."""
        self.tally.add(fmt, files=1)
        self.tally.mismatches.append((fmt, file, "-", None, str(error), "a table", "dvn did not show the file"))
