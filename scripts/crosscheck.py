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

The reference is what the library reads back from the file. For two SPSS range
endpoints the script also reads the stored doubles. For escaped carriage returns
it checks what openpyxl reads against the text given to XlsxWriter.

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

Exit code 0: every cell agreed. 1: a mismatch, or with --require-all a skipped format.
"""
from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
import tempfile

from reader_checks.arrays import (
    run_fits, run_hdf5, run_mat, run_mrc, run_netcdf, run_nifti, run_npz, run_numpy,
)
from reader_checks.arrow import run_feather, run_parquet
from reader_checks.check import Context, Tally
from reader_checks.excel import run_xls, run_xlsx, run_xlsx_shared
from reader_checks.identity import run_table_id
from reader_checks.native import run_native
from reader_checks.r import run_r, run_r_native
from reader_checks.samples import SEED
from reader_checks.stat import run_spss, run_stata, run_xpt
from reader_checks.text import run_ipac, run_text

# What no library here can write, or what dvn says it does not read. These never fail.
NOT_COVERED = [
    ("sas7bdat", "check-diff.py generates pairs with pyreadstat. Files that SAS wrote are checked where a package brings them or --native names them"),
    ("SAS transport (.xpt) with several tables", "dvn says it does not read them"),
    ("R save() files (.RData)", "dvn says it does not read them, only saveRDS files"),
    ("R files packed with xz or bzip2", "dvn says it does not read them"),
    ("Binary and oversized Stata strL sections", "only long strings stored as text within the reader's limits are generated"),
    ("Excel .xlsb", "no Python library writes it"),
    ("Formulas in Excel", "openpyxl and xlwt write no cached result for dvn to show"),
]

FORMATS = [
    # name, modules of Python and programs that it needs, what it does
    ("text", ["pandas"], run_text),
    ("ipac", ["astropy"], run_ipac),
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
            run(Context(dvn, folder, tally, args.self_test, args.native))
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
    failed = False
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
