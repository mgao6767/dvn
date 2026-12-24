---
title: Questions
description: Space, speed, file sizes, other tools, and what happens to your files.
---

### Does rdv change my files?

No. It reads them, and writes only when you ask for an earlier version with `rdv checkout` or `rdv revert`.

### How much space does it take?

Much less than copies. A generated table with 2 million rows, 79 MB as CSV, takes 15 MB to store. A second version with 100 more rows adds 0.03 MB, and one with 30% of the rows removed adds 2.6 MB. Compressed files such as Parquet and Excel take about a full copy for each version. [All measurements](/developers/measurements/)

### How long does it take?

That same table takes 0.1 seconds to save and up to 0.3 seconds to compare, on a desktop computer from 2022 with a fast disk.

### Is there a limit to the size of a file?

Not one you are likely to meet. Files don't have to fit into memory.

### Do I need to know Git?

No. rdv works on its own. If you do use Git for your code, [the two work together](/guide/coauthors/).

### Why not just put the data into Git?

Git is made for source code. It keeps data as text or as a block without structure, GitHub refuses files above 100 MB, and a comparison shows long lines and not rows and columns.

### Is there a window with buttons?

No. rdv is used by typing commands. AI assistants that can run commands can also do it for you: see [For AI agents](/ai/).

### Does it save by itself?

No. A version is saved when you run `rdv commit`. You can put that line [at the end of a script](/guide/stata-sas-r-python/#save-a-version-at-the-end-of-a-script).

### Can I delete old versions?

Not single ones. The history is kept as a whole. To begin again, delete the hidden folder `.rdv` and run `rdv init`. All earlier versions are then gone.

### Can I move or rename the project folder?

Yes. The history is in the folder and moves with it.

### What does it cost?

Nothing. rdv is open source under the MIT licence.

### How do I cite it?

Name the program, its version from `rdv --version`, and the address `https://github.com/mgao6767/rdv`.
