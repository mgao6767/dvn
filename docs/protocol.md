# The protocol between two machines, version 1

This is how two dvn programs exchange commits when the repositories are on two
machines. It is a promise in the same way as [FORMAT.md](../FORMAT.md): a program of
any later version still speaks version 1. The test `the_messages_are_pinned` holds one
of each message byte for byte, in `dvn-core/tests/fixtures/protocol-v1.hex`, and
`the_messages_over_http_are_pinned` holds the two that only HTTP has, in
`protocol-v1-http.hex` beside it.

Nothing here stores anything new. What travels are the records that both repositories
hold in the same bytes under the same IDs, as FORMAT.md describes them.

## The files of a Git commit

A client following `dvn.lock` uses the same branches and records. Git supplies
the branch name and the lock identifies the data commit. A push to a bare
repository sends the commits reachable from that tip, following every parent.
The fast-forward check is the same as for any other branch. Over SSH and
HTTP the sender limits requests to this history and its trees, files and
chunks. The lock itself travels with Git.

A fetch brings the remote branches into the remote-tracking names. When a
commit named by the lock is among them, the client checks its tree and file
sizes against the lock before publishing the names and packs together.
Fetching moves no local branch and replaces no working file.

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
| `o` | 0 to read, 1 to push (one byte). For repair send 0 followed by 1 | open the repository at `PATH` |

To push, the server takes the lock of the repository, and waits up to 30 seconds for
it. `dvn upload-pack` answers 1 with `e`, named `read-only`. The server answers with `i`, or with `e` and ends.

| kind | body |
|---|---|
| `i` | profile (1 fixed, 2 gear), compact (0 or 1), bare (0 or 1), follows Git (0 or 1); the number of capabilities in 4 bytes and each as a text; 1 and the branch that `HEAD` names as a text, or 0; the number of branches in 4 bytes and for each its name as a text and its ID; the same for the tags |
| `e` | the exit code in 4 bytes; the name of the error and its message as texts; the number of next steps in 4 bytes and for each its purpose and its command as texts |

Version 1 readers skip unknown capabilities and trailing bytes in `o` and `i`.
When `HEAD` is detached, `i` carries the capability `detached=ID` with the
64 hexadecimal digits of the commit. It must occur at most once, with no
branch selected. For an older server that sends neither a branch nor this
capability, clone needs an explicit `--branch`.

For repair the client needs only the profile and compression setting.
The server returns those in `i` with other fields zero or empty. This lets
a client recover chunks even when the server cannot read its tags.

`e` may come in place of any answer, from either side. The connection ends after it.
If the server cannot read a tag, it sends `e` in place of `i`. A client must
be able to distinguish a missing name from an unreadable one.

## Asking for records

On a fetch the client compares the advertised branches with its remote-tracking
names. It asks for history only from new or changed tips. If all tips match, the
advertisement alone is enough. The client still uses the full branch list to
follow tags, check `dvn.lock` and prune deleted branches when asked.

Either side can ask for records. The client asks on a fetch and the server on a push.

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

A `g` has no file bytes to compare. It belongs only in the answer to
an `f` that names those files. The receiver uses it once the answer
is complete. In an HTTP push it must answer the exact question the
server asks under lock. Two answers to the same question must agree
about which files were forgotten.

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

If the branch and all requested tags already match the advertisement `i`,
the client can end with `x`. Otherwise it sends `p`. From then on the server asks and the client answers,
with the same `h`, `t`, `f` and `k`, until the server sends `w` or `e`.

| kind | body |
|---|---|
| `p` | the branch as a text; 1 and the ID of the commit that it is to name, or 0 to remove the branch; force (0 or 1); the number of tags in 4 bytes and for each its name as a text and its ID |
| `w` | five numbers of 8 bytes: commits, chunks and stored bytes that were copied, files whose content the server has now forgotten too, and files whose content stayed out because it was forgotten there; the number of tags that were written in 4 bytes and each as a text |

The server decides. It refuses, with `e`, a branch that its working files are on, a
push that would drop commits without force, a tag that it has at another commit
without force, and a repository that follows Git. It moves the branch only after all
that the commit needs is stored and read back. When a request also changes tags,
the receiver records the changes before moving the branch. If the connection
breaks before `w`, reopening the repository discards the plan for the old state
or completes the tags for the new one. The client can retry the same push.
Each branch sent by `push --all` is a separate request.

## Over HTTPS: the files themselves

A repository can also be read where a web server gives out its files, as Git reads over
its "dumb" HTTP transport. No dvn runs there and none of the messages above is sent:
the client asks for the files that [FORMAT.md](../FORMAT.md) describes, by their names,
with `GET`. That works for clone, fetch and pull. Nothing is ever sent to such a server
but the requests, so a push answers `read-only`.

A client first asks whether a dvn answers at the address, with the one request that
the next part describes. If none does, it reads the files as follows.

The address is `https://HOST[:PORT]/PATH`, or `http://` and the same. It names the
folder of a bare repository, or a working folder, whose repository is in `.dvn` below
it: the client asks for `PATH/FORMAT`, and if that is not there for `PATH/.dvn/FORMAT`.
A 403 for the first `FORMAT` also permits the second probe. Once the repository
is found, only 404 and 410 count as missing. Denied access to `info/tags` or
`forgotten` stops the transfer. A proxy authentication error (407) stops
even the first probe. An address with a login, `?` or
`#` is refused before anything is asked.

What the client asks for, below that folder:

| File | When |
|---|---|
| `FORMAT` | first. The header says the profile and the storage, as for any remote |
| `HEAD`, then `states/ID` | the state that the 64 digits in `HEAD` name, for the branches. If the state is gone because the repository moved on between the two, both are asked for again |
| `info/tags` | the tags. Missing means none. Repair skips this file |
| `forgotten` | the list of what was forgotten there. Missing means nothing |
| `commits/ID` | each commit that is not here, from the tips back to one that is |
| `manifests/ID` | trees, file records and pages, level by level, each only if it is not here |
| `packs/ID.idx` | the index of a pack that the state names, starting with the newest, until every chunk that is wanted was found |
| `packs/ID.pack` | with `Range: bytes=FROM-TO`, the records of the chunks that are wanted and of those that they are stored as a difference from, if those are not here |

If a tag becomes unreadable, automatic updates leave the previous `info/tags`
in place. A static server can therefore serve an older list. Run
`dvn update-server-info` before publishing to check that every tag can be read
and to refresh the list.

Records that lie closer than 64 KiB in a pack are asked for as one range, and one
request has one range. A server that answers a range with the whole file (200 and not
206) is asked once more for all of it, which then goes to a file, and the records are
read from there. An answer 206 has to say `Content-Range: bytes FROM-TO/...` with the
numbers that were asked for. Its body must contain exactly that range. If
the server supplies the total length, it must match the pack length from
the index. A 206 without a range request fails the transfer.

Nothing that arrives is believed, as with a second dvn. A record is filed only if its
frame is whole and its ID is the one in its name. An index is checked as the index of
a pack in the repository is, against its digest and the ID of its pack. The records of
chunks are gathered in a pack in `tmp`, and the chunks go from there into the
repository as from any remote: each is read back and compared with its ID before the
state names it. A file is damage (exit code 4) if its bytes are not what its name
says, and `remote-failed` (5) if it is missing though the repository named it.

The client follows redirects, uses the proxy that the environment names (`https_proxy`
and the like) and the certificates that the system trusts. It sends no cookie and no header about
the user, and a login only to a server that asks for one with 401, as the next part
describes. A request that fails by its connection, or with
429 or a 5xx, is made up to three times. Up to 8 requests run at a time, fewer with a
lower `--threads`.

The server needs nothing but to give those files out unchanged, which every web server
and every store of objects with a web address does. Ranges make a fetch small. The
state is the one file that makes a new history visible, so a copy to the server that
puts `HEAD` there last is whole at every moment for those who read.

## Over HTTPS: a program that the web server starts

A web server can do more than give files out: it can start a dvn for one request, as
it starts `git http-backend` for Git. Then a push works over HTTPS too, and whoever
runs the server decides with the logins of the web server who may read and who may
push. This is what Git calls its smart HTTP, and dvn follows it step by step.

`dvn http-backend` is that program. It is a CGI program: the web server starts it for
one request, gives it the request in environment variables and on its input, and sends
on what it writes. It ends with the request. Nothing of dvn runs between two requests,
no port is opened by dvn, and nothing is kept in memory from one request to the next.

| Variable | What |
|---|---|
| `DVN_PROJECT_ROOT` | the folder below which the repositories are. Nothing outside it is reached |
| `PATH_INFO` | `/REPOSITORY/info/refs`, `/REPOSITORY/dvn-upload-pack` or `/REPOSITORY/dvn-receive-pack` |
| `REQUEST_METHOD` | `GET` for the first, `POST` for the other two |
| `QUERY_STRING` | for the first: `service=dvn-upload-pack` (optionally with `&repair=1`) or `service=dvn-receive-pack` |
| `CONTENT_TYPE`, `CONTENT_LENGTH` | of a `POST`. The length has to be there |
| `REMOTE_USER` | the login that the web server has checked, if it checked one |
| `DVN_HTTP_RECEIVE` | `1` lets everyone push who gets this far, for a server that checks in another way |

`REPOSITORY` is the path of a bare repository below the root, or of a working folder
with its `.dvn`. Each part of it is a name: an empty part, a part that starts with a
dot, and a part with `\` or `:` are refused, so no request leaves the root. Whoever may
read the address may fetch. A push is taken only if `REMOTE_USER` is set, which is the
rule of `git http-backend`, or if `DVN_HTTP_RECEIVE` is `1`.

What is wrong with the request itself is an answer of HTTP with one line of text, and with the header `Dvn-Backend: 1`, by which a client tells a dvn that finds no repository from a web server that has no dvn:

| Status | When |
|---|---|
| 400 | a `GET` without a service that dvn has |
| 403 | a push without a login that the web server checked |
| 404 | no repository at that path, or a path that is none |
| 405 | another method than the address takes |
| 411 | a `POST` without a length |
| 413 | a request of more than 1 GiB |
| 415 | another content type than the one below |
| 500 | `DVN_PROJECT_ROOT` is not set |

Everything else is an answer 200 whose body is messages, and what goes wrong then is
the message `e`, as over ssh.

### The requests

| Request | Content type of the request | of the answer |
|---|---|---|
| `GET REPOSITORY/info/refs?service=dvn-upload-pack` | | `application/x-dvn-upload-pack-advertisement` |
| `GET REPOSITORY/info/refs?service=dvn-upload-pack&repair=1` | | The same type, with the repair reply described for `i` |
| `GET REPOSITORY/info/refs?service=dvn-receive-pack` | | `application/x-dvn-receive-pack-advertisement` |
| `POST REPOSITORY/dvn-upload-pack` | `application/x-dvn-upload-pack-request` | `application/x-dvn-upload-pack-result` |
| `POST REPOSITORY/dvn-receive-pack` | `application/x-dvn-receive-pack-request` | `application/x-dvn-receive-pack-result` |

Every body starts with the six bytes `DVNP1\n`, and messages follow, the same as over
ssh. There is no `o` and no `x`: the address says what a request is for, and a request
ends where its body ends. For a push the receiver checks that the body reaches
`CONTENT_LENGTH` before publishing names or accepting a batch of chunks.
An early end between complete messages still fails the request.

The answer to `GET` is `i`. A client asks this first. An answer 200 with that content
type and those six bytes says that a dvn answers here, and everything else that the
client reads the files instead, as the part before this one describes. Then it cannot push:
the error is `read-only`.

A request stands for itself. The server opens the repository, answers, and ends, and
the next request may reach another process on another machine that has the same
files. So two things differ from ssh, where one program stays for the whole exchange.

### Fetch and clone

The body of `POST REPOSITORY/dvn-upload-pack` is questions, `h`, `t`, `f` and `k`, and the answer
has the answer to each in their order, as over ssh. The server only reads.

Chunks take two requests, because the two sides cannot talk in the middle of one:

1. `k` alone, as the last message. The answer is `q`.
2. The same `k` again, followed by `D`. The answer is `c` for each chunk, and `.`.

| kind | body |
|---|---|
| `D` | for each chunk of `q` that the client has: its ID, and one byte, how deep it is in the store of the client |

`D` names its chunks, where `d` goes by the order of `q`: the repository may have
changed between the two requests. A chunk that `D` does not name counts as not there.

### Push

If the advertised branch and all requested tags already match, the client
can stop after `GET REPOSITORY/info/refs?service=dvn-receive-pack`. Otherwise
it sends requests to `POST REPOSITORY/dvn-receive-pack`. The first message
identifies one of three requests.

**The push itself** starts with `P`. After it come the questions that the server asked
in its earlier answers, each exactly as it was asked and each followed by its answer:
`h`, `t` or `f`, then `r` and `g` as over ssh, then `.`. The first request has `P` alone.

| kind | body |
|---|---|
| `P` | the body of `p` followed by the advertised branch value, or the extended form below for forced tag updates |

An advertised value is 1 and the 32-byte commit ID from `i`, or 0
if the name was absent. For a forced push that sends tags, write 2
after the body of `p`, then the advertised branch value, then one
advertised value per tag in the order in `p`. Match advertised tag
names without regard to ASCII case. Repeat the original values in
every request, including retries.

A 0.9.0 receiver rejects 2 as an invalid branch flag (`remote-failed`).
This prevents it from ignoring the expected tag values. When a 0.9.0
sender provides only a branch value, the updated receiver treats
each requested tag as previously absent. It can create tags and
recognise completed updates, but refuses to replace an existing tag
at a different commit (`remote-changed`). Use updated peers at both
ends for forced tag replacement over HTTP. Ordinary tag creation
with `push --tags` still uses the original form.

The server reads the entire declared request before taking the repository lock.
Even if the last message is complete, an early EOF fails the push. The server
waits up to 30 seconds for the lock and does what it does for `p`.
Where it would ask over ssh, it looks for the question among those
of the request. If it is there, it goes on with the answer. If not, its answer to the
request is that question, and all others of the same kind that it can tell it lacks,
and the request ends without anything having a name. The client adds the answers and
sends the request again. So the answer to a push request is one of:

- `h`, `t` or `f`, one or more of one kind: records that the server needs.
- `k`, one or more: chunks that the server needs. They go in requests of their own,
  below, and then the same push request is sent again.
- `w`: the branch was moved and the tags were written, all in this one request and
  under the lock.
- `e`.

Nothing is held between two requests, also no lock. So the request that moves the
branch decides everything again from what the repository is at that moment: what it
lacks, whether the branch only moves forward, whether a tag is free.
Every push checks the branch against the advertised value, including
absence. A forced tag update checks each requested tag the same way.
A name already at the requested value allows a retry after a lost
reply. Any other mismatch returns `e` with `remote-changed` and
publishes none of the requested references.

**Depths** starts with `q`: the chunks that the client would build on. The answer is
`d`, as over ssh. The server only reads.

**Chunks** starts with `c`: any number of them, and `.`. The end of `.` must
coincide with the declared end of the request. The server takes the lock,
checks each record as it does over ssh, reads each chunk back and compares it with its
ID, and names the new pack in the state of the repository. The branches stay where
they are. The answer is `w` with the chunks and the stored bytes that were new, and
zero for the rest. A client sends at most about 64 MiB of chunks in one request, in
the order in which each builds on those before it.

Chunks that arrive and that no commit names yet are in the repository as what a
removed branch leaves: `dvn gc` takes them away, and a push that is run again sends
again only what is not there. A stop before publication leaves branches and
tags unchanged. If the last reply is lost, the update may already have taken
effect. On retry the client reads the current advertisement again. A later
push by someone else can make that retry a non-fast-forward.

### Who may come in

The web server decides, before dvn is started. dvn has no list of users and stores no
password. When an answer is 401, the client asks Git for the login, as Git does for
itself:

```
git credential fill       with protocol=https and host=HOST[:PORT] on its input
git credential approve    after the server took the login
git credential reject     after the server answered 401 to it
```

So the credential helper that keeps the logins for Git keeps them for dvn. The login
goes as `Authorization: Basic`, and only over `https`: over `http` it goes to
`localhost`, `127.0.0.1` and `[::1]` and to no other machine. It is not sent on when
the server redirects to another one. Without Git on the client the error is
`login-required`, and it names the 401. A login that the server refuses is
`login-refused`. Neither prints the login.

## What neither side believes

- Every record is filed under the ID of the bytes that came.
- Every chunk is read back and compared with its ID before its pack has a name.
- A length beyond the limit ends the connection.
- A request over HTTP of more than 1 GiB is not read, and what comes back for one file
  of a web server is not taken beyond the length that the repository gives for it.
- The name of the machine in an address has only letters, digits and `. - _ @`, and
  does not start with `-`, so `ssh` never reads it as an option.
