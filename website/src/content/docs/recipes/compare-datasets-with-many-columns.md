---
title: Compare datasets with many columns
description: Compare two versions of a wide dataset and see only the variables that changed, however many columns the file has.
---

Your panel has 42 variables, and two versions of it differ in a few cells. A table with all columns does not fit on the screen.

The example compares two files. The same options work with `dvn diff` inside a project.

1. Compare. dvn shows the first columns and every column with a change, and leaves out the rest.

   ```sh
   dvn diff --no-index panel_old.csv panel_new.csv
   ```

   ```text title="dvn answers"
   modified  panel_old.csv -> panel_new.csv  rows: 0 added, 0 removed, 3 changed (7,388 -> 7,381 bytes)
     changed in: x08 (1), x20 (1), x29 (1), x39 (1)
     #  line  @@   firm  year    x01    x02  ...  x08         ...  x20          ...  x29         ...  x39         ...
     1     6  ->    104  2020   1.16   54.7  ...  79.76->1.5  ...  52.93        ...  78.04->2.5  ...  44.11       ...
     2    19  ->    117  2021  53.67  79.87  ...  7.77        ...  66.99->77.0  ...  89.61       ...  91.02       ...
     3    24  ->    122  2022  42.21  97.21  ...  28.65       ...  96.08        ...  26.67       ...  64.35->0.0  ...
     34 columns left out: --full
   ```

   `...` stands for columns that are left out. The line `changed in` names every column with a change.

2. Pick the columns yourself.

   ```sh
   dvn diff --no-index panel_old.csv panel_new.csv --columns firm,year,x08,x29
   ```

   ```text title="Part of what dvn answers"
     #  line  @@   firm  year  x08         x29
     1     6  ->    104  2020  79.76->1.5  78.04->2.5
     2    19  ->    117  2021  7.77        89.61
     3    24  ->    122  2022  28.65       26.67
   ```

3. Show only the rows that changed in one variable.

   ```sh
   dvn diff --no-index panel_old.csv panel_new.csv --changed-in x39
   ```

4. See one change with each column on a line of its own. Nothing is left out or shortened.

   ```sh
   dvn diff --no-index panel_old.csv panel_new.csv --changes 2 --full
   ```

   ```text title="Part of what dvn answers"
     change 2: line 19 changed
       firm: 117
       year: 2021
       x01: 53.67
   ```

   The list goes on with one line for each column. A changed value reads `66.99 -> 77.0`.

The table is as wide as the terminal window. Make the window wider, or set the width in characters with `--width 200`.

## Related

- [Find the rows where one variable changed](/recipes/find-changes-in-one-column/)
- [Look inside a large data file without opening it](/recipes/look-inside-a-data-file/)
