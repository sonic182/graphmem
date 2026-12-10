---
name: graphmem-memory-compact
description: Compacts a Graphmem (gmem) store by merging many memories on one topic into fewer dense ones, without losing facts that still hold or the graph links that make them recallable. Use only when the user asks to compact or pack memories, for example "compact memories", "pack memories" or "merge duplicate memories", or the equivalent in other languages. Do not use for routine recall or remember during a task; that belongs to graphmem-for-dev.
compatibility: Requires the gmem binary on PATH. Entity and relation writes are temporarily unavailable on this experimental CLI-only branch, so merged memories cannot carry graph links yet.
---

# Compact memories

A maintenance pass. The memory shape and the tool rules are in
`graphmem-for-dev`; load it first and do not restate it.

## Steps

1. List the memories with `gmem list --limit 100`: the current repo plus
   `global`. Repeat with `--offset` advanced by the page size until a page is
   empty. Pass `--scope` for another repo you may write to, and `gmem show <id>`
   for one record's entities and relations.
2. Group by topic. Within a group, find duplicates, overlaps and stale details.
3. Check doubtful facts against the current code or repo. Drop removed
   features and finished progress. Keep decisions that still explain the code.
4. Write each merged memory FIRST with `gmem remember`: the highest
   importance of the group and one `--type` (decision, convention, constraint,
   incident, observation). `gmem show` lists a memory's entities and relations;
   they cannot be re-attached on this branch yet, so note when a merge drops them.
5. THEN `gmem forget` the old ids (`gmem show` first if unsure). Write first so
   a failed merge never loses facts.
6. Keep each memory under the embedding limit: check it with
   `gmem tokens --id <id>` (limit in the output), or `gmem tokens --over-limit`
   at the end. Split a topic rather than exceed the limit.
7. Keep a log of old id -> new id while you work, and show it at the end.

## Scope

Write only in the current repo scope or `global`. Global memories are shared by
every repo: merge only clear duplicates there.

## Finish

Run `gmem health`, then a few `gmem search` checks on key topics to confirm the merged
memories are found. Report the id log and the before/after memory counts.
