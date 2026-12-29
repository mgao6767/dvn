"""Check Excel workbooks with openpyxl and xlrd."""
from __future__ import annotations

import datetime as dt
import math
import os
import re

from .cells import DAY_NS, NUMBER, nanos_of, parse_day, parse_moment, parse_time, time_nanos
from .check import Broken, dvn_show, short, spelled
from .samples import AWKWARD_NAMES, WORDS, rng, some_floats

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
    ctx.tally.mismatches.extend(found)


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
        # openpyxl gives the escape for a carriage return literally. Check the
        # spelling against the writer's input before taking its character.
        source = next(rows for title, rows, _ in chosen if title == page.title)

        def shared(cell, i, j):
            value = cell.value
            if i < len(source) and j < len(source[i]):
                original = source[i][j]
                if isinstance(original, str) and "\r" in original:
                    assert value in (original, original.replace("\r", "_x000D_"))
                    value = original
            return excel_cell(value, cell.data_type == "e")

        grid = trimmed_grid([[shared(cell, i, j) for j, cell in enumerate(row)] for i, row in enumerate(page.iter_rows())])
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
