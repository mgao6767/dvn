# Review for dvn 0.10

**30 December 2026.** Reviewed `v0.9.0` (`2af7340`) through `6d4f6e8`.
Only documentation changed after the tag. The
[previous review](review-2026-12-30.md) explains how a user could
receive a correct file but lose the steps that produced it.

## What would change the release decision

Stop for a reproducible loss of a working file, staged change or
reachable commit, an export that differs from its ID, or a misleading
account of who changed a value. Keep a small reproduction and test
recovery before measuring speed. An older publication with missing
parents needs a way to protect the surviving copies. Rewriting a
shared ID would invalidate existing citations.

## Where the checks fall short

| Area | Evidence at 0.9.0 | Decision for 0.10 |
| --- | --- | --- |
| Upgrades | [Publication and installation](https://github.com/mgao6767/dvn/actions/runs/52645117243) succeeded. The mixed-version Git exercise used the Windows wheel and ran by hand. [Package smoke tests](../../scripts/package.py) start with a new repository. | Run the old publishers and the candidate together. A valid current repository alone cannot prove that the upgrade preserved older saves. |
| Git merges | The [engine test](../../dvn-core/src/history/tests.rs) constructs a merge with a new value. The [independent reader check](../../scripts/check-key-history.py) takes one Git parent's lock unchanged. | Test a separate data save during resolution. Check its ID, author, value and parents in another clone. |
| Recovery | [Overlap tests](repository.md#read-or-write-while-a-restore-is-in-progress) passed on NTFS, ext4, tmpfs and APFS. Old journals can leave additions whose ownership is uncertain. | Preserve the conservative recovery rule. Test old journals separately from normal upgrades. A packaged binary cannot simulate every crash. |
| Storage and commands | [Format 1](../../FORMAT.md) pins exact bytes. [Contract tests](../../dvn-cli/tests/contract/mod.rs) cover the CLI. Row interpretation can change without changing a file ID. | Keep existing fixtures and IDs. Test graphs, exit status and bytes before and after collection. Keep experimental table IDs separate from guarantees about file recovery. |
| Transfers and cost | [Bounded staging](repository.md#keep-small-incoming-file-records-in-memory) saved temporary files. At 32 MiB the HTTP request now spills sooner. [Full commits](repository.md#reuse-the-file-length-when-scheduling-a-scan) improved on NTFS, with mixed results on ext4. | Measure request sizes near the spill boundary and separate metadata sync time from scanning. Preserve ID checks and durable write order. |

## How to tell the two histories apart

The writer saves three versions during a conflict, including a
correction that is withdrawn. In 0.8.0 the published merge can point
to the two original Git sides. The extra saves may survive only in
the writer's clone. A local tag protects them there. A recipient
must still see the original published graph. In the 0.9.0 case the
published graph includes all three saves. A fresh clone must export
them by their original IDs. Test both outcomes against known bytes
even when the final working files are identical.

For row attribution, the [history walk](../../dvn-core/src/history/simplify.rs)
follows a parent when its selected value matches. A merge that
itself introduces a new value is visible. If a resolver saved that
value in a data commit before recording the Git merge, the resolver's
save should get credit exactly once. A row move alone should never
receive credit.

## Before considering 1.0

Keep 1.0 unscheduled. Review supported upgrade paths, recovery after
interrupted writes, behaviour on each supported filesystem, and the
[CLI](../interface.md), [Git](../git.md) and [transfer](../protocol.md)
contracts separately. Record unsupported cases, outstanding defects
and evidence from real co-author workflows. The release checks give
repeatable examples. They cannot establish safety for every repository
or a folder copied concurrently by a sync service.

Track results and the next decisions in the [roadmap](../../ROADMAP.md).
