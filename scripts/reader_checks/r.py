"""Check R data frames with pyreadr and R itself."""
from __future__ import annotations

import os
import shutil
import subprocess
from fractions import Fraction

from .cells import NULL, Rules, c_bool, c_date, c_float, c_int, c_stamp, c_text
from .check import Broken, check_table, dvn_show, spelled
from .samples import AWKWARD_NAMES, SEED, WORDS, holes, rng, some_floats, some_words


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
        # For zero rows it writes no row names at all.
        if len(frame.index):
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
