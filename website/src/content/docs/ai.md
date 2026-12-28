---
title: For AI agents
description: How an agent uses dvn safely, a text for AGENTS.md, and all pages as plain text.
---

dvn is a command-line program without a pager, and without a prompt except `stash -p`, `rebase -i` and a login for a web server. An agent that can run commands can use it to find out what a script or a person did to a dataset, without reading the data into its context.

## Give your agent the documentation

| Address | What it holds |
|---|---|
| [`llms.txt`](/llms.txt) | The short overview, with links to the rest |
| [`llms-small.txt`](/llms-small.txt) | Everyday use and the interface, shortened |
| [`llms-full.txt`](/llms-full.txt) | All pages |
| `index.md` behind any address | One page, such as [this one](/ai/index.md) |

## A text for AGENTS.md or CLAUDE.md

Copy this into the file that your agent reads at the start:

```text wrap
## Data versions

The data files of this project are versioned with dvn (`dvn --help`).

- Before changing data, run `dvn status`. If it lists changes, ask before you go on.
- If the project commits `dvn.lock` in Git, run `dvn status --exit-code git:HEAD`
  before reproducing a result. Stop if the inputs differ or the check fails.
- After changing data, run `dvn diff --limit 0` and compare the counts with what you
  meant to do. Look at details with `--changes 1:20`, `--only removed`,
  `--changed-in COLUMN` or `--columns A,B`.
- If nearly all rows differ, the order may have changed: add `--key ID,YEAR` with the
  columns that identify a row. `--rename OLD NEW` and `--tolerance 0.001` exist too.
- To trace one value through saved versions, use `dvn log --key loan=1004
  --columns rate -- loans.csv` with the actual key, column and file.
- Report the counts of added, removed and changed rows to the user.
- When the user agrees, add a new file with `dvn add FILE` and save what is
  staged with `dvn commit -m "what you did"`. A script can run both commands
  every time it writes the file.
- Never use `--force`, `dvn git off`, `git clean -x`, or delete `.dvn` without asking.
- To look at an old version, use `dvn show HEAD~1:PATH`, or
  `dvn checkout HEAD~1 --output NEW -- PATH`, which overwrites nothing.
- Add `--json` when you parse the answer. The last line has the type `end`.
```

## What an agent can rely on

- **Small answers.** `dvn diff --limit 0` describes a comparison of millions of rows in a few lines. The counts are exact, and what is left out is said, with the option that shows it.
- **Numbered changes.** `--changes 101:200` gives the next part. Between two commits the numbers never change.
- **The same question gives the same answer,** byte for byte.
- **Errors with a name.** `pending-changes` or `unknown-revision`, an exit code, and commands that can be run next. If one of them destroys something, it says so.

```console
$ dvn diff --changed-in rate --json
{"type":"file","path":"data/loans.csv","change":"modified", ... ,"added":1,"removed":1,"changed":1, ... }
{"type":"row","n":1,"change":"changed","old_line":5,"new_line":5, ... }
{"type":"end","schema":2,"files":1,"compared":1,"different":true,"complete":false}
```

`complete` is `false` here because `--changed-in` left out two of the three changes.

[The interface](/developers/interface/) lists all fields, exit codes and error names, and says what stays stable from version to version.

:::caution
The data that an agent reads through dvn goes to the provider of the AI model, like everything else in its context. Check whether the agreement for your data allows that. The counts from `--limit 0` hold column names but no values.
:::
