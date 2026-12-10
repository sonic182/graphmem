---
name: graphmem-memory-compact
description: Compacts a Graphmem (gmem) store by merging many memories on one topic into fewer dense ones, without losing facts that still hold or the graph links that make them recallable. Use only when the user asks to compact or pack memories, for example "compact memories", "pack memories" or "merge duplicate memories", or the equivalent in other languages. Do not use for routine recall or remember during a task; that belongs to graphmem-for-dev.
compatibility: Requires the gmem binary on PATH.
---

# Compact memories

A maintenance pass. The memory shape and the command rules are in
`graphmem-for-dev`; load it first and do not restate it.

## Steps

1. List the memories with `gmem list --limit 100 --format json`: the current
   repo plus `global`. Repeat with `--offset` set to `next_offset` until it is
   null. Pass `--scope` for another repo you may write to, and
   `gmem show <id> --format json` for one record's entities and relations.
2. Group by topic. Within a group, find duplicates, overlaps and stale details.
3. Check doubtful facts against the current code or repo. Drop removed
   features and finished progress. Keep decisions that still explain the code.
4. Write the merged memory FIRST, so a failed merge never loses facts:
   - Prefer `gmem update <id> --content "<merged text>" --importance <highest of
     the group>` on the group's best memory: its id, entities and relations
     stay.
   - When entities or relations from the other memories must carry over, or the
     type changes, use `gmem remember --json -` with the union of their
     `entities` and `relations` (read them with `gmem show <id> --format json`).
     Use the highest importance of the group and one `memory_type` (decision,
     convention, constraint, incident, observation).
5. THEN `gmem forget <id>` each memory the merge replaced (`gmem show <id>` first
   if unsure). The entities and relations stay in the graph.
6. Keep each memory under the embedding limit: check it with
   `gmem tokens --id <id>` (limit in the output), or `gmem tokens --over-limit`
   at the end. Split a topic rather than exceed the limit.
7. Keep a log of old id -> new id while you work, and show it at the end.

## Scope

Write only in the current repo scope or `global`. Global memories are shared by
every repo: merge only clear duplicates there.

## Finish

Run `gmem health`, then a few
`GRAPHMEM_SOURCE=agent gmem search "<topic>" --limit 5 --format json` checks on
key topics to confirm the merged memories are found. Report the id log and the
before/after memory counts (`gmem stats`).
