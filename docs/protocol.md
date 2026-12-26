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

## Over HTTPS: the files themselves

A repository can also be read where a web server gives out its files, as Git reads over
its "dumb" HTTP transport. No dvn runs there and none of the messages above is sent:
the client asks for the files that [FORMAT.md](../FORMAT.md) describes, by their names,
with `GET`. That works for clone, fetch and pull. Nothing is ever sent to such a server
but the requests, so a push answers `read-only`.

The address is `https://HOST[:PORT]/PATH`, or `http://` and the same. It names the
folder of a bare repository, or a working folder, whose repository is in `.dvn` below
it: the client asks for `PATH/FORMAT`, and if that is not there for `PATH/.dvn/FORMAT`.
If neither is there, the address holds no repository. An address with a login, `?` or
`#` is refused before anything is asked.

What the client asks for, below that folder:

| File | When |
|---|---|
| `FORMAT` | first. The header says the profile and the storage, as for any remote |
| `HEAD`, then `states/ID` | the state that the 64 digits in `HEAD` name, for the branches. If the state is gone because the repository moved on between the two, both are asked for again |
| `info/tags` | the tags. Missing means none |
| `forgotten` | the list of what was forgotten there. Missing means nothing |
| `commits/ID` | each commit that is not here, from the tips back to one that is |
| `manifests/ID` | trees, file records and pages, level by level, each only if it is not here |
| `packs/ID.idx` | the index of a pack that the state names, starting with the newest, until every chunk that is wanted was found |
| `packs/ID.pack` | with `Range: bytes=FROM-TO`, the records of the chunks that are wanted and of those that they are stored as a difference from, if those are not here |

Records that lie closer than 64 KiB in a pack are asked for as one range, and one
request has one range. A server that answers a range with the whole file (200 and not
206) is asked once more for all of it, which then goes to a file, and the records are
read from there. An answer 206 has to say `Content-Range: bytes FROM-TO/...` with the
numbers that were asked for.

Nothing that arrives is believed, as with a second dvn. A record is filed only if its
frame is whole and its ID is the one in its name. An index is checked as the index of
a pack in the repository is, against its digest and the ID of its pack. The records of
chunks are gathered in a pack in `tmp`, and the chunks go from there into the
repository as from any remote: each is read back and compared with its ID before the
state names it. A file is damage (exit code 4) if its bytes are not what its name
says, and `remote-failed` (5) if it is missing though the repository named it.

The client follows redirects, uses the proxy that the environment names (`https_proxy`
and the like) and the certificates that the system trusts. It sends no login, no
cookie and no other header about the user: over HTTPS dvn reads only what anyone may
read. An answer 401 or 403 says so. A request that fails by its connection, or with
429 or a 5xx, is made up to three times. Up to 8 requests run at a time, fewer with a
lower `--threads`.

The server needs nothing but to give those files out unchanged, which every web server
and every store of objects with a web address does. Ranges make a fetch small. The
state is the one file that makes a new history visible, so a copy to the server that
puts `HEAD` there last is whole at every moment for those who read.

## What neither side believes

- Every record is filed under the ID of the bytes that came.
- Every chunk is read back and compared with its ID before its pack has a name.
- A length beyond the limit ends the connection.
- The name of the machine in an address has only letters, digits and `. - _ @`, and
  does not start with `-`, so `ssh` never reads it as an option.
