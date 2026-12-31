# dvn repository format

FORMAT pins the storage capabilities and the chunk profile of a repository. Readers fail closed on any header they do not know. A repository keeps its profile and its storage for life. The capability `notes-v1` is added once and stays. `refs-v1` is there while the state needs it, as described below.

Up to 0.3.0, dvn was called rdv and kept a repository in the folder `.rdv`. The format did not change with the name, which is why its constants still carry the old one: `RDV 1` in the header, `RDV` at the start of a record, `RDVP` and `RDVEND` in a pack, and the seed `rdv-gear-v1` of the Gear table.

Every release of dvn reads the repositories that the releases before it wrote. A release that stores something an older one cannot read names it in the `required` line, and the older one then refuses the repository.

## Header

The following header selects the default Gear profile and compact encoding. Fixed uses `fixed-262144-v1`. Raw storage uses `required=raw,pages`. FORMAT contains exactly these ASCII bytes with LF line endings and a final LF, and the reader checks the complete value. Format 1 pins the framing, accepted codecs, identity rules and canonical chunk profiles documented here. A future incompatible change requires a distinct header.

With `notes-v1` at the end of the `required` line, as in `required=raw,pages,compact-v1,notes-v1`, commits may have notes. dvn after 0.3.0 starts every repository with it. In a repository without it, the writer replaces FORMAT by the header with `notes-v1`, durably, before it writes the first commit that has notes. A reader from before the notes then fails closed on the header, and never meets a commit that it would take for damage.

With `refs-v1` after `notes-v1`, as in `required=raw,pages,compact-v1,notes-v1,refs-v1`, a state may have [names](#names) and an [index](#the-index): branches other than `main`, a `HEAD` that names a commit and no branch, and files whose staged content is not that of the last commit. `refs-v1` is never there without `notes-v1`. A repository starts without it, and its one branch is then `main`. The writer replaces FORMAT by the header with `refs-v1`, durably, before it writes the first state that has names or an index. A reader from before the names then fails closed on the header, and never meets a state that it would take for damage. Once the writer has published a state that has neither names nor an index, it replaces FORMAT by the header without `refs-v1` again, and such a reader opens the repository as before. If that replacement is lost, the header asks for more than the state needs. That harms nothing, and the next such state makes up for it. A repository of an earlier version opens as it is: its commits are those of the branch `main`.

With `merge-v1` after `refs-v1`, as in `required=raw,pages,compact-v1,notes-v1,refs-v1,merge-v1`, a commit may have [more than one parent](#merges). `merge-v1` is never there without `refs-v1`. The writer replaces FORMAT by the header with `merge-v1`, durably, before it writes the first such commit, and the header keeps it from then on: a commit is never unwritten. A reader from before the merges then fails closed on the header, and never looks for a commit under a kind that it does not know.

```text
RDV 1
required=raw,pages,compact-v1
profile=gear-262144-v1
```

All offsets below are zero-based. All integers are little-endian. An ID occupies 32 bytes. Its external representation is 64 lowercase hexadecimal digits. The object ID is BLAKE3 over ASCII `RDV`, a zero byte, byte 1, the one-byte ASCII kind, the payload length as u64, and the canonical payload. Chunk kind B uses the raw bytes. Absolute offsets and codecs do not enter a chunk or file identity.

## Framed metadata

| Offset | Bytes | Field |
|---:|---:|---|
| 0 | 4 | ASCII RDV and a zero byte |
| 4 | 1 | Version 1 |
| 5 | 1 | Kind |
| 6 | 2 | Zero flags |
| 8 | 8 | Payload length N |
| 16 | N | Canonical payload, at most 64 MiB |
| 16 + N | 32 | Object ID |

The reader rejects trailing bytes, truncated records, unsupported headers and ID mismatches. An optional ID consists of a 0 or 1 byte followed by the ID if present. A string is a u32 byte length followed by UTF-8. Counts other than string and chunk lengths are u64. The following fields appear in the listed order.

| Kind | Payload |
|---|---|
| F, file; L and N, pages | see [Files and pages](#files-and-pages) |
| T, tree | u64 entry count, ordered (path string, F ID) entries |
| C, commit | optional parent commit ID, T ID, i64 UTC Unix nanoseconds, message string. With notes, there follow a u64 count above zero and that many (name string, text string) entries in the byte order of their names, each name once. A commit without notes ends after the message, and has no count |
| M, commit of a merge | u64 count of parents, from 2 to 64, and that many commit IDs, each once. Then as in C from the T ID on. See [Merges](#merges) |
| S, state | u64 generation, optional tip commit ID, u64 tracked count, tracked entries, u64 pack count, ordered I IDs. With `refs-v1`, parts may follow: see [Names](#names) |
| I, pack index | u64 record count followed by 48-byte entries sorted by full chunk ID |
| J, checkout journal | old S ID, intended S ID, transaction directory name string, u64 change count, ordered (path string, optional old F ID, optional new F ID) entries |
| W, checkout with staging locations | J with a u8 location flag after each entry, followed by two u64 fields for flag 2 |
| A, checkout adding working files | W with a separate preparation marker as described [below](#state-and-transaction-files) |
| G, forgotten contents | u64 count, F IDs in ascending order |
| D, IDs of one forgotten fixed file | fixed F ID, Gear F ID |
| E, seen files | u64 entry count, ordered (path string, four u64 fields of a hint, F ID) entries, 0 or 1, and after a 1 u64 count and ordered (path string, F ID) entries |
| R, pending ref updates | old S ID, intended S ID, then entries to the end of the record. Each has a tag name string, optional previous commit ID and new commit ID |
| H, local commit graph layer | byte 3, then entries in order of commit ID. Each has u64 file modification time in Unix nanoseconds, u32 generation, u32 record length, u16 filter length, the framed C or M record and the filter bytes |

The notes of a commit are part of its ID. dvn writes `author` and `email` for who made the commit, and `code` for the hexadecimal ID of the Git commit that was checked out around the data. Each text is one line of at most 200 characters without control characters. A reader shows the names it knows and keeps the others.

A tracked entry consists of a path string and a 0/1 hint flag. When present, its four u64 fields give size, modification time in Unix nanoseconds, volume/device ID and file index/inode. These machine-local hints only affect status. Trees and tracked paths sort by UTF-8 bytes and use slash separators. Paths are limited to 4096 UTF-8 bytes and components to 255. Validation rejects parent components, reserved repository or device names, unsupported characters and conflicting spellings.

The checked-in hex record is a tree without entries. Its T ID is the last 32 bytes. [Record fixture](dvn-core/tests/fixtures/record.hex)

## Names

The tip of a state is the commit that `HEAD` stands for: the files in the working folder started from it, and the next commit has it as its parent.

A state that ends after its packs has no parts. `HEAD` then names the branch `main`, `main` names the tip, or nothing before the first commit, and nothing is staged. A part is written only if it is needed, so every state has one form and one ID.

Otherwise parts follow the packs. A part is a u8 number, a u64 length N and N bytes. Parts are in the order of their numbers, each at most once. A reader rejects a part whose number it does not know.

**Part 1, names.** A u8 says what `HEAD` names: 0 a commit and no branch, or 1 followed by the name of a branch as a string. Then a u64 count, and that many (name string, C ID) entries in the byte order of their names, each name once. A name is given in full:

- `refs/heads/NAME` is a branch.
- `refs/remotes/REMOTE/NAME` is where a branch of another repository was when it was last seen.

The branch that `HEAD` names has the tip as its commit. Before its first commit it has no entry, and the tip is absent. Tags are not here: [they are files](#tags-seen-files-and-the-lock), as before.

`NAME` consists of parts that `/` separates, at most 200 bytes together. Each part has 1 to 100 of the characters `A-Z a-z 0-9 . _ -`, starts with a letter or a digit, does not end in `.` or `.lock` in any case, and has no `..`. A name is not `HEAD` in any case, and not 8 or more hexadecimal digits and nothing else. `REMOTE` is one such part.

The checked-in hex record is a state of generation 7 without tracked files or packs. `HEAD` names the commit `22…22` and no branch, `main` names `11…11` and `side` names `22…22`. [State fixture](dvn-core/tests/fixtures/state-names.hex)

One replacement of the file HEAD publishes a state, so any number of names move together or not at all.

Part 1 is not written if `HEAD` names `main` and no other name exists.

## The index

The index says which content of each file the next commit takes. Its files are the tracked files of the state. The tree of the tip gives the content of each, except where part 2 gives another one.

**Part 2, the index.** A u64 count, and that many (path string, F ID) entries in the byte order of their paths, each path once and each a tracked path. The entry is the staged content of the file. It is not the content that the tree of the tip has for the path: such an entry is left out. Part 2 is not written if it has no entry.

So for a path, with the tree of the tip:

| Tracked | In the tree | In part 2 | The file is |
|---|---|---|---|
| yes | yes | no | as in the last commit |
| yes | yes | yes | staged with other content |
| yes | no | yes | staged as new |
| yes | no | no | tracked, with no content staged yet. A state from before the index tracks a new file this way |
| no | yes | no | staged as removed |

The hint of a tracked file is the size, the time and the place of the working file when it last had the content that the index holds for it. A hint decides nothing: it only saves reading a file that looks as it did.

Staged content is kept like committed content: `dvn gc` does not remove it, and `dvn fsck` reads it.

The checked-in hex record is a state of generation 7 with the tip `11…11` and no packs. It tracks `a.csv` without a hint and `b.csv` with the hint 9, 8, 7, 6, and `b.csv` is staged with the content `33…33`. [Index fixture](dvn-core/tests/fixtures/state-index.hex)

## Merges

A commit with one parent, or with none, is a C record, as it always was, with the bytes and the ID that it always had. A commit with two parents or more is an M record. Both are files of the same folder, each under its own ID, and wherever this document says the ID of a commit, it is the ID of either. A commit has one form: one parent is never written as M, and a parent is never there twice.

The first parent of an M record is the commit that `HEAD` stood for when the merge was made, and the others are the commits that were merged into it. dvn writes two parents. A reader accepts up to 64.

**Part 3 of the state, a merge that is open.** It is there from the moment a merge has stopped at files that both sides changed until the merge is ended or undone. It holds the ID of the commit that is merged, which is not the tip, then the message of the commit to come as a string, then a u64 count and that many entries in the byte order of their paths, each path once. An entry is a path string and three optional F IDs: what the file is in the base, in the tip and in the merged commit. The second and the third differ. An absent ID is a side without the file. If the two commits have several best common ancestors that do not agree on the file, the base is that of the first of them that has it.

The entries are the files that are unmerged: both sides changed them, and nobody has said yet what they are to be. The index holds an unmerged file as the tip has it. An entry leaves part 3 when the file is staged again by its name, and the part stays, without entries, until the commit with two parents is made. That commit has the tip as its first parent and the merged commit as its second, and the state after it has no part 3. Because the part is in the state, the files of a merge, its index and the fact that it is open are published together by the one replacement of HEAD, or not at all.

Part 3 needs `refs-v1`, like every part, and not `merge-v1`: only the commit with two parents does.

The checked-in hex records are a commit with the parents `11…11` and `22…22`, the tree `33…33`, the time 1 800 000 000 and the message `Merge branch 'topic'`, and a state of generation 9 with the tip `11…11` that tracks `a.csv` and merges `22…22`. In it `a.csv` is unmerged with the sides `33…33`, `44…44` and `55…55`, and `b.csv` with nothing in the base and in the tip and `55…55` in the merged commit. [Commit fixture](dvn-core/tests/fixtures/commit-merge.hex), [state fixture](dvn-core/tests/fixtures/state-merge.hex)

The merged commit of an open merge is part of the history like the tip, whether a name still leads to it or not.

Every commit that `HEAD`, a branch or a tag leads to is part of the history. A commit that none of them leads to is unused, and `dvn gc` removes it with what only it needs.

## Commits that are applied again, the stash and the reflog

A cherry-pick and a rebase make new commits that do what other commits did: each has one parent, its own time, and the message and the notes of the commit it stands for. They are C records like any other. What is new is in the state, and in one file beside it.

**Part 5 of the state, a sequence that is under way.** It is there from the moment a cherry-pick or a rebase has begun until it is ended or undone, so each step of it is one state. It holds, in this order:

- a u8 that is 1 for a cherry-pick, 2 for a rebase, and 3 for a rebase that was told what to do with its commits,
- for a rebase only: a u8 that is 1 if `HEAD` named a branch when it began and 0 otherwise, then that branch as a string if it did, then the ID of the commit that the new commits are put after,
- the ID of the commit that `HEAD` stood for when it began,
- a u64 that counts the commits that were applied or passed over so far,
- for kind 3 only: a u8, the step of the commit that is in part 3, and 0 if there is no part 3,
- a u64 count and that many IDs: the commits that are still to be applied, in their order. For kind 3 a u8 comes before each ID, the step of that commit.

A step is 0 to make the commit a commit of its own, 1 to make it one commit with the commit before it under both messages, 2 for the same under the message of the commit before it, and 3 to make it a commit of its own and wait after it. Kind 3 is written only if a step is not 0, so each sequence is written in one way. A commit that is left out, or moved, is only missing from the list or elsewhere in it.

A state with part 5 has a tip. During a rebase `HEAD` names no branch, and the branch of the part still names the commit it named before: only the end of the rebase moves it, in the one state that also takes part 5 away. Undoing puts `HEAD` back on the branch, or on the commit that the part names.

If a commit of the sequence changed a file that was changed here as well, the sequence stops with part 3 beside part 5. Part 3 is then that commit, with its message, and the base of each of its unmerged files is the file as the parent of that commit has it. The commit that ends it has one parent and is no M record. A commit that is in part 3 is not in the list of part 5, and it is counted there once it is applied or passed over.

**Part 6 of the state, the stash.** A u64 count that is not zero, and that many IDs of commits, the newest first, each once. Each is an M record as `git stash` makes it: its tree has the working files as they were put aside, its first parent is the commit that `HEAD` stood for, its second parent is a commit whose tree is the index of that moment, and a third parent, if there is one, is a commit whose tree has only the files that were not tracked. The second and the third have that same first commit as their parent, or the third has none. A stash therefore needs `merge-v1`.

To make an entry, dvn stores the working files as for an add, but keeps the resulting index in memory. The one replacement of `HEAD` that publishes the checkout also publishes the stash and its packs. Until then the old index stands, even for a file that was changed again after it was staged.

Parts 5 and 6 need `refs-v1`, like every part. A bare repository has neither.

The commits that part 5 and part 6 name are part of the history like the tip: `dvn gc` keeps them with all they need, and `dvn fsck` reads them.

The checked-in hex records are a state of generation 12 at the commit `11…11` on no branch, with the branch `topic` at `22…22`, that rebases `topic` onto `44…44`: one commit is done and `33…33` and `22…22` are to come. The same where `33…33` has the step 1 and `22…22` the step 3 ([steps fixture](dvn-core/tests/fixtures/state-steps.hex)). And a state of generation 13 with the tip `11…11` that has `33…33` and then `22…22` stashed. [Sequence fixture](dvn-core/tests/fixtures/state-sequence.hex), [stash fixture](dvn-core/tests/fixtures/state-stash.hex)

**The reflog** is the file `logs/HEAD`, and one file in `logs/heads` for each branch of this repository. Earlier versions pass them over, and nothing of the history needs them. The file of a branch is named `=` and then the name of the branch, in which every byte but `a` to `z`, `0` to `9`, `.`, `_` and `-` is written as `%` and two hexadecimal digits in capitals: so `Fix/a` has `=%46ix%2Fa`, no two branches share a file where capitals do not count, and no file has a name that a system keeps for itself. A branch whose file would have a name of more than 200 bytes has no reflog. The file goes when the branch is deleted, as in Git.

Each is text. `logs/HEAD` has one line for each state in which `HEAD` came to name another branch or another commit, and the file of a branch one line for each state in which the branch came to name another commit, the oldest first:

```
OLD NEW TIME<tab>WHAT<newline>
```

`OLD` and `NEW` are the commits before and after as 64 hexadecimal digits each, and 64 zeros where there was none. `TIME` is in nanoseconds since 1970 in UTC, as decimal digits. `WHAT` is one line of at most 200 characters without control characters, such as `commit: Add the 2024 wave`. The line is added after the state is published. So a line may be missing after a crash, and then `OLD` of the next one is not `NEW` of the last: a reader takes each line by itself. A last line without its end is no entry. [Reflog fixture](dvn-core/tests/fixtures/reflog.txt)

For `checkout: moving from FROM to TO`, a source branch longer than 120 bytes is recorded as its first 48 bytes, `...` and the 64 hexadecimal digits of the BLAKE3 hash of its full name. Branch names are ASCII and cannot contain `..`. This keeps the source identifiable within the subject limit for `@{-1}` and `switch -`.

Renaming a branch moves its reflog to the new name and adds an entry with the same commit ID in `OLD` and `NEW`. It also records the rename in `logs/HEAD` if the branch is current.

A commit that a line of the reflog names, and that is still in the repository, is kept with all it needs, like a commit that a name leads to: this is what makes an amended, reset or rebased commit come back. `dvn gc` first removes the lines that are older than 90 days, or than 30 days if the commit of `HEAD`, or for the file of a branch the commit of that branch, does not come from their `NEW`, as Git does. A version of dvn that passes the file over removes such commits when its `gc` runs, and afterwards the lines name commits that are gone, which a reader accepts. If the record is still there but damaged, `fsck`, `gc` and `forget` report the damage. A tag must be readable and lead to a valid commit for these checks. If a complete line is malformed, `dvn fsck` reports the error and `dvn gc` and `dvn forget` stop before removing objects, because what the file keeps cannot be told. `NAME@{N}` is the `NEW` of the line that is N lines before the last one, in `logs/HEAD` for `HEAD` and in the file of the branch for a branch. A bare repository has no reflog. Since 0.8 a working repository that follows Git keeps a local reflog of data commits, including those made between Git commits.

## Settings and other repositories

**Part 4 of the state, the settings.** What is set for this one repository is in its state, so a remote, the names of its branches and what follows it change together or not at all. The part holds, in this order:

- a u8 that is 1 if the repository is bare and 0 otherwise,
- the name of who makes the commits as a string, and then the address, each empty if it is not set,
- a u64 count and that many (remote string, address string) entries in the byte order of the remotes, each once,
- a u64 count and that many (branch string, remote string, branch string) entries in the byte order of the first branch, each once: the branch here, and the remote and its branch that it follows.

The name and the address are each one line of at most 200 characters without control characters. A remote is named as `REMOTE` is in a [name](#names). Its address has 1 to 4096 bytes and no control character: it is the path of a folder, or `file://` and a path, or `ssh://[USER@]HOST[:PORT]/PATH` or `[USER@]HOST:PATH` for a repository on another machine, which [docs/protocol.md](docs/protocol.md) is about, or `https://HOST[:PORT]/PATH` or `http://` and the same for one that a web server gives out, without a login, `?` or `#`. A branch follows only a remote that has an entry. Part 4 is not written if nothing is set, and it needs `refs-v1`, like every part.

**A bare repository** is the folder that `.dvn` is elsewhere, under any name and by itself, with the u8 set. It has no working folder, so its state tracks no file, has no part 2 and no part 3, and it has no `seen` and no `dvn.lock`. Its header has `refs-v1` from the start. Its `HEAD` names the branch that a clone starts on. A folder `.dvn` in a working folder never has the u8 set.

The checked-in hex record is a state of generation 11 without a tip, tracked files or packs. It is not bare, the commits are made by `Ann` with the address `ann@example.org`, the remote `backup` is at `/srv/backup.dvn` and `origin` at `file:///srv/loans.dvn`, and the branch `main` follows `main` of `origin`. [Settings fixture](dvn-core/tests/fixtures/state-settings.hex)

A remote has no layout of its own: it is a repository, and commits get from one to another as records that both hold in the same bytes under the same IDs. A record is read where it is, checked against its ID, and written where it is missing. That is why two repositories exchange commits only if their headers name the same profile and the same storage: only then does the same file have the same F ID and the same pages in both.

The order makes every moment safe. First the chunks go into new packs, which no state names yet. A chunk that is stored as a difference is copied as it is if the receiver has what it builds on, or gets it in the same pack before it, and stored by itself otherwise. Each new pack is read back and every chunk checked against its ID. Then come the pages, the F records and the trees, then the header if the commits need more of it, then the commits. Last, one state names the new packs and moves the names: `refs/remotes/REMOTE/…` after a fetch, and the branch of the receiver after a push. A receiver that stops before that has files that nothing names, which `dvn gc` removes, and it has every commit that it had.

Content that is [forgotten](#tags-seen-files-and-the-lock) at the receiver does not come back: of such a file only the F record travels. Content that is forgotten at the sender travels as its F record, and the receiver adds the ID to its own `forgotten`, before its state, unless it has the content whole. The one exception is a push, for the files of the commit that the branch is moved to: what a branch names is whole. No tree and no ID changes by any of it.

## Files and pages

The F payload is 52 bytes. At offset 0 a u32 profile identifies fixed (1) or Gear (2). At offsets 4 and 12 two u64s give the logical byte length and chunk count. At offset 20 a 32-byte ID identifies the root page. The root is the smallest depth that can contain the count. Fanout is 256, chunks are in logical order and only the rightmost page at a level may be short.

- An L leaf payload begins with a u64 count and stores that many 36-byte (B ID, u32 length) entries. Zero bytes have an empty leaf.
- An N internal payload begins with a u64 count and stores 48-byte (child ID, u64 subtree byte length, u64 subtree chunk count) entries. Readers validate the fanout and child aggregates down to the leaf.
- Under the fixed profile a file begins its first chunk at offset zero, and each chunk has 262144 bytes except for a final partial one.
- The CDC table entry for byte b uses the first eight bytes, little-endian, of BLAKE3 over ASCII `rdv-gear-v1` followed by b. After consuming 65536 bytes, start h at zero. For each subsequent byte, update h to twice h plus the table entry, modulo 2^64. Cut after the byte when the low 19 bits are zero for lengths below 262144, or the low 17 bits are zero at larger lengths. Force a cut at 1048576 bytes and emit the final tail at EOF.

The compact compatibility fixture stores two versions of `sample` after garbage collection. Both exports are compared byte for byte on Windows and Linux. [Repository fixture](dvn-cli/tests/fixtures/format-1.hex)

## File and data IDs

The file ID in `diff` is the F ID computed with the Gear profile above. The data ID in `log` is the T ID for the paths of the commit paired with those file IDs. The default profile stores both IDs directly. A fixed repository stores its own F and T records as before. To report the same IDs it can read the fixed blocks in order and compute the Gear chunks and pages in memory. This can take a full read of each distinct version. A reader needs at most one unfinished Gear chunk between blocks.

For example, let the only file be `a.csv` with the nine bytes `69 64 2c 78 0a 31 2c 32 0a`. The following IDs are pinned in [the workflow tests](dvn-cli/tests/workflow.rs).

| ID | Hex |
|---|---|
| File (Gear F) | `e325a1d4bc6d496599d7ffddb2d1b3126e240f4eb01af93d9d6ea45442e5a0fc` |
| Data (Gear T) | `0f20058adaa20bdfab43995e874ab2b336228840c6e76fca36d931bf876885db` |
| Fixed F | `a544830eb3b8bfd80ce9eb6577661ca78f5c96dd4c9fb132d300f5f29ac51166` |
| Fixed T | `a9ac47c3612437a47f40393e5a0c50ffc040c6ab72d65ade7450120f09cd16e1` |

Through 0.6.1, a fixed repository reported the last two IDs. It still accepts its stored T ID as a `data:` revision. A prefix that names two different trees is ambiguous, even if one match is an old citation. Commits, transfers and recovery always use the IDs of stored objects. A lock still requires the Gear profile.

Before a fixed repository adds a file to G, `forget` writes a D record to `forgotten-<fixed F ID>` in the repository directory. It checksums the two IDs together. Only a file listed in G uses this record, so a stop before publishing G leaves the original contents in use. The name must agree with the first ID. A reader can check the framing and IDs after deletion, but can no longer recompute the Gear ID from the bytes.

D records are optional and local. Older readers can ignore them. A file forgotten by an older writer or received as an F record alone may have none.

- Up to and including 65,536 bytes, neither profile can cut before the end of the file. Both use the same root page, also for an empty file. Validate the fixed F record, change the profile in its payload from 1 to 2 in memory and compute the Gear F ID. This needs neither the page nor the file contents.
- Above 65,536 bytes, the root of the fixed file alone cannot tell where Gear would have cut. Without a D record, report its fixed F ID and the stored T ID of every tree containing it. Mark these IDs as fixed. Never construct a T ID from a mixture of fixed and Gear IDs.

## Packs

A pack starts with the eight bytes `52 44 56 50 01 52 41 57`. Each record contains a 32-byte B ID, u32 length and raw bytes. The B ID serves as the content checksum. Writers seal at a complete record boundary when a pack reaches 512 MiB or 65,536 records.

The 48-byte footer contains the eight bytes `52 44 56 45 4e 44 01 00`, a u64 record count and the I ID. Each index entry contains a B ID, u64 offset to its record header, u32 stored length and u32 logical length. The two lengths agree for raw blocks. Both pack and index filenames use the I ID. The reader checks offsets for full, nonoverlapping coverage and checks footer, index and manifest agreement. Reading a block recomputes its B ID. Historical summary diff can inspect pack headers and footers without reading payloads.

## Compact packs

Pack magic is `52 44 56 50 02 43 4d 50`. Footer and 36-byte record headers follow the raw layout above. The record header holds the reconstructed B ID and logical length. A K index is framed like an I index. Its payload starts with a 32-byte BLAKE3 digest of the concatenated physical records, then a u64 count and sorted 48-byte entries. The digest covers each record header and encoded payload. Pack offsets identify record headers. Reading a chunk validates its reconstructed B ID. Full verification also hashes every physical pack. A repository with raw storage must reject compact packs.

If stored and logical lengths agree, the payload is raw. Otherwise stored length is positive and strictly smaller than logical length. Its first byte selects the codec.

| Tag | Remaining bytes |
|---|---|
| 0 | Empty. Reconstruct logical length zeros. |
| 1 | One Zstandard frame. Decode exactly logical length bytes. |
| 2 | 32-byte base ID, unsigned LEB128 run count, then runs. Each run stores gap from previous end, positive length and replacement bytes. |
| 3 | 32-byte base ID, one Zstandard frame decoding to a logical-length XOR mask. |
| 4 | u8 base count from 1 to 4, that many 32-byte base IDs, one Zstandard frame that copies from the bases. |
| 5 | u8 base count from 0 to 4, that many 32-byte base IDs, the shape of the chunk, one shape per base, the side data of the chunk, one Zstandard frame of the split chunk. See [Table chunks](#table-chunks). |

LEB128 fields of codec 2 use the shortest representation of a u32. Bases of codecs 2 and 3 have the same logical length. Depth counts base edges and no record stores it: a record without a base has depth zero, a record of codec 4 or 5 with bases has depth one, and a record of codec 2 or 3 has the depth of its base plus one. A reader rejects a depth above two. The commit writer starts from the previous snapshot's chunk at the same offset and length. If that chunk already has depth two, the writer follows its base references to the nearest ancestor that leaves room for another edge. Every base is committed before the record that uses it. In catalogue order, a base precedes its child by pack ordinal and record offset. Compaction preserves this order when it copies encoded records into a common pack. Physical placement, compression, CPU instruction set and worker count do not enter the F or B ID.

### Zstandard frames

Every frame is a standard Zstandard frame ([RFC 8878](https://www.rfc-editor.org/rfc/rfc8878)) without a dictionary ID or a checksum: the B ID already covers the content. A reader decodes a frame into exactly the logical length and rejects any other outcome. dvn writes at level 3. Another writer may use any level.

### Dense chunks

The commit writer uses codec 4 for a chunk that resembles older chunks at about the same place. The bases of codec 4 may have any length. Together they are at most twice as long as the longest chunk of the profile, and none of them may have a base itself, so reading a dense chunk needs at most four others.

The frame of codec 4 is made and read with the bases, one after another in their order, as its prefix: raw content that precedes the chunk in the window, as `zstd --patch-from` and `ZSTD_CCtx_refPrefix` use it. The window of the frame covers the bases and the chunk, and is never larger than 2^27 bytes.

### Table chunks

Codec 5 stores a chunk of a table with its columns together. A *shape* says how the bytes of a chunk form rows and columns, and *splitting* the chunk by this shape rearranges its bytes. The B ID still covers the chunk as it is in the file, so a wrong shape can only cost space.

To read a record with bases, decode each base, split it by the shape that the record gives for it, and use the split bases, one after another, as the prefix of the frame, as in codec 4. The rules for the bases of codec 4 hold here too: none has a base itself, and together they are at most twice as long as the longest chunk. Then undo the split of the chunk. Without bases the frame has no prefix. The shape that a base has in its own record, if any, has no meaning here.

Numbers in shapes and side data are unsigned LEB128 in the shortest representation of a u64. A shape starts with one byte:

| Byte | Shape | Remaining bytes |
|---|---|---|
| 0 | Plain. Splitting changes nothing. | None |
| 1 | Delimited text | u8 delimiter; u8 1 if lines end in CR LF, else 0; columns, from 2 to 4096 |
| 2 | Fixed rows | page, lead, rows, row, at; the number of runs, from 1 to 4096; for each run a width and a count |
| 3 | Only for a base: the fixed rows of the chunk with another `at` | at |

**Delimited text.** The delimiter is not LF, CR or a quotation mark. A line ends with LF. A quotation mark hides delimiters up to the next one or to the end of its line. A line is regular if it ends with LF, has the given number of fields and, where the shape says so, has a CR before its LF. The split chunk holds the first field of every regular line, each followed by LF, then all second fields, and so on, without the CRs. All other bytes follow in their order.

The side data says where these other bytes belong: a number of runs, then for each run the number of other bytes and the number of regular lines after them. Only the first run may have no other bytes, only the last may have no lines, and no run has neither. Splitting a base discards its side data. The other shapes have none.

**Fixed rows.** All sizes are at most 2^24 bytes and `row` is positive. The runs describe neighbouring columns of one width each, and together they are exactly `row` bytes. If `page` is 0, so are `lead` and `rows`, and rows follow each other without end; `at` is the offset of the chunk in its first row. Otherwise every page is `lead` bytes, then `rows` rows, then whatever is left of `page` bytes; `at` is the offset of the chunk in its first page. The split chunk holds all bytes outside rows in their order, and then each column from the first row to the last. The first and the last row may be cut: a column then has the bytes that are there. The split chunk is as long as the chunk.

The writer takes the shape from the header of SAS (`sas7bdat`) and Stata (`dta`) files whose rows are at regular places, and from the lines of a chunk in other files. How it finds a shape is no part of the format.

## Table IDs

`dvn show --table-id` gives an ID of a table that is no part of a repository and is stored nowhere. It is defined here because it must never change. An ID is the name of its definition, a colon, and 64 hexadecimal digits. This is the definition `t1`.

The ID covers the names of the columns and the values of all rows. It does not cover the format of the file, its compression, the order of the rows, the order of the columns, the types of the columns, labels or formats of display. Two tables with the same ID are the same table. The same data in two files can have two IDs, where the files write a value differently.

**Columns.** The name of a column is its bytes. If the table has no names, as a sheet or a text without a row of names, the name of a column is its number, counted from 1 and written in decimal. The columns are put in the order of their names as bytes. Columns of one name keep the order that they have in the file.

For delimited text, `t1` looks at the first two physical lines to recognise names. If the second line ends inside a quoted value, the number that would identify the header may be on the third line. In that case `show` can display names where the ID uses column numbers and counts the header as a row. This preserves IDs already recorded in locks.

Some fixed-width IPAC tables also have a valid delimited interpretation. For those files, `--table-id` and locks keep the original delimited `t1` definition, including its header rules. The command identifies that interpretation in a note. If the delimited reader cannot make a table, `t1` uses the IPAC column names and decoded values. A delimited ID cannot establish that two IPAC interpretations agree. For example, interchanging the units and missing-value lines can preserve the delimited rows while changing a value. Use the file ID to check exact contents.

**Values.** A value is the text that `dvn show --json` gives for it, as [the interface](docs/interface.md#values) says, with these rules:

1. A value of delimited text is the characters of its field, without the quotes around a quoted field and with each doubled quote inside as one.
2. A missing value and an empty text are both no value.
3. In a column whose type is `number`, a number of 32 bits is first written as the shortest decimal number that names the same number of 64 bits. So the number that is shown as `0.1` is `0.10000000149011612`.
4. In a column whose type is `number`, a value that is a decimal number is written in one form: a minus sign if it is below zero, its digits, and a point with digits if it has a fraction. It has no plus sign, no exponent, no zeros that could be left out, a `0` before a point that would stand first, and zero is `0` without a sign. A value that is no such number, such as `NaN`, `inf` or the special missing value `.a`, stays as it is. So does a number whose last digit is more than 4096 places from the point.
5. A text file and a workbook have no types, so rule 3 and rule 4 do not apply to them: `6.0` and `6` are two values there.
6. Bytes that are not UTF-8 are the bytes themselves, not their base64.

A table with a value that dvn does not read has no ID.

**A row.** The hash of a row is BLAKE3 in its mode for deriving keys with the context `dvn table ID t1: a row`. Its input is, for each column in the order above: the length of the name as u64, the name, and then either the byte 0 for no value, or the byte 1, the length of the value as u64 and the value. From this hash 2048 bytes of output are taken and read as 256 numbers of 64 bits.

**The table.** The 256 numbers of all rows are added, each place by itself and modulo 2^64. A sum does not depend on the order of the rows, and a row that is there twice is added twice. Fewer than 2^64 rows cannot add up to a multiple of 2^64 of one row, so equal rows never cancel. The ID is BLAKE3 with the context `dvn table ID t1: a table` over: the number of rows as u64; the byte 1 if the columns have names, else 0; the number of columns as u64; for each column in the order above the length of its name as u64 and the name; and the 256 sums as u64.

All integers are little-endian. Finding two tables with one ID means finding rows whose hashes add up to the same sums, which is the problem that LtHash rests on, here with 256 numbers of 64 bits.

## State and transaction files

HEAD contains exactly the hexadecimal S ID with no newline. States and commits use their IDs as filenames. Trees and files share the manifests directory. Commit writes page and file records under `tmp-*` names, syncs them, and only then renames them, so a record with its final name is complete. Objects can exist on disk before HEAD references them. Once HEAD is durable, a writer deletes all state records except the current one and its predecessor. The active state's pack list controls lookup.

The file named `lock` stays in the repository. An OS lock on the old file does not protect a replacement. Before installing working files or publishing HEAD, verify the proposed S record against its ID. Sync the states directory even when the record already existed. A previous writer may have stopped after renaming it.

At most one of `transactions/active`, `transactions/refs` and `transactions/sweep` may exist. Install the record without replacing an existing one. Before installation, publication and cleanup, require the expected record bytes or the absence of all three records for an operation without one. Check that the lock path still names the held file and HEAD still names the expected state. After publication the expected state is the new one. Check the record again before removing it.

Before deleting unused objects, `gc` writes and syncs `transactions/sweep`. It contains the process ID, Unix time in nanoseconds and a process-local counter as three nonempty decimal numbers joined by hyphens, with no newline. The collector checks this value before each removal. A new opener under the writer lock validates and removes the marker. It never resumes a deletion list. A later `gc` must work out what is still unused.

On a fetch or push with tag updates, dvn publishes a framed R record at `transactions/refs` before replacing `HEAD`. Under the writer lock, the old state discards the plan and the intended state completes it. A reader that finds a plan takes the writer lock before recovery. Each loose tag is installed by rename, after checking the name, old value and target. An already installed tag is accepted. Check the plan’s file identity and the expected old tag again before each installation. A later deletion can retire the plan and remove a tag without moving HEAD. The tag listing is refreshed before removing the plan. A static web server does not take that lock and can see an older list during the update.

`ORIG_HEAD` is an optional local file containing the 64 hexadecimal digits of the tip before a reset, merge or rebase. It is written after the state change on a best-effort basis. It does not keep an object alive.

A journal in `transactions/active` references an exclusively created transaction directory. For zero-based change N, `new-N` holds the fully decoded target and `old-N` holds the renamed original. Their presence and expected content identify progress between renames. The W and A journals append a u8 location flag to each J entry.

- Zero selects the central transaction directory.
- One places that entry's stage directory in the target's parent, named `.dvn-<transaction directory name>-N`, on a separate Unix mount. Older writers used this value.
- Two selects the same external location and appends the device number and inode as two little-endian u64 fields. They identify the highest directory within the working tree on the target device, walking up from the target's parent until the device changes. Older readers reject this flag before rollback.

If the external stage exists, inspect it even if remounting changed the device number. If the stage is missing, stop with the journal intact unless its parent is gone too and the nearest surviving ancestor leads to the recorded device and inode. An older journal with flag one cannot establish that match.

Even on a matching mount, a renamed directory can hide a backup. During rollback, before retiring the journal, require each such missing original to match the same path in the published commit or the index. Verify the stored contents of those files. If either check fails, keep the journal for a retry.

The durable journal precedes reconstruction and all working file moves.
For a checkout adding a working file, use A even when all location
flags are zero. After all `new-N` files are durable, create and sync
an empty `prepared` file in the transaction directory and sync that
directory before the first move. Keep the marker throughout installation
and until every rollback move is complete or the new HEAD is published.
Older readers reject A before attempting rollback.
Completed checkouts need no new repository format.

For a checkout with originals to move, create and sync an empty
`next-0` file in the central transaction directory before publishing
the journal. At change N, rename the marker to `next-(N+1)` and sync
the directory, then recheck the original immediately before moving it.
If that check fails, restore and sync the previous marker before
reporting the error. Check each staged target against its file ID
immediately before installing it. Additions use the separate
preparation rule above.

During rollback, move the marker back to `next-N` after returning the
original or verifying that it is already in place. Sync both sides
of a possible rename first. A retry must leave later edits to this
path alone. Keep the marker until removal of the active journal is
durable.

Old HEAD rolls back changes in reverse order. For an addition, only
an A journal with `prepared` permits a missing `new-N` to indicate
installation. A marker must be an empty regular file. Reject links,
directories and nonempty markers before moving any working files.
Leave ambiguous additions in place as local changes.
J and W writers could stop before staging, with no evidence left
to distinguish this from installation. Some development builds left
an empty `preparing` marker during staging. Remove it during cleanup.
For a replacement, the backup proves installation began. Before
rolling back the first replacement or installed addition, create
and sync an empty `withdrawing` file in the central transaction
directory and sync that directory. Reuse this marker on retries.
It never authorizes withdrawing an addition. To withdraw an installed
file, its contents must match the target. Move it back to `new-N` so
recovery can resume without withdrawing a later edit.

After completing all rollback moves with `withdrawing` present, remove
`prepared` from an A transaction and sync the directory before asking
the user to move any changed `new-N` aside. The missing `new-N` then
cannot cause a retry to withdraw a newly created working file.
Keep `withdrawing` until the journal is retired.
With `withdrawing` present, check every remaining `new-N` against
its target ID before retiring the journal, even after returning all
originals. A writer may have edited a file through an open handle.
On mismatch keep the file and journal for a retry. Without this
marker, an interrupted staging write can leave an incomplete target.
An existing `old-N` must match the recorded original. Check its ID
before withdrawing a working file and again immediately before
restoring the backup. Restore it only to an empty path.
If a working file blocks that move, preserve
both files and report the conflict. With no backup, leave an existing
original alone. Without a backup, `next-K` means files at positions
K and later have no outstanding original to restore. Preserve any
edits there. For an earlier missing original, reconstruct it only if
the recorded file ID matches the same path in HEAD or the index.
Write it to `rebuilding` in the staging directory, sync it, install it
exclusively as `old-N` and verify its ID like any other backup. A retry
can discard a partial `rebuilding` file. If the original cannot be
accounted for, keep the journal. Older journals have no progress
marker. When both the original and its backup are missing, these
journals cannot establish that checkout ever moved the file.

New HEAD completes cleanup, whatever the working files hold by then.
Keep staged files until removal of the active journal is durable.
Published commit, file and chunk IDs remain addressable through the
tip's parent chain.

## Tags, seen files and the lock

A repository may have four things that earlier versions of dvn pass over. None of them is needed to read the history.

A fourth is different. `forgotten` is a G record with the F IDs whose content was taken out on purpose. Trees still name these IDs, and their F records stay, so the size is known. Their pages are gone, and so is every chunk that no other file is made of. A chunk that was stored as a difference from such a chunk stands alone since. An ID that the tree of the last commit names is not forgotten, whatever the list says: the commit holds it again. A reader that does not know the list finds these versions damaged, and reads all others.

- `tags/NAME` contains exactly the hexadecimal C ID of a commit. A tag keeps its commit and those before it in the history, as a branch does. The name has 1 to 100 of the characters `A-Z a-z 0-9 . _ -`.
- `info/tags` lists the tags for a reader that cannot list a folder, which is every reader [over HTTPS](docs/protocol.md#over-https-the-files-themselves). It is text with one line for each tag, in the byte order of the names: the 64 hexadecimal digits of the C ID in lower case, one space, the name, and a line feed. Two tags `first` and `v2` of one commit give exactly

  ```
  7d4a5d238150f08c491e44c2972b52a03f025db2dd386b430228b63432419a70 first
  7d4a5d238150f08c491e44c2972b52a03f025db2dd386b430228b63432419a70 v2
  ```

  dvn makes the file agree with `tags/` after every change of a tag and every new state, by writing a new file and renaming it over the old one, and only if the bytes differ. A repository without tags has no such file. `tags/` is what counts in the repository itself: the list is for others, and `dvn update-server-info` writes it where an earlier version changed a tag. A reader over HTTPS takes a missing list as no tags, and refuses a list with any line that is not as above or not in order.
- `commit-graphs/commit-graph-chain` lists the optional local graph layers, oldest first. Each line is a 64-digit lowercase H ID followed by a line feed. The corresponding `graph-<ID>.graph` is in the same directory. A writer publishes the new layer before replacing the list. Following Git's split graph, the new layer absorbs the previous one while the previous layer has at most twice as many commits as the new one. A writer updating an older entry rewrites that layer and those above it.
- The generation of a root is one. A child takes one more than the greatest generation of its parents. Zero is unknown. The walk uses these values for priority and checks parent links to establish ancestry. Version 2 omits the generation field. Readers can derive the levels from those records when upgrading a layer.
- `clone` and `fetch` index the commits they receive. `gc` fills gaps while checking the original records and retires old layers before pruning commits. A long `log` can fill gaps as well. The graph stays local and may be incomplete. A log checks the file type, length and modification time of the original and verifies the saved record against the requested commit ID. If an entry is absent or fails these checks, the log reads the original. `fsck` and commands that change history always use the original commits.
- Each changed-path Bloom filter uses [Git's version 2 encoding](https://git-scm.com/docs/gitformat-commit-graph). Keys are the UTF-8 paths added, removed or modified since the first parent, including each containing directory once. A root compares against an empty tree. Seven probes and ten bits per key are used, rounded up to a byte. The single byte `00` means no changes and `ff` means more than 512 keys. Zero bytes means no filter. A definite miss for every selected path can skip a tree comparison. A possible match still requires the comparison.
- `seen` is an E record. It says what working files held when they were last read, if that is not what the last commit holds, and spares reading them again. Its second list has the files of the lock that the working files last followed, by which dvn notices that Git changed the lock since. If the record is damaged or missing, nothing is known about the files, and the last commit stands for the second list.
- `dvn.lock` lies in the working folder. It is TOML with `version = 1` and one table for each path, in the order of the paths, with the F ID as `id` and the length as `bytes`. A path `version` is written `./version`. F IDs of the Gear profile are therefore part of what must never change. A lock that keeps the IDs of tables has `version = 2` and after it the line `tables = "t1"`, which names the definition of [table IDs](#table-ids). A table of a path may then have `table`, the ID of the table in that content; it has none if the content holds no table that dvn reads, or if nobody with the content has written the lock since. A path `tables` is written `./tables` there. Nothing else differs from version 1, and a version 1 lock has no line `tables`. dvn 0.4.0 and before refuse a lock of version 2.

Since 0.8, either version can have a comment `# dvn commit ` followed by the full 64 hexadecimal digits of a C or M ID after the header. It identifies the history when the named commit has exactly this tree. An older reader ignores the comment. A lock without it still identifies the same files. A Git merge can produce a lock without a commit comment. Its data commit uses the merged tree, the data parents in Git order with repeated IDs omitted, the Git author time, message, author and email, and the Git merge ID as `code`. It uses the existing M record for multiple parents.
