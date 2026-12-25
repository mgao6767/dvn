# The protocol between two machines, version 1

This is how two dvn programs exchange commits when the repositories are on two
machines. It is a promise in the same way as [FORMAT.md](../FORMAT.md): a program of
any later version still speaks version 1. The test `the_messages_are_pinned` holds one
of each message byte for byte, in `dvn-core/tests/fixtures/protocol-v1.hex`.

Nothing here stores anything new. What travels are the records that both repositories
hold in the same bytes under the same IDs, as FORMAT.md describes them.

## The connection

The side that runs `dvn fetch`, `dvn pull`, `dvn push` or `dvn clone` is the client. It
has `ssh` start a dvn on the other machine, which is the server for that one command and
ends with it:

```
ssh [-p PORT] HOST dvn upload-pack PATH       to fetch or clone
ssh [-p PORT] HOST dvn receive-pack PATH      to push
```

The two talk over the input and the output of that program. Nothing runs on the other
machine before or after. `ssh` does the encryption and decides who may come in: dvn
opens no port and asks for no password. The environment variable `DVN_SSH_COMMAND` gives another
command than `ssh`, with options, in the words of a shell, and `DVN_SSH` another program alone.
`DVN_REMOTE_DVN` names another program than `dvn` on the other machine.

The two commands have the names and the meaning of Git's `git-upload-pack` and
`git-receive-pack`: the first sends what is asked of it and only reads the repository,
whatever the client asks for afterwards, and the second also takes a push. So whoever
runs the other machine decides who may push before a byte is exchanged, with what `ssh`
already has: a key that `authorized_keys` binds to `command="dvn upload-pack PATH"` can
fetch and cannot push, and a program in that place can read the command that the client
wanted from `SSH_ORIGINAL_COMMAND` and allow it or not.

`PATH` is written so that no shell changes it: letters, digits and `. _ / ~ -` stand
for themselves, and every other byte is `%` and two hexadecimal digits. The server
undoes that. A path that starts with `~/` is below the home folder of the user, and one
that does not start at the root is taken from the folder in which `ssh` arrives.

The output of the server carries messages and nothing else. What goes wrong there is
a message too, and the client prints it as its own error.

## Messages

Each side first sends the six bytes `DVNP1\n`. A side that reads something else ends
the connection: it is not talking to dvn, or to a version without version 1.

Then messages follow. A message is

| bytes | what |
|---|---|
| 1 | the kind, a letter |
| 4 | the length of the body, least significant byte first |
| length | the body |

A body has at most 64 MiB and 4096 bytes. Numbers are written least significant byte
first. A text is its length in 4 bytes and then UTF-8. An ID is 32 bytes.

The client opens:

| kind | body | meaning |
|---|---|---|
| `o` | 1 byte: 0 to read, 1 to push | open the repository at `PATH` |

To push, the server takes the lock of the repository, and waits up to 30 seconds for
it. `dvn upload-pack` answers 1 with `e`, named `read-only`. The server answers with `i`, or with `e` and ends.

| kind | body |
|---|---|
| `i` | profile (1 fixed, 2 gear), compact (0 or 1), bare (0 or 1), follows Git (0 or 1); the number of capabilities in 4 bytes and each as a text; 1 and the branch that `HEAD` names as a text, or 0; the number of branches in 4 bytes and for each its name as a text and its ID; the same for the tags |
| `e` | the exit code in 4 bytes; the name of the error and its message as texts; the number of next steps in 4 bytes and for each its purpose and its command as texts |

Version 1 has no capabilities. A reader passes over the ones that it does not know, and
over bytes that follow what it knows in `o` and `i`. That is how a later version adds
to this one.

`e` may come in place of any answer, from either side. The connection ends after it.

## Asking for records

One side has the commits and the other one wants them. The one that wants them asks,
and gets what it asks for:

| kind | body | answer |
|---|---|---|
| `h` | a number in 4 bytes, that many IDs of commits to start from, then IDs of commits that the asking side has | `r` for each commit that the first ones lead to, not past the second ones; then `.` |
| `t` | IDs of trees | `r` for each; then `.` |
| `f` | for each file its ID and one byte: 1 to get its pages too, 0 for its record alone | `r` for each file and for each list of pages; `g` for a file whose content was forgotten there; then `.` |
| `k` | IDs of chunks, at most 65536 | see below |

| kind | body |
|---|---|
| `r` | the kind of the record in 1 byte (`C`, `M`, `T`, `F`, `L`, `N`) and its payload, without the frame |
| `g` | IDs of files |
| `.` | nothing |

The asking side computes the ID of each record that comes and keeps the record under
that ID. A record that was not asked for is under an ID that nobody looks up, so a
wrong answer is never taken for a right one.

Chunks go in three steps, so that a small change to a large file stays small on the
way:

1. The side that has them answers `k` with `q`: the IDs of the chunks that the records
   of the wanted ones build on, and that are not among them.
2. The asking side answers with `d`: one byte for each of those, how deep that chunk is
   in its own store, or 255 if it is not there.
3. The side that has them sends `c` for each chunk and then `.`. A record goes as it
   is stored if everything that it builds on is on the other side or went before it,
   within the depth that FORMAT.md allows. Otherwise the chunk goes standing alone.

| kind | body |
|---|---|
| `q` | IDs of chunks |
| `d` | one byte for each ID of `q` |
| `c` | the ID of the chunk, its length in 4 bytes, and its record as a pack holds it |

The asking side checks that each record builds only on what it has, appends it to a
new pack, and at the end reads every new chunk back and compares it with its ID. A pack
gets a name in the repository only after that.

## Fetch and clone

After `i`, the client asks with `h`, `t`, `f` and `k` as often as it needs, and ends
with `x` (no body). The server only reads its repository.

## Push

After `i`, the client sends `p`. From then on the server asks and the client answers,
with the same `h`, `t`, `f` and `k`, until the server sends `w` or `e`.

| kind | body |
|---|---|
| `p` | the branch as a text; 1 and the ID of the commit that it is to name, or 0 to remove the branch; force (0 or 1); the number of tags in 4 bytes and for each its name as a text and its ID |
| `w` | five numbers of 8 bytes: commits, chunks and stored bytes that were copied, files whose content the server has now forgotten too, and files whose content stayed out because it was forgotten there; the number of tags that were written in 4 bytes and each as a text |

The server decides. It refuses, with `e`, a branch that its working files are on, a
push that would drop commits without force, a tag that it has at another commit
without force, and a repository that follows Git. It moves the branch only after all
that the commit needs is stored and read back. A connection that breaks before `w`
leaves the repository there as it was, or with the branch moved and everything in
place: the same command again completes it.

## What neither side believes

- Every record is filed under the ID of the bytes that came.
- Every chunk is read back and compared with its ID before its pack has a name.
- A length beyond the limit ends the connection.
- The name of the machine in an address has only letters, digits and `. - _ @`, and
  does not start with `-`, so `ssh` never reads it as an option.
