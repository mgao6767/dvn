#!/usr/bin/env python3
"""Check the readers of dvn against established libraries, cell by cell.

    python scripts/crosscheck.py PATH_TO_DVN [--keep DIR] [--require-all] [--self-test]
                                 [--only FORMAT]

For every format the script writes small generated tables with a library, reads each
file back with a library, reads it with `dvn show FILE --json`, and compares the names
of the columns, the number of rows and every cell. All data is generated here from a
fixed seed. Nothing is downloaded and no file outside the working folder is read.

The libraries are pandas, pyarrow, pyreadstat, pyreadr, openpyxl, XlsxWriter, xlwt, xlrd,
NumPy, Astropy, NiBabel, mrcfile, h5py, hdf5plugin, netCDF4, SciPy,
hdf5storage and R itself if Rscript is installed.
A format whose library is missing is skipped and named.
With --require-all that fails the run. With --self-test the script also changes cells
of the reference, one of every kind in every column, and fails if the comparison does
not notice: this shows that the comparison can fail at all.

The reference is what the library reads back from the file, not what the script meant
to write: a writer may change a value, and that is no fault of dvn.

How a cell is compared depends on its type in the file, never on what makes a run pass:

  number    dvn's text is parsed and must give exactly the stored number: an integer
            digit for digit, a float as the same float of the width of its column.
  missing   null in JSON. Delimited text and Excel have no missing value, only "".
  date      parsed as a day.
  datetime  parsed to nanoseconds. A "Z" at the end says that the file names a zone.
  time      parsed to nanoseconds since midnight.
  text      the same characters. Bytes that are not UTF-8 come as {"base64": ...}.

Where dvn documents another view of a value than the library has, the rule is written
out at the place that applies it, with the word "Rule:". Search for it to see them all.

A difference that is understood and reported is listed in KNOWN. It is printed under
"Known differences" on every run and does not fail the run. An entry of KNOWN that no
longer differs fails the run, so that it gets removed.

Exit code 0: every cell agreed. 1: a mismatch, or with --require-all a skipped format.
"""
from __future__ import annotations

import argparse
import base64
import csv
import datetime as dt
import json
import math
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
import unicodedata
from decimal import Decimal
from fractions import Fraction

SEED = 20260101

# Differences that are understood. The key is (file, column), and a column of None
# stands for the file as a whole. An entry lists each difference by its row and by what
# dvn shows there, and says who is right. Any other difference of the same column is a
# mismatch like every other, and a listed one that is not seen fails the run.
KNOWN: dict[tuple[str, str | None], tuple[list[tuple[object, str]], str]] = {}

# What no library here can write, or what dvn says it does not read. These never fail.
NOT_COVERED = [
    ("sas7bdat", "check-diff.py generates pairs with pyreadstat. Files that SAS wrote are checked where a package brings them or --native names them"),
    ("SAS transport (.xpt) with several tables", "dvn says it does not read them"),
    ("R save() files (.RData)", "dvn says it does not read them, only saveRDS files"),
    ("R files packed with xz or bzip2", "dvn says it does not read them"),
    ("Binary and oversized Stata strL sections", "only long strings stored as text within the reader's limits are generated"),
    ("Parquet packed with Brotli, and nested columns", "dvn says it does not read them: their cells count as not read"),
    ("Excel .xlsb", "no Python library writes it"),
    ("Formulas in Excel", "openpyxl and xlwt write no cached result for dvn to show"),
]


# ---------------------------------------------------------------------------------
# Reference cells. Every reader below turns what its library read into these.
# ---------------------------------------------------------------------------------

NULL = ("null",)
# A value that dvn says it does not read.
NESTED = ("nested",)


def c_int(v):
    return ("int", int(v))


def c_float(v, bits=64):
    return ("float", float(v), bits)


def c_bool(v):
    return ("bool", bool(v))


def c_text(v):
    return ("text", v)


def c_bytes(v):
    return ("bytes", bytes(v))


def c_date(days):
    """Days since 1970-01-01."""
    return ("date", int(days))


def c_stamp(nanos, zone=False):
    """Nanoseconds since 1970-01-01 00:00:00, and whether the file names a zone."""
    return ("stamp", int(nanos), bool(zone))


def c_time(nanos):
    """Nanoseconds since midnight."""
    return ("time", int(nanos))


def c_decimal(v, scale):
    return ("decimal", v, scale)


def c_tagged(letter):
    """A special missing value of Stata, such as .a"""
    return ("tagged", letter)


EPOCH = dt.date(1970, 1, 1).toordinal()
DAY_NS = 86_400 * 10**9
# The first day of the year 1 and the last day of the year 9999, counted from 1970.
FIRST_DAY = dt.date(1, 1, 1).toordinal() - EPOCH
LAST_DAY = dt.date(9999, 12, 31).toordinal() - EPOCH


def days_of(d: dt.date) -> int:
    return d.toordinal() - EPOCH


def nanos_of(d: dt.datetime) -> int:
    whole = days_of(d.date()) * 86_400 + d.hour * 3600 + d.minute * 60 + d.second
    return whole * 10**9 + d.microsecond * 1000


def time_nanos(t: dt.time) -> int:
    return ((t.hour * 3600 + t.minute * 60 + t.second) * 10**6 + t.microsecond) * 1000


class Rules:
    """What a format does that the comparison has to know."""

    def __init__(self, zero_sign=True, time_in_1960=False, legacy=None, seconds_in_double=None, beyond=None, family=None):
        # Rule: Parquet, Stata and SPSS files show -0 as "-0". For Feather, R and Excel
        # dvn shows "0": its readers say "there are two zeros" and write one of them.
        self.zero_sign = zero_sign
        # Rule: Stata has no type for a time of day. A library reads a %tc column that
        # is formatted as HH:MM:SS as times. dvn shows the moment that is stored, which
        # is that time on 1960-01-01.
        self.time_in_1960 = time_in_1960
        # Rule: text of a file that names no encoding (Stata before 118) is shown as
        # text if its bytes are UTF-8 and as base64 of the stored bytes otherwise. The
        # library decodes those bytes with this encoding.
        self.legacy = legacy
        # Rule: SPSS and R store a moment as seconds in a double: SPSS since 1582, R
        # since 1970. Few moments with a fraction are stored exactly. dvn shows a
        # moment of SPSS rounded to milliseconds and one of R rounded to microseconds.
        # This is that step in nanoseconds. dvn is right if it shows the nearest step:
        # a whole number of steps, within half a step of the reference.
        self.seconds_in_double = seconds_in_double
        # Rule: a day or a moment outside the years 1 to 9999 is shown as the number
        # that is stored. Parquet: "N days" and "N ns". Feather: the days, and the
        # seconds with their fraction.
        self.beyond = beyond
        # Rules for files that Stata ("stata"), SAS ("sas") or SPSS ("spss") wrote, which
        # use more of these formats than a library writes:
        # - dvn knows display formats for days and times that the library leaves as the
        #   stored number, such as %d of Stata, MONYY of SAS and QYR of SPSS. The day or
        #   moment that dvn shows must then be that number, counted the way of the
        #   program: days or milliseconds since 1960 in Stata, days or seconds since
        #   1960 in SAS, seconds since 14 October 1582 in SPSS.
        # - The interface says a time with more to it than milliseconds is given as its
        #   number. That number must be the moment of the library in seconds since
        #   1960, or since midnight. The library cuts it to microseconds.
        # - A text whose width cuts a character in two is no UTF-8. The interface says
        #   such bytes come as base64. The library drops the cut character.
        self.family = family


def dated(text, number, family):
    """None if the day, moment or time that dvn shows is the stored number."""
    since = days_of(dt.date(1582, 10, 14) if family == "spss" else dt.date(1960, 1, 1))
    number = Fraction(number)
    day, moment, clock = parse_day(text), parse_moment(text), parse_time(text)
    if day is not None:
        want = number / 86400 if family == "spss" else number
        return None if day - since == want else "is another day than the stored number"
    # Stata stores milliseconds, which dvn shows as they are. The others store seconds
    # in a double, of which dvn shows the nearest millisecond.
    unit, step = (10**6, 0) if family == "stata" else (10**9, 10**6)
    if moment is not None:
        near = abs(moment[0] - since * DAY_NS - number * unit) * 2 <= step
        return None if near and not moment[1] else "is another moment than the stored number"
    if clock is not None and family in ("sas", "xpt"):
        return None if abs(clock - number * unit) * 2 <= step else "is another time than the stored number"
    return "is no number"


def fine(text, nanos):
    """None if the number that dvn shows is this time in seconds, and has more to it
    than milliseconds."""
    if not re.match(r"-?\d+\.\d+\Z", text):
        return "is no date with a time"
    got = Fraction(Decimal(text)) * 10**9
    if got % 10**6 == 0:
        return "is a number although the time has no more than milliseconds"
    return None if abs(got - nanos) < 1000 else "is another number of seconds"


def cut_within(stored, whole):
    """Whether the bytes are this text and the start of one more character."""
    rest = stored[len(whole) :]
    return stored.startswith(whole) and 0 < len(rest) < 4 and rest[0] >= 0xC0 and all(0x80 <= b < 0xC0 for b in rest[1:])


NUMBER = re.compile(r"-?(\d+(\.\d+)?(e-?\d+)?|inf|Inf|NaN)\Z")
DAY = re.compile(r"(\d{4})-(\d\d)-(\d\d)\Z")
MOMENT = re.compile(r"(\d{4})-(\d\d)-(\d\d) (\d\d):(\d\d):(\d\d)(?:\.(\d{1,9}))?(Z)?\Z")
CLOCK = re.compile(r"(\d{2,}):(\d\d):(\d\d)(?:\.(\d{1,9}))?\Z")


def parse_day(text):
    m = DAY.match(text)
    if not m:
        return None
    try:
        return days_of(dt.date(int(m[1]), int(m[2]), int(m[3])))
    except ValueError:
        return None


def parse_clock(hours, minutes, seconds, part):
    if int(minutes) > 59 or int(seconds) > 59:
        return None
    whole = int(hours) * 3600 + int(minutes) * 60 + int(seconds)
    return whole * 10**9 + int((part or "").ljust(9, "0"))


def parse_moment(text):
    """Nanoseconds since 1970 and whether a Z ends the text."""
    m = MOMENT.match(text)
    if not m:
        return None
    day = parse_day(text[:10])
    clock = parse_clock(m[4], m[5], m[6], m[7])
    if day is None or clock is None or clock >= DAY_NS:
        return None
    return day * DAY_NS + clock, m[8] is not None


def parse_time(text):
    m = CLOCK.match(text)
    return parse_clock(m[1], m[2], m[3], m[4]) if m else None


def same_float(text, want, bits, rules):
    """None if the text is the float `want` of a column that is `bits` wide."""
    if not NUMBER.match(text):
        return "is no number"
    got = float(text)
    if math.isnan(want):
        return None if text == "NaN" else "is not NaN"
    if math.isnan(got):
        return "is NaN"
    if bits < 64:
        # Rule: a column of 32 or 16 bits holds fewer numbers than a text can name. The
        # text is right if it names the stored number among those of that width. dvn
        # writes the shortest such text for Parquet and Stata, and for Feather all
        # digits of the same number as a double.
        import numpy

        narrow = numpy.float32 if bits == 32 else numpy.float16
        with numpy.errstate(over="ignore"):
            got, want = float(narrow(got)), float(narrow(want))
    if got != want:
        return "is another number"
    if want == 0 and rules.zero_sign and math.copysign(1, got) != math.copysign(1, want):
        return "has the other sign of zero"
    if want == 0 and not rules.zero_sign and text != "0":
        return "is no plain 0"
    return None


def compare(dvn, ref, rules):
    """None if dvn's JSON value shows the reference cell, else what is wrong."""
    kind = ref[0]
    if kind == "nested":
        # Rule: the interface says a value that dvn does not read comes as an object
        # with "not_read". These cells are counted apart and never taken as compared.
        ok = isinstance(dvn, dict) and "not_read" in dvn
        return None if ok else "should say not_read"
    if kind == "null":
        return None if dvn is None else "should be null"
    if dvn is None:
        return "is null"
    if kind == "bytes" or (kind == "text" and (isinstance(dvn, dict) or rules.legacy)):
        # Rule: the interface says bytes that are not UTF-8 come as {"base64": ...}.
        # Bytes that are UTF-8 come as text.
        if kind == "text":
            if rules.legacy is None:
                return "is base64, but the text is UTF-8"
            try:
                want = ref[1].encode(rules.legacy)
            except (UnicodeEncodeError, LookupError):
                want = ref[1].encode("utf-8")
            if rules.family and isinstance(dvn, dict) and set(dvn) == {"base64"}:
                if cut_within(base64.b64decode(dvn["base64"]), ref[1].encode("utf-8")):
                    return None
        else:
            want = ref[1]
        try:
            as_text = want.decode("utf-8")
        except UnicodeDecodeError:
            as_text = None
        if isinstance(dvn, dict):
            if set(dvn) != {"base64"}:
                return "is an object without base64"
            if as_text is not None:
                return "is base64 although the bytes are UTF-8"
            return None if base64.b64decode(dvn["base64"]) == want else "has other bytes"
        if as_text is None:
            return "is text although the bytes are not UTF-8"
        return None if dvn == as_text else "has other bytes"
    if not isinstance(dvn, str):
        return "is no string"
    if kind == "text":
        return None if dvn == ref[1] else "is another text"
    if kind == "tagged":
        # Rule: the interface says special missing values keep their names, as ".a".
        return None if dvn == "." + ref[1] else "should be ." + ref[1]
    if kind in ("int", "float") and rules.family and not NUMBER.match(dvn):
        return dated(dvn, ref[1], rules.family)
    if kind == "int":
        if not NUMBER.match(dvn) or dvn in ("inf", "Inf", "NaN", "-inf", "-Inf"):
            return "is no number"
        return None if Fraction(Decimal(dvn)) == ref[1] else "is another number"
    if kind == "float":
        if rules.family == "xpt" and math.isinf(ref[1]):
            # Rule: an IBM mainframe has no infinity. readstat writes one as the largest
            # number there is, and reads that number as infinite. dvn shows the number.
            return same_float(dvn, math.copysign(IBM_LARGEST, ref[1]), ref[2], rules)
        return same_float(dvn, ref[1], ref[2], rules)
    if kind == "decimal":
        if not re.match(r"-?\d+(\.\d+)?\Z", dvn):
            return "is no decimal number"
        if Decimal(dvn) != ref[1]:
            return "is another number"
        digits = len(dvn.partition(".")[2])
        return None if digits == ref[2] else "has another number of decimal places"
    if kind == "bool":
        return None if dvn == ("true" if ref[1] else "false") else "is the wrong truth value"
    if kind == "date":
        if rules.beyond and not FIRST_DAY <= ref[1] <= LAST_DAY:
            want = f"{ref[1]} days" if rules.beyond == "parquet" else str(ref[1])
            return None if dvn == want else f"should be {want}"
        return None if parse_day(dvn) == ref[1] else "is another day"
    if kind == "stamp":
        if rules.beyond and not FIRST_DAY * DAY_NS <= ref[1] < (LAST_DAY + 1) * DAY_NS:
            if rules.beyond == "parquet":
                return None if dvn == f"{ref[1]} ns" else f"should be {ref[1]} ns"
            if not re.match(r"-?\d+(\.\d+)?\Z", dvn):
                return "is no number of seconds"
            return None if Decimal(dvn) * 10**9 == ref[1] else "is another number of seconds"
        got = parse_moment(dvn)
        if got is None and rules.family in ("sas", "xpt"):
            return fine(dvn, ref[1] - days_of(dt.date(1960, 1, 1)) * DAY_NS)
        if got is None:
            return "is no date with a time"
        if rules.seconds_in_double:
            step = rules.seconds_in_double
            if got[0] % step != 0 or abs(got[0] - ref[1]) * 2 > step:
                return "is another moment, or not the nearest one that dvn shows"
        elif got[0] != ref[1]:
            return "is another moment"
        # Rule: dvn ends a moment with Z if the file names a time zone, and shows it
        # in UTC. Without a zone there is no Z.
        return None if got[1] == ref[2] else "has a Z too many or too few"
    if kind == "time":
        if rules.time_in_1960:
            got = parse_moment(dvn)
            at_1960 = days_of(dt.date(1960, 1, 1)) * DAY_NS + ref[1]
            return None if got == (at_1960, False) else "is another time on 1960-01-01"
        if rules.family in ("sas", "xpt") and parse_time(dvn) is None:
            return fine(dvn, ref[1])
        return None if parse_time(dvn) == ref[1] else "is another time"
    raise AssertionError(kind)


def mutated(ref):
    """Another cell of the same kind, for the self test."""
    kind = ref[0]
    if kind == "null":
        return c_text("x")
    if kind == "nested":
        return c_int(1)
    if kind == "int":
        return c_int(ref[1] + 1)
    if kind == "float":
        v = ref[1]
        if math.isnan(v) or math.isinf(v):
            return c_float(1.0, ref[2])
        if v == 0:
            return c_float(1.0, ref[2])
        import numpy

        narrow = {64: numpy.float64, 32: numpy.float32, 16: numpy.float16}[ref[2]]
        # The next number of that width, towards zero so that there always is one.
        return c_float(float(numpy.nextafter(narrow(v), narrow(0))), ref[2])
    if kind == "bool":
        return c_bool(not ref[1])
    if kind == "text":
        return c_text(ref[1] + "x")
    if kind == "bytes":
        return c_bytes(ref[1] + b"x")
    if kind == "date":
        return c_date(ref[1] + 1)
    if kind == "stamp":
        return c_stamp(ref[1] + 1_000_000, ref[2])
    if kind == "time":
        return c_time((ref[1] + 1_000_000) % DAY_NS)
    if kind == "decimal":
        return c_decimal(ref[1] + Decimal(1).scaleb(-ref[2]), ref[2])
    if kind == "tagged":
        return c_tagged("q" if ref[1] != "q" else "r")
    raise AssertionError(kind)


# ---------------------------------------------------------------------------------
# Generated data.
# ---------------------------------------------------------------------------------

LATIN = ["Zürich", "São Paulo", "naïve", "Ærø", "señor", "Łódź", "crème brûlée"]
CJK = ["東京", "数据", "한국어", "データ分析", "北京大学"]
EMOJI = ["😀", "🚀 launch", "👩‍🔬", "a🙂b", "🇦🇺"]
PLAIN = ["alpha", "beta", "gamma", "delta", "x", "North West", "O'Neil", "a b  c"]
WORDS = PLAIN + LATIN + CJK + EMOJI
AWKWARD_NAMES = [
    "plain",
    "with space",
    "comma, inside",
    'quote "inside"',
    "größe",
    "列名",
    "emoji 😀",
    "semi;colon",
    "tab\there",
    "'apostrophe",
    "1starts_with_digit",
    "UPPER lower",
]


def rng(name):
    """A generator of its own for every table, so that tables do not depend on order."""
    return random.Random(f"{SEED}:{name}")


def some_floats(r, n):
    pool = [0.0, -0.0, 0.1, -0.1, 1 / 3, 1e-300, -1e300, 5e-324, 1.7976931348623157e308,
            123456789.125, 2.5, 1e15, 1e16, 1e17, 9007199254740993.0, 0.00001, 0.000009]
    return [r.choice(pool) if r.random() < 0.3 else r.uniform(-1e6, 1e6) for _ in range(n)]


def some_words(r, n, pool=WORDS):
    return [r.choice(pool) + (str(r.randrange(1000)) if r.random() < 0.5 else "") for _ in range(n)]


def holes(r, values, share=0.15):
    return [None if r.random() < share else v for v in values]


# ---------------------------------------------------------------------------------
# Running dvn.
# ---------------------------------------------------------------------------------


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
        self.known = []
        self.stale = []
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
            if ref[0] == "maybe":
                # dvn may say that it did not read the cell. A value that it does give
                # is compared like any other.
                said = isinstance(value, dict) and "not_read" in value
                ref = NESTED if said else ref[1]
            why = compare(value, ref, rules)
            label = names[column] if column < len(names) and names[column] is not None else column + 1
            if why:
                differs(n + first_row, label, short(value), show_ref(ref), why)
            if ref[0] == "nested":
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
    file_away(tally, file, found)


def file_away(tally, file, found):
    """Sort the differences of one file into new ones and known ones."""
    hit = set()
    for item in found:
        row, column, dvn = item[2], item[3], item[4]
        key = next((k for k in ((file, column), (file, None)) if k in KNOWN), None)
        if key is None or (row, dvn) not in KNOWN[key][0]:
            tally.mismatches.append(item)
        else:
            hit.add((key, row, dvn))
            tally.known.append((key, item))
    for key, (listed, _) in KNOWN.items():
        for row, dvn in listed:
            if key[0] == file and (key, row, dvn) not in hit:
                tally.stale.append((key, row, dvn))


# ---------------------------------------------------------------------------------
# Parquet and Feather, with pyarrow.
# ---------------------------------------------------------------------------------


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
        else:
            # Rule: lists, structs and maps are not read. Every cell says so, also one
            # that is missing.
            cells = [NESTED] * len(column)
        columns.append(cells)
    names = [field.name for field in table.schema]
    rows = [list(row) for row in zip(*columns)] if columns else []
    return names, rows


def leaves(kind):
    """How many columns of values a type of Arrow is in Parquet."""
    import pyarrow.types as t

    if t.is_struct(kind):
        return sum(leaves(kind.field(i).type) for i in range(kind.num_fields))
    if t.is_map(kind):
        return leaves(kind.key_type) + leaves(kind.item_type)
    if t.is_list(kind) or t.is_large_list(kind) or t.is_fixed_size_list(kind):
        return leaves(kind.value_type)
    return 1


def parquet_columns(schema, names, rows, got):
    """Rule: Parquet stores a nested column as one column for each kind of value in
    it. dvn lists these, and names each by the path to it, such as "ls.list.element"
    or "st.x". So a nested column of the library stands for as many columns of dvn as
    it has such parts, and their names must start with its name and a point."""
    import pyarrow.types as t

    out_names, picks, at = [], [], 0
    for n, field in enumerate(schema):
        count = leaves(field.type) if t.is_nested(field.type) else 1
        for _ in range(count):
            name = names[n]
            if t.is_nested(field.type) and at < len(got) and isinstance(got[at], str) and got[at].startswith(spelled(field.name) + "."):
                name = None
            out_names.append((name, at))
            picks.append(n)
            at += 1
    # A name of None stands for the name that dvn gave, which was checked above.
    final = [got[i] if name is None else spelled(name) for name, i in out_names]
    return final, [[row[n] for n in picks] for row in rows]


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
        if "brotli" in name:
            # Rule: the guide says a column that is packed with Brotli cannot be read,
            # and its cells say so. A writer leaves some pages unpacked, and what dvn
            # reads of those has to be right.
            rows = [[("maybe", cell) for cell in row] for row in rows]
        try:
            head, got = dvn_show(ctx.dvn, ctx.folder, name)
        except Broken as error:
            ctx.broken(fmt, name, error)
            continue
        got_names = [column.get("name") for column in head["columns"]]
        if fmt == "parquet":
            names, rows = parquet_columns(table.schema, names, rows, got_names)
        else:
            names = [spelled(n) for n in names]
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


# ---------------------------------------------------------------------------------
# Delimited text, read with the csv module.
# ---------------------------------------------------------------------------------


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
        file_away(ctx.tally, name, found)


# ---------------------------------------------------------------------------------
# Stata and SPSS, read with pyreadstat.
# ---------------------------------------------------------------------------------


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

KNOWN[("highest_lowest.sav", "real")] = (
    [(1, "'1.7976931348623157e308'"), (2, "'-1.7976931348623155e308'")],
    "The file holds the largest double and the second lowest one as values: their bytes "
    "are in it. dvn shows these numbers. readstat, and so pyreadstat, gives both as "
    "missing, because SPSS names them HIGHEST and LOWEST for the ends of ranges. Only "
    "the lowest double is the missing value of SPSS, so dvn is taken to be right."
)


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
    write("highest_lowest.sav", pd.DataFrame({"n": [1.0, 2.0, 3.0], "real": [1.7976931348623157e308, -1.7976931348623155e308, 2.5]}))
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


# The largest number of an IBM mainframe: all bits of the fraction, times 16 to the 63rd.
IBM_LARGEST = (1 - 16.0**-14) * 16.0**63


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


# ---------------------------------------------------------------------------------
# R, read with pyreadr.
# ---------------------------------------------------------------------------------


KNOWN[("zero_rows_pyreadr.rds", None)] = (
    [("-", "the answer is not complete: rows cannot be shown: the file is damaged, or R wrote it in a way that dvn does not know")],
    "A data frame without rows as pyreadr writes it: without the attribute row.names, "
    "which every data frame of R has. dvn says the file is damaged or written in a way "
    "that it does not know, and shows nothing. pyreadr reads it. The file is not what R "
    "writes, so this is no wrong reading: zero_rows.rds, which R wrote, is read."
)


def run_r(ctx):
    import numpy as np
    import pandas as pd
    import pyreadr

    files = []

    def write(name, frame, **options):
        pyreadr.write_rds(os.path.join(ctx.folder, name), frame, **options)
        files.append(name)

    r = rng("r")
    typed = pd.DataFrame({
        "whole": np.array([-2147483647, 2147483647, 0, -1, 1, 7], dtype="int32"),
        "real": [0.0, -0.0, float("nan"), float("inf"), float("-inf"), 0.1],
        "edges": [5e-324, 1.7976931348623157e308, 1e16, 1e15, 1e-5, 9.999e-6],
        "flag": [True, False, True, False, True, False],
        "text": ["", "Zürich", None, "東京", "👩‍🔬 a🙂b", " lead and trail "],
        "long": ["x" * 3000, "長" * 70000, None, "", "y", "😀" * 3000],
        "factor": pd.Categorical(["low", "high", None, "low", "東京", "high"]),
    })
    for name in AWKWARD_NAMES:
        typed[name] = np.array([r.randrange(100) for _ in range(6)], dtype="int32")
    write("types.rds", typed)
    write("types_gzip.rds", typed, compress="gzip")
    write("zero_rows_pyreadr.rds", typed.iloc[:0])
    write("one_column.rds", pd.DataFrame({"only": holes(r, some_words(r, 40))}))
    wide = pd.DataFrame({f"c{i:03}": ([r.uniform(-9, 9) for _ in range(12)] if i % 3 else some_words(r, 12)) for i in range(300)})
    write("wide.rds", wide)
    n = 6000
    big = pd.DataFrame({
        "id": np.arange(n, dtype="int32"),
        "real": [float("nan") if v is None else v for v in holes(r, some_floats(r, n))],
        "flag": [r.random() < 0.5 for _ in range(n)],
        "word": holes(r, some_words(r, n)),
        "factor": pd.Categorical(holes(r, [r.choice(WORDS[:5]) for _ in range(n)])),
    })
    write("big.rds", big)
    write("big_gzip.rds", big, compress="gzip")

    for name in files:
        frame = pyreadr.read_r(os.path.join(ctx.folder, name))[None]
        names, columns = [], []
        # Rule: the guide says row names that are text are a column of their own,
        # "row.names". pyreadr writes them as text and reads them as the index.
        names.append("row.names")
        columns.append([c_text(str(v)) for v in frame.index])
        for column in frame.columns:
            series = frame[column]
            kind = series.dtype
            if isinstance(kind, pd.CategoricalDtype):
                # Rule: a factor is shown as the text of its level.
                cells = [NULL if pd.isna(v) else c_text(v) for v in series.tolist()]
            elif kind == bool:
                cells = [c_bool(v) for v in series.tolist()]
            elif pd.api.types.is_integer_dtype(kind):
                cells = [c_int(v) for v in series.tolist()]
            elif pd.api.types.is_float_dtype(kind):
                # Rule: R has a missing number, NA, and numbers that are none, NaN. dvn
                # shows NA as null and NaN as "NaN". pyreadr reads both as NaN, but it
                # writes only NaN: so in these files every NaN must come as "NaN".
                cells = [c_float(v) for v in series.tolist()]
            else:
                cells = [NULL if pd.isna(v) else c_text(v) for v in series.tolist()]
            names.append(column)
            columns.append(cells)
        rows = [list(row) for row in zip(*columns)]
        try:
            head, got = dvn_show(ctx.dvn, ctx.folder, name)
        except Broken as error:
            ctx.broken("rds", name, error)
            continue
        check_table(ctx.tally, "rds", name, head, got, [spelled(n) for n in names], rows, Rules(zero_sign=False), ctx.self_test)


# ---------------------------------------------------------------------------------
# R itself, if Rscript is installed. It writes what pyreadr cannot: dates, moments,
# missing values of every type, and row names of both kinds.
# ---------------------------------------------------------------------------------

# R writes each data frame with saveRDS, and beside it what it holds, in lines that
# need no parser of R: "column KIND NAME" and then the values, separated by blanks.
# A number is written with sprintf("%a"), which gives every bit of a double. A text is
# written as the bytes of its UTF-8 in hexadecimal after an "s". NA is a missing value.
# The script is ASCII only, so that it does not depend on the encoding of the system.
R_SCRIPT = r"""
args <- commandArgs(trailingOnly = TRUE)
out <- args[1]
set.seed(as.integer(args[2]))
hex <- function(x) {
  one <- function(s) paste0("s", paste(charToRaw(enc2utf8(s)), collapse = ""))
  ifelse(is.na(x), "NA", vapply(as.character(x), one, "", USE.NAMES = FALSE))
}
num <- function(x) ifelse(is.nan(x), "NaN", ifelse(is.na(x), "NA", sprintf("%a", x)))
describe <- function(df, path) {
  con <- file(path, "wb")
  on.exit(close(con))
  w <- function(...) writeLines(paste0(...), con, useBytes = TRUE)
  w("rows ", nrow(df))
  # The guide of dvn: row names that are text are a column of their own, row.names,
  # and numbers that R keeps as names of the rows are not.
  if (is.character(attr(df, "row.names"))) {
    w("column text ", hex("row.names"))
    w(paste(hex(rownames(df)), collapse = " "))
  }
  for (i in seq_along(df)) {
    x <- df[[i]]
    if (is.factor(x)) { kind <- "text"; v <- hex(as.character(x)) }
    else if (inherits(x, "Date")) { kind <- "date"; v <- num(as.double(unclass(x))) }
    else if (inherits(x, "POSIXct")) { kind <- "stamp"; v <- num(as.double(unclass(x))) }
    else if (is.logical(x)) { kind <- "bool"; v <- ifelse(is.na(x), "NA", ifelse(x, "T", "F")) }
    else if (is.integer(x)) { kind <- "int"; v <- ifelse(is.na(x), "NA", sprintf("%d", x)) }
    else if (is.double(x)) { kind <- "real"; v <- num(x) }
    else if (is.character(x)) { kind <- "text"; v <- hex(x) }
    else stop("a type that this script does not describe")
    w("column ", kind, " ", hex(names(df)[i]))
    w(paste(v, collapse = " "))
  }
}
keep <- function(df, name, ...) {
  saveRDS(df, file.path(out, paste0(name, ".rds")), ...)
  describe(df, file.path(out, paste0(name, ".ref")))
}
world <- c("", "Z\u00fcrich", NA, "\u6771\u4eac", "\U0001F600 a\U0001F642b", " lead and trail ")
types <- data.frame(
  whole = c(-.Machine$integer.max, .Machine$integer.max, NA, 0L, -1L, 7L),
  real = c(0, -0, NA, NaN, Inf, -Inf),
  edges = c(5e-324, 1.7976931348623157e308, 1e16, 1e15, 1e-5, 9.999e-6),
  third = c(1 / 3, 0.1, -2.5, 123456789.125, 9007199254740993, NA),
  flag = c(TRUE, FALSE, NA, TRUE, FALSE, NA),
  text = world,
  long = c(strrep("x", 3000), strrep("\u9577", 70000), NA, "", "y", strrep("\U0001F600", 3000)),
  factor = factor(c("low", "high", NA, "low", "\u6771\u4eac", "high")),
  day = as.Date(c("1970-01-01", "1960-01-01", NA, "2024-02-29", "0001-01-01", "9999-12-31")),
  day_whole = structure(c(0L, -3653L, NA, 19782L, 1L, -1L), class = "Date"),
  at = as.POSIXct(c(0, -1, NA, 1709210096.5, 1709210096.123, -86400.25), origin = "1970-01-01", tz = "UTC"),
  at_zone = as.POSIXct(c(0, 86399, NA, 1709210096, 951782400, -2208988800), origin = "1970-01-01", tz = "Asia/Tokyo"),
  at_local = as.POSIXct(c(0, 86399, NA, 1709210096, 951782400, 4102444799), origin = "1970-01-01"),
  stringsAsFactors = FALSE
)
awkward <- c("with space", "comma, inside", "quote \"inside\"", "gr\u00f6\u00dfe", "\u5217\u540d",
             "emoji \U0001F600", "semi;colon", "tab\there", "'apostrophe", "1starts_with_digit")
for (name in awkward) types[[name]] <- sample.int(100L, 6L)
keep(types, "types")
keep(types, "types_not_packed", compress = FALSE)
keep(types, "types_version_2", version = 2)
named <- types
rownames(named) <- c("first", "second", "Z\u00fcrich", "\u6771\u4eac", "5", "row six")
keep(named, "types_row_names")
keep(types[c(5, 2, 6), ], "types_some_rows")
keep(types[0, ], "zero_rows")
keep(data.frame(only = world, stringsAsFactors = FALSE), "one_column")
keep(data.frame(only = world, stringsAsFactors = TRUE), "one_factor")
wide <- as.data.frame(lapply(1:300, function(i) if (i %% 3 == 0) sample(world, 12, TRUE) else runif(12, -9, 9)),
                      stringsAsFactors = FALSE)
names(wide) <- sprintf("c%03d", 1:300)
keep(wide, "wide")
n <- 6000L
holes <- function(x) { x[sample.int(n, n %/% 7L)] <- NA; x }
big <- data.frame(
  id = 1:n,
  whole = holes(sample.int(1000000L, n) - 500000L),
  real = holes(runif(n, -1e6, 1e6)),
  rounded = holes(round(runif(n, -100, 100), 2)),
  flag = holes(runif(n) < 0.5),
  word = holes(sample(c("alpha", "beta", "Z\u00fcrich", "\u6771\u4eac", ""), n, TRUE)),
  factor = factor(holes(sample(c("low", "middle", "high"), n, TRUE))),
  day = holes(as.Date("1990-01-01") + sample.int(20000L, n, TRUE)),
  at = holes(as.POSIXct(round(runif(n, -1e9, 3e9) * 1000) / 1000, origin = "1970-01-01", tz = "UTC")),
  stringsAsFactors = FALSE
)
keep(big, "big")
keep(big, "big_not_packed", compress = FALSE)
"""


def r_table(path, name):
    """The names and the cells that R says a data frame holds."""
    with open(path, encoding="ascii") as file:
        lines = file.read().split("\n")
    count = int(lines[0].split()[1])
    names, columns = [], []
    text = lambda token: None if token == "NA" else bytes.fromhex(token[1:]).decode("utf-8")
    for head, values in zip(lines[1::2], lines[2::2]):
        _, kind, raw_name = head.split(" ")
        tokens = values.split(" ") if values else []
        assert len(tokens) == count, (name, raw_name)
        cells = []
        for token in tokens:
            if token == "NA":
                # Rule: the guide says nothing else about it, and the reader shows NA
                # of every type as null. NaN is a number that is none, and is "NaN".
                cells.append(NULL)
            elif kind == "text":
                cells.append(c_text(text(token)))
            elif kind == "bool":
                cells.append(c_bool(token == "T"))
            elif kind == "int":
                cells.append(c_int(token))
            elif kind == "real":
                cells.append(c_float(float("nan") if token == "NaN" else float.fromhex(token)))
            elif kind == "date":
                days = Fraction(float.fromhex(token))
                assert days.denominator == 1
                cells.append(c_date(int(days)))
            elif kind == "stamp":
                # Rule: the guide says times of R are shown in UTC, so every moment
                # ends with Z, whatever zone the column names. The seconds are a
                # double, taken here as the exact number that it is.
                cells.append(c_stamp(round(Fraction(float.fromhex(token)) * 10**9), True))
            else:
                raise AssertionError(kind)
        names.append(text(raw_name))
        columns.append(cells)
    return names, [list(row) for row in zip(*columns)]


def run_r_native(ctx):
    script = os.path.join(ctx.folder, "write.R")
    with open(script, "w", encoding="ascii", newline="\n") as file:
        file.write(R_SCRIPT)
    done = subprocess.run([shutil.which("Rscript"), "--vanilla", script, ctx.folder, str(SEED)], capture_output=True)
    if done.returncode != 0:
        raise RuntimeError("Rscript failed: " + done.stderr.decode("utf-8", "replace"))
    # Rule: R has -0, and dvn shows it as 0: see Rules. Moments are in microseconds.
    rules = Rules(zero_sign=False, seconds_in_double=1000)
    for file in sorted(os.listdir(ctx.folder)):
        if not file.endswith(".rds"):
            continue
        names, rows = r_table(os.path.join(ctx.folder, file[:-4] + ".ref"), file)
        name = "R " + file
        try:
            head, got = dvn_show(ctx.dvn, ctx.folder, file)
        except Broken as error:
            ctx.broken("rds by R", name, error)
            continue
        check_table(ctx.tally, "rds by R", name, head, got, [spelled(n) for n in names], rows, rules, ctx.self_test)


# ---------------------------------------------------------------------------------
# Excel, read with openpyxl and xlrd.
# ---------------------------------------------------------------------------------

RUST_FLOAT = re.compile(r"[+-]?(inf|infinity|nan|([0-9]+\.?[0-9]*|\.[0-9]+)([eE][+-]?[0-9]+)?)\Z", re.IGNORECASE)


def reads_like_another_kind(text):
    """Rule: the guide says a text that reads like a number, a date or TRUE starts with
    an apostrophe, so that 5 and '5 are told apart. This is the test of the reader for
    "reads like", written again here: an apostrophe too few would make two values one."""
    if not text:
        return False
    raw = text.encode("utf-8")
    first = raw[:1]

    def within(allowed):
        return all(b in allowed for b in raw)

    if first == b"'":
        return True
    if first == b"#":
        return not any(b == 0x20 or 0x61 <= b <= 0x7A for b in raw)
    if first in (b"0", b"1", b"2", b"3", b"4", b"5", b"6", b"7", b"8", b"9", b"-", b"+", b".") and within(b"0123456789-+:., TZPYMWDHSeE"):
        return True
    if first == b"P":
        return within(b"0123456789-+:.,TZPYMWDHS") and any(0x30 <= b <= 0x39 for b in raw)
    return text in ("TRUE", "FALSE") or RUST_FLOAT.match(text) is not None


def excel_text(text):
    """A text of a cell as dvn writes it.

    Rule: the guide says a line break in a cell is written \\n. The reader writes a
    backslash twice so that the two differ, and also \\r and \\0.
    """
    mark = "'" if reads_like_another_kind(text) else ""
    return mark + text.replace("\\", "\\\\").replace("\n", "\\n").replace("\r", "\\r").replace("\0", "\\0")


def excel_cell(value, error=False):
    """A reference for a value of a cell as openpyxl or xlrd gives it."""
    if value is None:
        return ("x-empty",)
    if error:
        return ("x-error", value)
    if isinstance(value, bool):
        return ("x-bool", value)
    if isinstance(value, (int, float)):
        return ("x-number", float(value))
    if isinstance(value, str):
        return ("x-text", value)
    if isinstance(value, dt.datetime):
        return ("x-moment", value)
    if isinstance(value, dt.date):
        return ("x-moment", dt.datetime(value.year, value.month, value.day))
    if isinstance(value, dt.time):
        return ("x-time", value)
    if isinstance(value, dt.timedelta):
        return ("x-length", value)
    raise AssertionError(type(value))


def excel_compare(dvn, ref):
    """None if dvn shows the cell. Every value of a sheet is a string, and "" is an
    empty cell: Excel has no missing value."""
    if not isinstance(dvn, str):
        return "is no string"
    kind = ref[0]
    if kind == "x-empty":
        return None if dvn == "" else "should be empty"
    if kind == "x-bool":
        return None if dvn == ("TRUE" if ref[1] else "FALSE") else "is the wrong truth value"
    if kind == "x-text":
        return None if dvn == excel_text(ref[1]) else "is another text"
    if kind == "x-error":
        # Rule: an error of Excel such as #N/A is shown by its name, without the mark
        # that a text of the same characters gets.
        return None if dvn == ref[1] else "is another error"
    if kind == "x-number":
        # Rule: the guide says a number comes with all its digits. The reader shows
        # -0 as 0, and no number is written with a sign of plus or a mark.
        if not NUMBER.match(dvn) or dvn in ("NaN", "inf", "-inf"):
            return "is no number"
        if float(dvn) != ref[1]:
            return "is another number"
        return None if ref[1] != 0 or dvn == "0" else "is no plain 0"
    if kind == "x-moment":
        # Rule: Excel has one kind of value for a day and for a day with a time. dvn
        # leaves a time of midnight out. It shows milliseconds, which is as fine as
        # the libraries read the number of the cell.
        want = nanos_of(ref[1])
        got = parse_moment(dvn)
        if got is None:
            day = parse_day(dvn)
            got = None if day is None else (day * DAY_NS, False)
        elif got[0] % DAY_NS == 0:
            return "writes out midnight"
        return None if got == (want, False) else "is another moment"
    if kind == "x-time":
        return None if parse_time(dvn) == time_nanos(ref[1]) else "is another time"
    if kind == "x-length":
        # Rule: a length of time is shown as hours, minutes and seconds, and its hours
        # may be more than 24.
        want = (ref[1].days * 86_400 + ref[1].seconds) * 10**9 + ref[1].microseconds * 1000
        return None if parse_time(dvn) == want else "is another length of time"
    raise AssertionError(kind)


def excel_mutated(ref):
    kind = ref[0]
    if kind == "x-empty":
        return ("x-text", "x")
    if kind == "x-bool":
        return ("x-bool", not ref[1])
    if kind in ("x-text", "x-error"):
        return (kind, ref[1] + "x")
    if kind == "x-number":
        return ("x-number", math.nextafter(ref[1], 0.0) if ref[1] else 1.0)
    if kind == "x-moment":
        return ("x-moment", ref[1] + dt.timedelta(milliseconds=1))
    if kind == "x-length":
        return ("x-length", ref[1] + dt.timedelta(milliseconds=1))
    return ("x-time", (dt.datetime.combine(dt.date(2000, 1, 1), ref[1]) + dt.timedelta(seconds=1)).time())


def excel_show(ref):
    return "an empty cell" if ref[0] == "x-empty" else f"{ref[0][2:]} {short(ref[1]) if isinstance(ref[1], str) else ref[1]!r}"


def check_sheet(ctx, fmt, file, sheet, grid, named):
    """Compare one sheet. `grid` holds the rows of the sheet as the library reads them,
    and `named` says whether its first row gives the names of the columns."""
    label = file if sheet is None else f"{file} [{sheet}]"
    try:
        head, rows = dvn_show(ctx.dvn, ctx.folder, file, sheet)
    except Broken as error:
        ctx.broken(fmt, label, error)
        return
    found = []
    got = [column.get("name") for column in head["columns"]]
    width = max((len(row) for row in grid), default=0)
    if named:
        # Rule: the guide says the first row gives the names if it holds only texts
        # above a row with a number, as in a CSV file. A name is written like a value
        # and then like every name, so that it stays in one line.
        want = [spelled(excel_text(cell[1])) if cell[0] == "x-text" else None for cell in grid[0]]
        body = grid[1:]
    else:
        # The interface says the name of a column that has none is null.
        want, body = [None] * width, grid
    if got != want:
        found.append((fmt, label, "names", "names", short(got, 200), short(want, 200), "other names, or another view of the first row"))
    if len(rows) != len(body) or head.get("rows") != len(body):
        found.append((fmt, label, "-", "-", f"{len(rows)} rows, file line says {head.get('rows')}", f"{len(body)} rows", "another number of rows"))
    cells = 0
    seen = set()
    for n, (row, want_row) in enumerate(zip(rows, body)):
        values = row.get("values", [])
        if row.get("row") != n + 1 or len(values) != len(want_row):
            found.append((fmt, label, n + 1, "-", f"row {row.get('row')} with {len(values)} values", f"row {n + 1} with {len(want_row)} values", "another row"))
            continue
        for column, (value, ref) in enumerate(zip(values, want_row)):
            why = excel_compare(value, ref)
            if why:
                found.append((fmt, label, n + 1, column + 1, short(value), excel_show(ref), why))
            cells += 1
            if ctx.self_test and (column, ref[0]) not in seen:
                seen.add((column, ref[0]))
                ctx.tally.mutations += 1
                if not why and excel_compare(value, excel_mutated(ref)) is None:
                    ctx.tally.missed.append((label, n + 1, column + 1, excel_show(ref)))
    ctx.tally.add(fmt, cells=cells)
    file_away(ctx.tally, label, found)


def excel_sheets(r, emoji_in_long=True, fine_moments=True):
    """The sheets to write: name, rows of Python values, and whether row 1 names the
    columns. Used for both formats, so every moment is a whole second: xlrd gives no
    finer ones. No number is above 1e300: openpyxl writes 16 digits, which turns the
    largest double into one that no double holds."""
    D, T = dt.datetime, dt.time
    types = [
        ["n", "whole", "real", "flag", "text", "day", "moment", "clock", "empty"],
        [1, 0, 0.1, True, "plain", D(2024, 2, 29), D(2024, 2, 29, 12, 34, 56), T(1, 2, 3), None],
        [2, -1, -0.0, False, "", D(1900, 3, 1), D(1999, 12, 31, 23, 59, 59), T(23, 59, 59), None],
        [3, 2**53, 1e-300, None, "Zürich", D(9999, 12, 31), D(1960, 1, 1, 0, 0, 1), T(0, 0, 1), None],
        [4, -(2**53), 1.5e308, True, "東京", None, None, None, None],
        [5, 123456789012345, 1 / 3, False, "👩‍🔬 a🙂b", D(1970, 1, 1), D(2038, 1, 19, 3, 14, 8), T(12, 0, 0), None],
        [6, None, None, None, None, D(1901, 1, 1), D(1901, 1, 1, 6, 0, 0), T(6, 30, 0), None],
        [7, 1e16, 5e-324, True, " lead and trail ", D(2000, 1, 1), D(2000, 1, 1, 0, 0, 59), T(0, 1, 0), None],
    ]
    # Texts that read like other values, and those that need quotes or an escape.
    tricky_texts = [
        "5", "007", "-1.5", "1e5", "TRUE", "FALSE", "true", "2024-02-29", "12:30", "'quoted", "#N/A", "#not an error",
        "P1D", "Plain", "inf", "NaN", "+5", ".5", "1,5", "a,b", "a;b", "a|b", "a\tb", 'say "hi"', "line\nbreak",
        "back\\slash", "carriage\rreturn", "", " ", "1 000", "0x10", "1_000", "５",
    ]
    tricky = [["n", "text"]] + [[i + 1, text] for i, text in enumerate(tricky_texts)]
    names = [list(AWKWARD_NAMES)] + [[r.randrange(100) for _ in AWKWARD_NAMES] for _ in range(4)]
    # xlwt writes a long text with an emoji so that xlrd cannot read it.
    long = [["n", "text"], [1, "x" * 3000], [2, "長" * 30000], [3, "😀" * 3000 if emoji_in_long else "y" * 32767]]
    wide = [[f"c{i:03}" for i in range(250)]] + [[r.randrange(1000) if i % 2 else r.choice(WORDS) for i in range(250)] for _ in range(8)]
    big = [["id", "real", "word", "flag", "day"]]
    for i in range(5000):
        big.append([
            i,
            None if r.random() < 0.1 else max(-1e300, min(1e300, some_floats(r, 1)[0])),
            None if r.random() < 0.1 else r.choice(WORDS),
            None if r.random() < 0.1 else r.random() < 0.5,
            None if r.random() < 0.1 else D(1990, 1, 1) + dt.timedelta(days=r.randrange(15000)),
        ])
    # Texts alone: no row with a number, so no names.
    words = [["a", "b"], ["x", "Zürich"], ["y", "東京"]]
    # A table that does not start in the first cell, with gaps in it.
    offset = [[None, None, None, None], [None, "k", "v", "w"], [None, 1, 2.5, None], [None, None, None, None], [None, 3, None, 4]]
    out = [
        ("types", types, True),
        ("tricky", tricky, True),
        ("names", names, True),
        ("long", long, True),
        ("wide", wide, True),
        ("big", big, True),
        ("words", words, False),
        ("offset", offset, True),
    ]
    if fine_moments:
        # Days around the 29 February 1900 that Excel has and the calendar has not,
        # fractions of a second, and lengths of time.
        H = dt.timedelta
        out.append(("moments", [
            ["n", "moment"],
            [1, D(1900, 1, 1)],
            [2, D(1900, 2, 28)],
            [3, D(1900, 3, 1)],
            [4, D(1900, 1, 1, 12, 0, 0)],
            [5, D(1899, 12, 31)],
            [6, D(2024, 2, 29, 12, 34, 56, 789000)],
            [7, D(1999, 12, 31, 23, 59, 59, 999000)],
            [8, T(1, 2, 3, 500000)],
            [9, H(hours=30)],
            [10, H(days=400, seconds=1)],
            [11, H(milliseconds=1500)],
        ], True))
    return out


def trimmed_grid(grid):
    """Rule: the guide says the table of a sheet reaches from the first to the last row
    and column that hold a value."""
    filled = [(i, j) for i, row in enumerate(grid) for j, cell in enumerate(row) if cell[0] != "x-empty"]
    if not filled:
        return []
    top, bottom = min(i for i, _ in filled), max(i for i, _ in filled)
    left, right = min(j for _, j in filled), max(j for _, j in filled)
    empty = ("x-empty",)
    return [[(row[j] if j < len(row) else empty) for j in range(left, right + 1)] for row in grid[top : bottom + 1]]


def mark_blanks(path, target=None):
    """Excel marks a text that starts or ends with a blank with xml:space="preserve".
    openpyxl does so with some XML libraries and not with others, so every workbook
    gets the marks here, and the files are the same wherever they are written. With a
    target, the marks are taken off instead and the workbook is written there."""
    import re
    import zipfile

    edge = re.compile(rb'<t(?: xml:space="preserve")?>(\s[^<]*|[^<]*\s)</t>')
    new = rb"<t>\1</t>" if target else rb'<t xml:space="preserve">\1</t>'
    with zipfile.ZipFile(path) as book:
        parts = [(info, book.read(info.filename)) for info in book.infolist()]
    with zipfile.ZipFile(target or path, "w", zipfile.ZIP_DEFLATED) as book:
        for info, data in parts:
            if info.filename.startswith("xl/worksheets/"):
                data = edge.sub(new, data)
            book.writestr(info.filename, data)


KNOWN[("blank_unmarked.xlsx", 2)] = (
    [(29, short(""))],
    "A text of one blank that the workbook does not mark with xml:space to be kept. "
    "Excel writes that mark, and with it dvn shows the blank. Without it calamine, "
    "which reads workbooks for dvn, drops a text of blanks alone, and dvn shows an "
    "empty text. openpyxl keeps the blank. No file of Excel is like this."
)


def run_xlsx(ctx):
    import openpyxl

    r = rng("excel")
    sheets = excel_sheets(r)

    def save(name, chosen, write_only=False):
        book = openpyxl.Workbook(write_only=write_only)
        if not write_only:
            book.remove(book.active)
        for title, rows, _ in chosen:
            sheet = book.create_sheet(title)
            for row in rows:
                sheet.append(row)
        book.save(os.path.join(ctx.folder, name))
        mark_blanks(os.path.join(ctx.folder, name))

    files = []
    for title, rows, named in sheets:
        save(f"{title}.xlsx", [(title, rows, named)])
        files.append((f"{title}.xlsx", [(None, named)]))
    # A workbook of several sheets: the first one is shown, and --sheet picks another.
    several = [s for s in sheets if s[0] in ("types", "tricky", "words")]
    save("several.xlsx", several)
    files.append(("several.xlsx", [(None, True)] + [(title, named) for title, _, named in several]))
    # Texts written into the sheet instead of into the list that the workbook shares.
    save("inline.xlsx", [s for s in sheets if s[0] in ("tricky",)], write_only=True)
    files.append(("inline.xlsx", [(None, True)]))
    # The same without the marks that keep the blanks at the ends of a text.
    mark_blanks(os.path.join(ctx.folder, "tricky.xlsx"), os.path.join(ctx.folder, "blank_unmarked.xlsx"))
    files.append(("blank_unmarked.xlsx", [(None, True)]))

    for name, wanted in files:
        book = openpyxl.load_workbook(os.path.join(ctx.folder, name))
        ctx.tally.add("xlsx", files=1)
        for sheet, named in wanted:
            page = book[sheet] if sheet else book.worksheets[0]
            # openpyxl gives an error as a text and says so in the type of the cell.
            grid = trimmed_grid([[excel_cell(cell.value, cell.data_type == "e") for cell in row] for row in page.iter_rows()])
            check_sheet(ctx, "xlsx", name, sheet, grid, named)


KNOWN[("by_xlsxwriter.xlsx [tricky]", 2)] = (
    [(27, short("carriage\\rreturn"))],
    "A text with a carriage return in it. XlsxWriter writes that character as _x000D_, "
    "as Excel does and as the standard of the format says. dvn reads it as the carriage "
    "return and shows \\r. openpyxl gives the seven characters _x000D_ as they are. "
    "dvn is right."
)


def run_xlsx_shared(ctx):
    """Workbooks as XlsxWriter writes them. Like Excel itself it keeps every text once,
    in a list that the cells point into. openpyxl writes each text into its cell."""
    import openpyxl
    import xlsxwriter

    r = rng("excel")
    chosen = [s for s in excel_sheets(r) if s[0] in ("types", "tricky", "names", "long", "moments", "words")]
    name = "by_xlsxwriter.xlsx"
    # Nothing is to be guessed from a text: "=1" and "http://..." stay texts.
    options = {"strings_to_formulas": False, "strings_to_urls": False, "strings_to_numbers": False}
    book = xlsxwriter.Workbook(os.path.join(ctx.folder, name), options)
    day = book.add_format({"num_format": "yyyy-mm-dd"})
    moment = book.add_format({"num_format": "yyyy-mm-dd hh:mm:ss.000"})
    clock = book.add_format({"num_format": "hh:mm:ss.000"})
    length = book.add_format({"num_format": "[h]:mm:ss.000"})
    for title, rows, _ in chosen:
        sheet = book.add_worksheet(title)
        for i, row in enumerate(rows):
            for j, value in enumerate(row):
                if value is None:
                    continue
                if isinstance(value, dt.datetime):
                    done = sheet.write_datetime(i, j, value, day if value.time() == dt.time(0) else moment)
                elif isinstance(value, dt.time):
                    done = sheet.write_datetime(i, j, value, clock)
                elif isinstance(value, dt.timedelta):
                    done = sheet.write_datetime(i, j, value, length)
                elif isinstance(value, bool):
                    done = sheet.write_boolean(i, j, value)
                elif isinstance(value, str):
                    done = sheet.write_string(i, j, value)
                else:
                    done = sheet.write_number(i, j, value)
                assert done == 0, (title, i, j)
    book.close()
    book = openpyxl.load_workbook(os.path.join(ctx.folder, name))
    ctx.tally.add("xlsx shared", files=1)
    for sheet, named in [(None, True)] + [(title, named) for title, _, named in chosen]:
        page = book[sheet] if sheet else book.worksheets[0]
        grid = trimmed_grid([[excel_cell(cell.value, cell.data_type == "e") for cell in row] for row in page.iter_rows()])
        check_sheet(ctx, "xlsx shared", name, sheet, grid, named)


def run_xls(ctx):
    import xlrd
    import xlwt

    r = rng("excel")
    sheets = excel_sheets(r, emoji_in_long=False, fine_moments=False)
    day = xlwt.easyxf(num_format_str="yyyy-mm-dd")
    moment = xlwt.easyxf(num_format_str="yyyy-mm-dd hh:mm:ss")
    clock = xlwt.easyxf(num_format_str="hh:mm:ss")

    def save(name, chosen):
        book = xlwt.Workbook(encoding="utf-8")
        for title, rows, _ in chosen:
            sheet = book.add_sheet(title)
            for i, row in enumerate(rows):
                for j, value in enumerate(row):
                    if value is None:
                        continue
                    if isinstance(value, dt.datetime):
                        style = day if value.time() == dt.time(0) else moment
                        sheet.write(i, j, value, style)
                    elif isinstance(value, dt.time):
                        sheet.write(i, j, value, clock)
                    else:
                        sheet.write(i, j, value)
        book.save(os.path.join(ctx.folder, name))

    files = []
    for title, rows, named in sheets:
        if title == "wide":
            rows = [row[:250] for row in rows]
        save(f"{title}.xls", [(title, rows, named)])
        files.append((f"{title}.xls", [(None, named)]))
    several = [s for s in sheets if s[0] in ("types", "tricky", "words")]
    save("several.xls", several)
    files.append(("several.xls", [(None, True)] + [(title, named) for title, _, named in several]))

    for name, wanted in files:
        try:
            book = xlrd.open_workbook(os.path.join(ctx.folder, name))
        except Exception as error:
            # The library does not read what a library wrote. That says nothing about dvn.
            ctx.tally.notes.append(f"{name}: xlrd does not read it back: {error}")
            continue
        ctx.tally.add("xls", files=1)

        def value_of(cell):
            if cell.ctype in (xlrd.XL_CELL_EMPTY, xlrd.XL_CELL_BLANK):
                return None
            if cell.ctype == xlrd.XL_CELL_BOOLEAN:
                return bool(cell.value)
            if cell.ctype == xlrd.XL_CELL_ERROR:
                return xlrd.error_text_from_code[cell.value]
            if cell.ctype == xlrd.XL_CELL_DATE:
                y, mo, d, h, mi, s = xlrd.xldate_as_tuple(cell.value, book.datemode)
                return dt.time(h, mi, s) if (y, mo, d) == (0, 0, 0) else dt.datetime(y, mo, d, h, mi, s)
            return cell.value

        for sheet, named in wanted:
            page = book.sheet_by_name(sheet) if sheet else book.sheet_by_index(0)
            grid = trimmed_grid([[excel_cell(value_of(cell), cell.ctype == xlrd.XL_CELL_ERROR) for cell in page.row(i)] for i in range(page.nrows)])
            check_sheet(ctx, "xls", name, sheet, grid, named)


# ---------------------------------------------------------------------------------
# Files that Stata, SAS and SPSS wrote themselves.
# ---------------------------------------------------------------------------------


# Folders with more such files, given with --native.
NATIVE = []


def native_files():
    """Sample files that libraries bring along: the packages foreign and haven of R,
    and linearmodels and pyfixest of Python. Nothing is fetched: what is not installed
    is not checked."""
    import importlib.util

    folders = list(NATIVE)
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

    files = native_files()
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


# ---------------------------------------------------------------------------------
# The ID of a table.
# ---------------------------------------------------------------------------------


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
    file_away(ctx.tally, "table ID", found)


# ---------------------------------------------------------------------------------
# The run.
# ---------------------------------------------------------------------------------

def check_array(ctx, fmt, name, array, first):
    """Each line runs along the fastest axis. A vector has one value per row."""
    try:
        head, got = dvn_show(ctx.dvn, ctx.folder, name)
    except Broken as error:
        ctx.broken(fmt, name, error)
        return
    if first:
        array = array.T
    width = array.shape[-1] if array.ndim > 1 else 1
    cell = {"b": c_bool, "i": c_int, "u": c_int,
            "f": lambda v: c_float(v, array.itemsize * 8)}[array.dtype.kind]
    rows = [[cell(v) for v in line] for line in array.reshape(-1, width)]
    check_table(ctx.tally, fmt, name, head, got, [None] * width, rows, Rules(), ctx.self_test)


def run_numpy(ctx):
    import numpy as np

    samples = [
        np.array(7),
        np.array([True, False, True]),
        np.array([0, 2**53 + 1, 2**64 - 1], dtype=">u8"),
        np.array([-0., 1e-35, np.inf, -np.inf, np.nan], dtype="<f4"),
        np.array([0, 1/3, -0.015, 0.00001, 65504], dtype=">f2"),
        np.arange(60, dtype=">i2").reshape(3, 4, 5) - 30,
        np.asfortranarray(np.arange(60).reshape(3, 4, 5) / 7),
    ]
    for i, values in enumerate(samples):
        name = f"array{i}.npy"
        path = os.path.join(ctx.folder, name)
        with open(path, "wb") as f:
            np.lib.format.write_array(f, values, version=(1 + i % 3, 0), allow_pickle=False)
        a = np.load(path, allow_pickle=False)
        check_array(ctx, "npy", name, a, np.isfortran(a))

    for dtype in [">c8", "<c16"]:
        name = f"complex-{dtype[1:]}.npy"
        path = os.path.join(ctx.folder, name)
        a = np.arange(24).reshape(3, 8)
        np.save(path, (a + 1j * (a - 3)).astype(dtype))
        a = np.load(path, allow_pickle=False)
        check_stack(ctx, "npy", name, [("real", a.real), ("imag", a.imag)])


def run_npz(ctx):
    import numpy as np

    for version, save in enumerate([np.savez, np.savez_compressed]):
        name = f"measurements-{version}.npz"
        path = os.path.join(ctx.folder, name)
        record = np.array([("north", 2**53 + 1), ("south", 7)], dtype=[("site", "U5"), ("id", ">u8")])
        labels = np.array([["west", None, ""], ["west", 2**53 + 1, 2.75]], dtype=object, order="F")
        save(path, sample=record, signal=np.asfortranarray(np.arange(18).reshape(3, 6)), labels=labels)
        with np.load(path, allow_pickle=False) as f:
            arrays = [("sample." + key, f["sample"][key]) for key in record.dtype.names]
            arrays.append(("signal", f["signal"]))
            # Compare with the input directly. Never unpickle a file.
            arrays.append(("labels", labels))
            check_stack(ctx, "npz", name, sorted(arrays))


def check_stack(ctx, fmt, name, arrays, label=None):
    """The library supplies each array. Its own subscripts identify every sample."""
    import numpy as np

    try:
        head, got = dvn_show(ctx.dvn, ctx.folder, name)
    except Broken as error:
        ctx.broken(fmt, name, error)
        return
    label = label or {"fits": "image", "hdf5": "dataset", "netcdf": "variable",
             "mat": "variable", "npz": "array"}.get(fmt, "component")
    rows = []
    for key, values in arrays:
        ordered = values.T if fmt in ("mat", "nifti") else values
        for ix, value in np.ndenumerate(ordered):
            index = reversed(ix) if fmt in ("fits", "mat", "nifti", "mrc") else ix
            pos = ",".join(str(i + 1) for i in index) or "1"
            if np.ma.is_masked(ordered[ix]) or value is None:
                ref = NULL
            elif values.dtype.kind == "O":
                if isinstance(value, str):
                    ref = c_text(value)
                elif isinstance(value, float):
                    ref = c_float(value, 64)
                else:
                    ref = c_int(value)
            elif values.dtype.kind == "f":
                ref = c_float(value, values.itemsize * 8)
            elif values.dtype.kind in "US":
                ref = c_text(str(value))
            elif values.dtype.kind == "b":
                ref = c_bool(value)
            else:
                ref = c_int(value)
            rows.append([c_text(key), c_text(pos), ref])
    check_table(ctx.tally, fmt, name, head, got, [label, "index", "value"], rows, Rules(), ctx.self_test)


def run_mat(ctx):
    import hdf5storage
    import numpy as np
    import scipy.io as io

    for version in ("4", "6", "7", "7.3"):
        name = f"workspace-{version}.mat"
        path = os.path.join(ctx.folder, name)
        a = np.arange(24, dtype="f8").reshape(6, 4) / 7
        data = dict(a=a, z=a-2j*a, label=np.array(["delta", "alpha"]))
        if version != "4":
            data["count"] = np.array([[2**53 + 1, 2**64 - 1]], "u8")
            data["cube"] = np.arange(60, dtype="i2").reshape(5, 4, 3)
        if version == "7.3":
            hdf5storage.savemat(path, data, store_python_metadata=False)
            saved = hdf5storage.loadmat(path)
        else:
            io.savemat(path, data, format="4" if version == "4" else "5",
                       do_compression=version == "7")
            saved = io.loadmat(path)
        arrays = [(k, saved[k]) for k in data if k not in ("z", "label")]
        arrays += [("z.real", saved["z"].real), ("z.imag", saved["z"].imag),
                   ("label", saved["label"].reshape(-1))]
        check_stack(ctx, "mat", name, sorted(arrays))


def run_hdf5(ctx):
    import h5py
    import hdf5plugin
    import numpy as np

    for layout in ["earliest", "latest"]:
        name = f"groups-{layout}.h5"
        path = os.path.join(ctx.folder, name)
        with h5py.File(path, "w", libver=layout) as f:
            f["time"] = np.arange(8, dtype=">i4")
            f.create_dataset("not_yet_measured", dtype="f4")
            f.create_dataset("no_samples", shape=(0, 3), dtype="f4")
            f["labels"] = ["north", "south"]
            f.create_dataset("packed", data=np.arange(128, dtype="i4") % 7, compression="lzf", shuffle=True)
            f.create_dataset("blocks", data=np.arange(128, dtype="i4") % 7, **hdf5plugin.LZ4(nbytes=64))
            f.create_dataset("zstd", data=np.arange(128, dtype="i4") % 7, **hdf5plugin.Zstd())
            f["ok"] = np.array([True, False])
            f["records"] = np.array([(2, 1.25), (3, 4.5)], dtype=[("x", ">i4"), ("y", "<f8")])
            f["run/scale"] = np.float64(-0.25)
            f["run/count"] = np.array([2**53 + 1, 2**64 - 1], dtype=">u8")
            samples = np.arange(120, dtype="f4").reshape(8, 5, 3) / 7
            f.create_dataset("run/samples", data=samples, chunks=(3, 3, 2), compression="gzip", shuffle=True)
        with h5py.File(path) as f:
            arrays = []
            def collect(key, item):
                if isinstance(item, h5py.Dataset):
                    if item.shape is None:
                        return
                    if item.dtype.names:
                        arrays.extend((f"/{key}.{field}", item[field]) for field in item.dtype.names)
                    elif h5py.check_string_dtype(item.dtype):
                        arrays.append(("/" + key, np.asarray(item.asstr()[()], dtype=str)))
                    else:
                        arrays.append(("/" + key, np.asarray(item[()])))
            f.visititems(collect)
            check_stack(ctx, "hdf5", name, sorted(arrays))


def run_netcdf(ctx):
    import netCDF4
    import numpy as np

    for fmt in ["NETCDF3_CLASSIC", "NETCDF3_64BIT_OFFSET", "NETCDF3_64BIT_DATA", "NETCDF4", "NETCDF4_CLASSIC"]:
        name = f"grid-{fmt}.nc"
        path = os.path.join(ctx.folder, name)
        with netCDF4.Dataset(path, "w", format=fmt) as f:
            f.createDimension("time", None)
            f.createDimension("x", 7)
            f.createVariable("time", "i4", ("time",))[:] = np.arange(12)
            options = {"zlib": True} if fmt.startswith("NETCDF4") else {}
            f.createVariable("field", "f8", ("time", "x"), **options)[:] = np.arange(84).reshape(12, 7) / 11
            f.createVariable("quality", "i2", ("time",))[:] = np.arange(12) - 5
            packed = f.createVariable("packed", "i2", ("x",), fill_value=-99)
            packed[:] = [10, 0, -15, 23, 34, -99, 8]
            packed.missing_value = np.array([-15, 34], dtype="i2")
            packed.scale_factor = 0.25
            packed.add_offset = 5.
            single = f.createVariable("single", "i2", ("x",))
            single[:] = [0, 3, -47, 1456, -951, -5, 111]
            single.scale_factor = np.float32(0.1)
            single.add_offset = np.float32(0.2)
            # Unpacking multiplies first. A double offset widens the sum,
            # while a 32-bit count already needs a double for the product.
            for key, kind in [("mixed", "i2"), ("wide", "i4")]:
                v = f.createVariable(key, kind, ("x",))
                v[:] = [-47, 3, 7, -951, -5, 11, 20]
                v.scale_factor = np.float32(0.1)
                v.add_offset = np.float64(0.2) if key == "mixed" else np.float32(0.2)
            flags = f.createVariable("flags", "i2", ("x",))
            flags[:] = [-1, 8, -2, -3, 3, 4, 5]
            flags.missing_value = np.array([-1, -2], dtype="i2")
            flags.setncattr("_Unsigned", "true")
            depth = f.createVariable("depth", "f4", ("x",))
            depth[:] = [0., -0., -1., 1., -2., np.nan, 3.]
            depth.missing_value = np.array([0., -2., np.nan], dtype="f4")
            if fmt in ["NETCDF4", "NETCDF3_64BIT_DATA"]:
                counts = f.createVariable("counts", "u8", ("x",))
                counts[:] = np.arange(7, dtype="u8") + 2**53
                counts.missing_value = np.array([2**53 + 1, 2**53 + 5], dtype="u8")
        with netCDF4.Dataset(path) as f:
            arrays = [(key, v[:]) for key, v in sorted(f.variables.items())]
            check_stack(ctx, "netcdf", name, arrays)


def run_fits(ctx):
    import numpy as np
    from astropy.io import fits

    for dtype in ["u1", "i2", "u2", "i4", "u4", "i8", "u8", "f4", "f8"]:
        name = f"image-{dtype}.fits"
        path = os.path.join(ctx.folder, name)
        image = np.arange(120).reshape(3, 5, 8).astype(dtype)
        if dtype.startswith("f"):
            image /= 7
        else:
            image[0, 0, :2] = [np.iinfo(dtype).min, np.iinfo(dtype).max]
        fits.writeto(path, image)
        check_array(ctx, "fits", name, fits.getdata(path), False)

    name = "extensions.fits"
    path = os.path.join(ctx.folder, name)
    science = fits.ImageHDU(np.arange(24, dtype="i2").reshape(4, 6), name="SCI")
    science.header["BSCALE"] = 0.5
    science.header["BZERO"] = 10
    mask = fits.ImageHDU(np.eye(4, dtype="u1"), name="MASK")
    fits.HDUList([fits.PrimaryHDU(), science, fits.BinTableHDU(), mask]).writeto(path)
    with fits.open(path) as f:
        check_stack(ctx, "fits", name, [(h.name, h.data) for h in f if isinstance(h, fits.ImageHDU)])

    for codec in ("RICE_1", "GZIP_1", "GZIP_2", "PLIO_1", "HCOMPRESS_1"):
        name = f"sky-{codec}.fits"
        path = os.path.join(ctx.folder, name)
        a = np.arange(20*20, dtype="i4").reshape(20, 20)
        image = fits.CompImageHDU(a, compression_type=codec, name="SCI")
        fits.HDUList([fits.PrimaryHDU(), image]).writeto(path)
        check_array(ctx, "fits", name, fits.getdata(path), False)

    name = "groups.fits"
    path = os.path.join(ctx.folder, name)
    data = np.arange(24, dtype="f4").reshape(2, 3, 4)
    groups = fits.GroupData(data, bitpix=-32, parnames=["UU", "VV"],
                            pardata=[np.array([1, 2]), np.array([3, 4])])
    fits.GroupsHDU(groups).writeto(path)
    with fits.open(path) as f:
        g = f[0].data
        check_stack(ctx, "fits", name, [("PRIMARY.UU[1]", g.par("UU")),
                                        ("PRIMARY.VV[2]", g.par("VV")), ("PRIMARY.data", g.data)], "array")

    name = "catalog.fits.gz"
    path = os.path.join(ctx.folder, name)
    cat = fits.TableHDU.from_columns([
        fits.Column(name="star", format="A8", array=["Vega", "Sirius"]),
        fits.Column(name="flux", format="F8.2", array=[2.75, 3.5]),
    ], name="CAT")
    run = fits.BinTableHDU.from_columns([
        fits.Column(name="id", format="K", array=[2**53+1, 2**53+2]),
        fits.Column(name="ok", format="L", array=[False, True]),
    ], name="RUN")
    fits.HDUList([fits.PrimaryHDU(), cat, run]).writeto(path)
    with fits.open(path) as f:
        check_stack(ctx, "fits", name, [(h.name + "." + c, h.data[c]) for h in f[1:] for c in h.columns.names], "array")


def run_nifti(ctx):
    import nibabel as nib
    import numpy as np

    for dtype in ["i1", "u1", "i2", "u2", "i4", "u4", "i8", "u8", "f4", "f8"]:
        name = f"volume-{dtype}.nii"
        path = os.path.join(ctx.folder, name)
        data = np.arange(120).reshape(3, 4, 5, 2).astype(dtype)
        header = nib.Nifti1Header(endianness=">" if dtype.startswith("u") else "<")
        header.set_data_dtype(dtype)
        nib.save(nib.Nifti1Image(data, np.eye(4), header), path)
        check_array(ctx, "nifti", name, np.asarray(nib.load(path).dataobj), True)

    for suffix in ["nii", "nii.gz"]:
        name = f"scaled.{suffix}"
        path = os.path.join(ctx.folder, name)
        image = nib.Nifti1Image(np.arange(120, dtype="i2").reshape(3, 4, 10), np.eye(4))
        image.header.set_slope_inter(-0.25, 5.5)
        nib.save(image, path)
        check_array(ctx, "nifti", name, np.asarray(nib.load(path).dataobj), True)


    for dtype in ("c8", "c16"):
        name = f"complex-{dtype}.nii.gz"
        path = os.path.join(ctx.folder, name)
        a = np.arange(24).reshape(2, 3, 4)
        image = nib.Nifti2Image((a + 1j * a).astype(dtype), np.eye(4))
        image.header.set_slope_inter(0.5, 2)
        nib.save(image, path)
        a = np.asarray(nib.load(path).dataobj)
        check_stack(ctx, "nifti", name, [("real", a.real), ("imag", a.imag)])


def run_mrc(ctx):
    import mrcfile
    import numpy as np

    for dtype in ["i1", "i2", "u2", "f2", "f4", "c8"]:
        name = f"map-{dtype}.mrc"
        path = os.path.join(ctx.folder, name)
        data = np.arange(120).reshape(3, 5, 8).astype(dtype)
        if dtype.startswith("i"):
            data -= 60
        if dtype == "c8":
            data.imag = data.real - 42
        with mrcfile.new(path) as image:
            image.set_data(data)
        with mrcfile.open(path) as image:
            if dtype == "c8":
                check_stack(ctx, "mrc", name, [("real", image.data.real), ("imag", image.data.imag)])
            else:
                check_array(ctx, "mrc", name, image.data, False)


FORMATS = [
    # name, modules of Python and programs that it needs, what it does
    ("text", ["pandas"], run_text),
    ("parquet", ["pyarrow", "numpy"], run_parquet),
    ("feather", ["pyarrow", "numpy"], run_feather),
    ("npy", ["numpy"], run_numpy),
    ("npz", ["numpy"], run_npz),
    ("fits", ["numpy", "astropy"], run_fits),
    ("nifti", ["numpy", "nibabel"], run_nifti),
    ("mrc", ["numpy", "mrcfile"], run_mrc),
    ("hdf5", ["numpy", "h5py", "hdf5plugin"], run_hdf5),
    ("netcdf", ["numpy", "netCDF4"], run_netcdf),
    ("mat", ["numpy", "scipy", "hdf5storage"], run_mat),
    ("stata", ["pandas", "pyreadstat"], run_stata),
    ("spss", ["pandas", "pyreadstat"], run_spss),
    ("xpt", ["pandas", "pyreadstat"], run_xpt),
    ("rds", ["pandas", "pyreadr"], run_r),
    ("rds by R", ["Rscript"], run_r_native),
    ("xlsx", ["openpyxl"], run_xlsx),
    ("xlsx shared", ["openpyxl", "xlsxwriter"], run_xlsx_shared),
    ("xls", ["xlwt", "xlrd"], run_xls),
    ("native", ["pyreadstat"], run_native),
    ("table ID", ["pandas", "pyarrow", "numpy", "pyreadstat"], run_table_id),
]


class Context:
    def __init__(self, dvn, folder, tally, self_test):
        self.dvn, self.folder, self.tally, self.self_test = dvn, folder, tally, self_test

    def broken(self, fmt, file, error):
        """dvn gave no table for a file. That counts as a mismatch of the whole file."""
        self.tally.add(fmt, files=1)
        file_away(self.tally, file, [(fmt, file, "-", None, str(error), "a table", "dvn did not show the file")])


def missing_modules(modules):
    import importlib.util

    # A name that starts with a capital letter is a program, not a module.
    return [m for m in modules if (shutil.which(m) if m[0].isupper() else importlib.util.find_spec(m)) is None]


def main():
    parser = argparse.ArgumentParser(description="Check the readers of dvn against established libraries.")
    parser.add_argument("dvn", help="the dvn program to check")
    parser.add_argument("--keep", metavar="DIR", help="write the generated files here and leave them")
    parser.add_argument("--require-all", action="store_true", help="fail if a format was skipped for want of a library")
    parser.add_argument("--self-test", action="store_true", help="also change reference cells and require that each change is noticed")
    parser.add_argument("--native", metavar="DIR", action="append", default=[], help="also check the files of Stata, SAS and SPSS below this folder; may be given more than once")
    parser.add_argument("--only", metavar="FORMAT", action="append", help="check only this format; may be given more than once")
    args = parser.parse_args()
    NATIVE.extend(args.native)
    unknown = [name for name in args.only or [] if name not in [f[0] for f in FORMATS]]
    if unknown:
        parser.error(f"no such format: {', '.join(unknown)}. There are: {', '.join(f[0] for f in FORMATS)}")
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="backslashreplace")

    dvn = os.path.abspath(args.dvn)
    if not os.path.isfile(dvn):
        sys.exit(f"no such program: {dvn}")
    version = subprocess.run([dvn, "--version"], capture_output=True, text=True).stdout.strip()
    root = os.path.abspath(args.keep) if args.keep else tempfile.mkdtemp(prefix="dvn-crosscheck-")
    tally = Tally()
    try:
        for name, modules, run in FORMATS:
            if args.only and name not in args.only:
                continue
            lacking = missing_modules(modules)
            if lacking:
                tally.skipped.append((name, "not installed: " + ", ".join(lacking)))
                continue
            folder = os.path.join(root, name.replace(" ", "_"))
            if os.path.isdir(folder):
                shutil.rmtree(folder)
            os.makedirs(folder)
            before = len(tally.mismatches)
            run(Context(dvn, folder, tally, args.self_test))
            if not tally.cells.get(name) and len(tally.mismatches) == before:
                tally.mismatches.append((name, "-", "-", "-", "0 cells", "some cells", "nothing was compared"))
    finally:
        if not args.keep:
            shutil.rmtree(root, ignore_errors=True)
    return report(tally, version, args)


def report(tally, version, args):
    print(f"{version}, seed {SEED}")
    print()
    print(f"{'format':<12}{'files':>7}{'cells compared':>17}{'cells not read':>17}")
    for name, _, _ in FORMATS:
        if name in tally.files:
            print(f"{name:<12}{tally.files[name]:>7}{tally.cells[name]:>17,}{tally.unread[name]:>17,}")
    print(f"{'all':<12}{sum(tally.files.values()):>7}{sum(tally.cells.values()):>17,}{sum(tally.unread.values()):>17,}")
    if tally.skipped:
        print("\nSkipped:")
        for name, why in tally.skipped:
            print(f"  {name}: {why}")
    print("\nNot covered:")
    for what, why in NOT_COVERED:
        print(f"  {what}: {why}")
    if tally.notes:
        print("\nNotes:")
        for note in tally.notes:
            print(f"  {note}")
    if tally.known:
        print("\n" + "=" * 78)
        print("KNOWN DIFFERENCES. These do not fail the run, and they are not settled.")
        print("=" * 78)
        by_key = {}
        for key, item in tally.known:
            by_key.setdefault(key, []).append(item)
        for key, items in by_key.items():
            where = key[0] if key[1] is None else f"{key[0]}, column {key[1]}"
            print(f"\n  {where}: {len(items)} differences")
            print(f"    {KNOWN[key][1]}")
            for _, _, row, column, dvn, library, why in items:
                print(f"    row {row}, column {column}: dvn {dvn}, library {library}: {why}")
    failed = False
    if tally.stale:
        failed = True
        print("\nKnown differences that were not seen. Remove them from KNOWN:")
        for key, row, dvn in tally.stale:
            print(f"  {key[0]}, column {key[1]}, row {row}: dvn no longer shows {dvn}")
    if args.self_test:
        print(f"\nSelf test: {tally.mutations:,} changed reference cells, {len(tally.missed)} not noticed")
        for file, row, column, ref in tally.missed[:50]:
            failed = True
            print(f"  {file}, row {row}, column {column}: a change of {ref} went unnoticed")
    if tally.mismatches:
        failed = True
        print(f"\nMISMATCHES: {len(tally.mismatches)}")
        per_file = {}
        for fmt, file, row, column, dvn, library, why in tally.mismatches:
            shown = per_file.get(file, 0)
            per_file[file] = shown + 1
            if shown < 12:
                print(f"  {fmt}  {file}  row {row}  column {column}")
                print(f"      dvn:     {dvn}")
                print(f"      library: {library}")
                print(f"      {why}")
        for file, count in per_file.items():
            if count > 12:
                print(f"  {file}: {count - 12} more")
    if args.require_all and tally.skipped:
        failed = True
        print("\n--require-all: a format was skipped")
    print()
    print("FAILED" if failed else "ok: every compared cell agrees")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
