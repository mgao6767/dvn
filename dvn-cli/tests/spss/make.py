"""Write the SPSS files of the tests with pyreadstat. Run in an empty folder."""
import datetime as dt
import sys
import pandas as pd
import pyreadstat

out = sys.argv[1]
day = dt.date
old = pd.DataFrame({
    "firm": [101.0, 102.0, 103.0, 104.0],
    "name": ["Acme, Inc", "007", "A name of more than eight bytes, to be exact forty-six", "Delta"],
    "joined": [day(2020, 3, 1), day(2021, 7, 15), None, day(2019, 1, 1)],
    "share": [0.5, 5.0, 0.30000000000000004, None],
    "seen": [dt.datetime(2024, 2, 29, 13, 5, 9), None, dt.datetime(1999, 12, 31, 23, 59, 59), dt.datetime(2001, 1, 1)],
    "a_rather_long_variable_name": [1.0, 250.0, -3.0, 1e9],
    "story": ["short", "x" * 300 + "END", "", "y" * 600 + "z"],
})
new = old.copy()
new.loc[0, "share"] = 0.75
new.loc[1, "story"] = "x" * 300 + "end"
new = pd.concat([new.iloc[:3], pd.DataFrame({
    "firm": [105.0], "name": ["Echo"], "joined": [day(2024, 2, 29)], "share": [1.0],
    "seen": [dt.datetime(2024, 3, 1)], "a_rather_long_variable_name": [2.0], "story": ["new"],
})], ignore_index=True)
labels = {"firm": {101.0: "first", 102.0: "second"}}
for name, table, how in [
    ("old.sav", old, dict(row_compress=True)),
    ("new.sav", new, dict(row_compress=True)),
    ("plain.sav", old, {}),
    ("new.zsav", new, dict(compress=True)),
]:
    pyreadstat.write_sav(table, f"{out}/{name}", file_label="made for tests",
                         column_labels={"firm": "The firm"}, variable_value_labels=labels, **how)
# Many rows, so that the notes of the reader are used, with long runs and with none.
n = 6000
big = pd.DataFrame({
    "id": [float(i) for i in range(n)],
    "zero": [0.0] * n,
    "big": [i * 1000.5 for i in range(n)],
    "tag": [f"row {i % 97}" for i in range(n)],
})
pyreadstat.write_sav(big, f"{out}/many.sav", row_compress=True)
big.loc[5432, "big"] = -1.0
big = big.drop(index=777).reset_index(drop=True)
pyreadstat.write_sav(big, f"{out}/many2.zsav", compress=True)
