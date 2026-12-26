---
title: Choose a tutorial
description: Try dvn with a spreadsheet, a Stata, SAS, R or Python script, a Git project or a co-author. Each tutorial starts in an empty folder with eight invented loans.
sidebar:
  label: Choose a tutorial
next: false
---

Did lending pass a million dollars in 2022? A revised spreadsheet has just arrived. The number of rows is the same, but the answer has changed.

[Install dvn](/start/install/) and choose a starting point. Each pair of lessons uses eight invented loans. Only the Git lessons need Git.

## I want a dataset to try

Start in a terminal with one command. It gives you a folder called `loan-review` with the original data and the history of a revision.

```sh
dvn clone -b first https://mgao6767.github.io/dvn/samples/loans.dvn loan-review
```

The website is read-only. You can edit files, make branches and save versions in your own copy. For practice sending changes, use the [co-author lessons](#i-share-data-with-co-authors).

1. [Pull a revision and find out why the answer changed](/tutorials/pull-a-revision/)
2. [Keep both results with the data behind them](/tutorials/reproduce-a-result/)

## I keep copies in a folder

A colleague sends a spreadsheet with one interest rate corrected. It still has eight loans. Are they the same eight? Start here if you have never opened a terminal or used version control.

1. [Check a new delivery with one command](/tutorials/check-a-delivery/)
2. [Save just the correction and get the original back](/tutorials/save-a-correction/)

## I run scripts

Your code ran without an error. Did it still select the right loans? One clone gives you the input and complete Stata, SAS, R and Python scripts. Run just the one you use.

1. [Save a script's output on every run](/tutorials/run-a-script/)
2. [Catch a filter that dropped a year](/tutorials/test-a-filter/)

## I already use Git

Which data went with the report you submitted? If you know `git add` and `git commit`, start here.

1. [Tie a report to its data](/tutorials/git-lock/)
2. [Recover the data behind a Git tag](/tutorials/git-tag/)

## I share data with co-authors

Two people edited the same file. Can you keep both corrections? Once you know how to save a version, play both authors on one computer.

1. [Review a change before taking it](/tutorials/share-changes/)
2. [Resolve a conflict and check both copies](/tutorials/merge-corrections/)

## I need a particular command

Find a task in the [recipes](/recipes/) or look up a command by [name](/help/commands/).
