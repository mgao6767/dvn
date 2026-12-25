---
title: "Recipes: short answers to common data tasks"
description: Step-by-step recipes for keeping versions of CSV, Stata, SAS, SPSS, R, Parquet and Excel files and comparing them. No Git needed.
sidebar:
  label: All recipes
---

Each recipe solves one task in a few steps, with the commands to type and what dvn answers. You need [dvn installed](/start/install/) and a terminal [in the folder of your data](/start/install/#go-to-your-folder). You do not need to know Git.

New to dvn? [Your first project](/start/first-project/) takes ten minutes and shows the idea.

## Start keeping versions

| Recipe | What you get |
|---|---|
| [Keep versions of a CSV file without Git](/recipes/keep-versions-of-a-csv-file/) | One file with a history, in six commands |
| [Keep a version history of a Stata .dta file](/recipes/stata-dta-version-history/) | Every state of a dataset that your do-files replace |
| [Replace files named final_v2 with one file and its history](/recipes/replace-final-v2-copies/) | The copies you have now, turned into versions |
| [Add a new data file to a project](/recipes/add-a-new-data-file/) | A history for a file that came later |
| [Save a new version of one file and leave the others](/recipes/save-one-file-only/) | A version of the file that is ready |
| [Save a data version from a Stata, R or Python script](/recipes/save-a-version-from-a-script/) | A version after each run, without thinking of it |
| [Check whether a data file changed since you last saved it](/recipes/check-whether-data-changed/) | A yes or no for the whole project |

## See what changed

| Recipe | What you get |
|---|---|
| [See which rows and columns changed in a CSV file](/recipes/see-what-changed-in-a-csv-file/) | Added, removed and changed rows since the last save |
| [Check what a new data delivery changed](/recipes/check-a-new-data-delivery/) | Lost rows and revised values in an updated extract |
| [Find which rows a cleaning script dropped](/recipes/find-rows-a-script-dropped/) | The list of removed observations |
| [Find the rows where one variable changed](/recipes/find-changes-in-one-column/) | Old and new values of one column |
| [Compare datasets with many columns](/recipes/compare-datasets-with-many-columns/) | Only the variables that changed |

## Compare two files

None of these needs a project. Two files are enough.

| Recipe | What you get |
|---|---|
| [Compare two CSV files and list the differences](/recipes/compare-two-csv-files/) | The rows and columns that differ |
| [See what changed between two Excel files](/recipes/compare-two-excel-files/) | Changed cells, sheet by sheet |
| [Compare two Stata .dta files](/recipes/compare-two-stata-dta-files/) | Observations and variables that differ |
| [Compare two SPSS .sav files](/recipes/compare-two-spss-sav-files/) | Cases and variables that differ |
| [Compare two Parquet or Feather files](/recipes/compare-two-parquet-or-feather-files/) | Rows that differ, without loading the files |
| [Compare two R data frames saved as .rds files](/recipes/compare-two-r-rds-files/) | Rows that differ, without starting R |
| [Check whether two data files are identical](/recipes/check-two-files-are-identical/) | A clear answer for you and a co-author |
| [Check that two files hold the same table, in any format or order](/recipes/check-two-files-hold-the-same-table/) | One ID for the same columns and values |
| [Compare two datasets that are sorted differently](/recipes/compare-files-sorted-differently/) | Rows matched by an ID column |
| [Compare two files after a column was renamed](/recipes/compare-after-renaming-a-column/) | The renamed variable as one column |
| [Compare two datasets and ignore rounding differences](/recipes/ignore-rounding-differences/) | Only the differences that matter |
| [Look inside a large data file without opening it](/recipes/look-inside-a-data-file/) | Columns and rows of any file, at once |

## Go back

| Recipe | What you get |
|---|---|
| [Undo a change to a Stata .dta file](/recipes/undo-a-change-to-a-stata-dta-file/) | The last saved version, after a wrong `save, replace` |
| [Go back to last week's version of a dataset](/recipes/go-back-to-an-earlier-version/) | An earlier version as a file |
| [Recover a data file you deleted by accident](/recipes/recover-a-deleted-data-file/) | The file as you last saved it |
| [Undo the last saved version of your data](/recipes/undo-the-last-saved-version/) | All files as they were one version earlier |
| [List every saved version of a data file](/recipes/list-versions-of-a-data-file/) | The history of a file, with dates and notes |

## Papers and co-authors

| Recipe | What you get |
|---|---|
| [Send a dataset and its history to a co-author in one file](/recipes/send-data-to-a-co-author/) | Every version on their computer, from one file you send |
| [Share data versions through a Dropbox, OneDrive or network folder](/recipes/share-data-through-dropbox-or-onedrive/) | Versions that pass between your computers with two commands |
| [Name the data version before you submit a paper](/recipes/name-a-version-before-submitting/) | A name that always means the submitted data |
| [See how the data changed since you submitted the paper](/recipes/see-changes-since-submission/) | An answer for the referee |
| [Put the data of a paper into a folder for a replication package](/recipes/replication-package-folder/) | All files of one version in a new folder |
| [Publish the data of a paper so that readers get it with one command](/recipes/publish-data-for-a-paper/) | One file in an archive, and one command that fetches and checks it |
| [Send a co-author exactly the version a table was made from](/recipes/record-which-data-a-table-used/) | A data ID that proves you hold the same data |

## With Git

For people who keep their code in Git. Everybody else can skip this part.

| Recipe | What you get |
|---|---|
| [Track data files alongside a Git repository](/recipes/track-data-alongside-a-git-repository/) | Large data out of Git, and each Git commit tied to its data |
| [Check that a data file is the one the code was run with](/recipes/check-data-matches-the-code/) | `same`, `different` or `missing` for each file |
| [Compare the data of two Git branches](/recipes/compare-data-between-git-branches/) | Rows that differ between branches |
| [Get the data that belongs to a Git tag or an old Git commit](/recipes/data-of-a-git-tag/) | The data of a tag in a folder |
| [Restore data files after git clean deleted them](/recipes/restore-data-after-git-clean/) | Every file back as last saved |

## Look after the history

| Recipe | What you get |
|---|---|
| [Free disk space by forgetting old versions](/recipes/free-disk-space/) | Space back from versions you no longer need |
| [Delete a participant's data from every saved version](/recipes/remove-a-participant-from-all-versions/) | Withdrawn data out of the whole history |
| [Check that stored data is not damaged](/recipes/check-stored-data-is-not-damaged/) | Proof that every version can be read |
| [Stop tracking a data file](/recipes/stop-tracking-a-file/) | A file left out from now on |
| [Rename a data file and keep its history](/recipes/rename-a-data-file/) | A new name, with the old versions in reach |
| [Move a project and its history to another folder or disk](/recipes/move-a-project-to-another-disk/) | The project in a new place, checked |

dvn keeps the history on your own disk. It does not copy data to other computers, and it is no backup. [Keep your data safe](/guide/keep-it-safe/) says what that means.
