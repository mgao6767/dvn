"""Reference values and comparison rules shared by every reader."""
from __future__ import annotations

import base64
import datetime as dt
import math
import re
from decimal import Decimal
from fractions import Fraction

# The largest number of an IBM mainframe: all bits of the fraction, times 16 to the 63rd.
IBM_LARGEST = (1 - 16.0**-14) * 16.0**63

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
    if isinstance(dvn, dict) and "not_read" in dvn:
        return "dvn did not read the cell"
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
