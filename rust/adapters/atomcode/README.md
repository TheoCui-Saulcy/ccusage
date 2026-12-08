# ccusage-adapter-atomcode

The AtomCode adapter: it turns the local session logs that AtomCode writes into the usage
entries the reports render.

## Data source

```text
${ATOMCODE_HOME:-~/.atomcode}/sessions/<project-hash>/<session-id>.events
${ATOMCODE_HOME:-~/.atomcode}/sessions/<project-hash>/<session-id>.jsonl
${ATOMCODE_HOME:-~/.atomcode}/sessions/<session-id>.jsonl
```

`ATOMCODE_HOME` replaces the default root; missing roots are skipped. AtomCode buckets its
session logs by a per-project hash, so every bucket is walked. Alongside the logs sit sidecar
files that carry no usage (`.meta`, `.lease`, `.snapshot`, `.ui.json`, `.index`, `.rewind`,
`.artifacts/`, todo and image sidecars); only `.events` and `.jsonl` files are read. The
reserved `sessions/harness/` coordination directory holds lock files (never matching) and,
from older harness builds, orphaned journals that are still read as usage.

A bucket's `.jsonl` file is either a harness-era event journal or a legacy per-turn
transcript; the first record decides which shape the file has. Files written before session
headers existed start directly with an event record.

## Record shape

The first line of an event journal is a session header. Later lines are event records:

```json
{"header":{"created_at":1785015039278,"cwd":"/home/u/proj","id":"sid-1","inherited":0,"version":15}}
{"at":1785015040003,"event":{"kind":"request_header","model":"glm5.3-flash-pro","reason":"series","round":1,"turn":1},"seq":4}
{"at":1785015041000,"event":{"kind":"usage","round":1,"turn":1,"usage":{"cached":800,"completion":300,"prompt":1200}},"seq":5}
```

The adapter reads these event kinds:

- `request_header` opens one model request and carries the `model` it requested. It is
  present even when the request fails, so a failed round leaves no usage to count.
- `usage` carries one round's settled `TokenUsage`: `prompt`, `completion` and `cached`.
  The atomcode meter folds multiple provider usage events per round field-wise before
  committing, so a journal holds one `usage` event per round.

`assistant_message.meta.tokens` mirrors the same `usage` event and is never counted. Event
`at` is epoch milliseconds and falls back to the header `created_at`; a record with neither
is skipped with an invalid-timestamp diagnostic. `seq` has gaps because transient events are
never written, so it is used only for ordering and deduplication within a file.

The legacy transcript holds one `TurnRecord` per line:

```json
{"v":1,"started_at":1785015030000,"ts":1785015036448,"session_id":"sid-9","turn_id":1,"undone":false,"usage":{"prompt":1200,"completion":300,"cached":800}}
```

Its `usage` uses the same counters. The transcript records no model, so its entries are
reported as `unknown`.

## Token and cost mapping

AtomCode reports `prompt` as the whole request context and `cached` as the cached part of
that same prompt, so the uncached input is `prompt - cached`; `completion` is the output.
There is no cache-creation, reasoning-token, total or cost field anywhere in the session
logs.

AtomCode logs no provider, so the logged model is the only pricing candidate and resolves
through aliases as a fuzzy match. A request without a model is reported as `unknown`.
`auto` and `calculate` price the tokens from the shared pricing map; `display` reports zero
cost. When no candidate has pricing, the entry stays visible with the resolved model in the
missing-pricing warning.

## Accounting rules

- A fork copies its parent's whole log under a new identity. `header.parent` names the
  source and `header.inherited` counts the copied event records; the adapter skips that many
  leading event records, including ones the parser never selects, so a fork's own usage is
  counted only after the whole copied head.
- Resume appends to the same log, so no new file appears. Compaction and context retention
  change only the projection; the dropped events stay in the log and remain counted.
- Rewound and interrupted turns keep their `usage` events in the log, so a raw sum includes
  them; the legacy transcript's `undone` flag is reserved and v1 records always write it
  `false`.
- Entries are deduplicated by session ID and `seq` for journal records; transcript records
  fall back to the full timestamp, model and token tuple. Conflicting copies are ranked by
  billable token total, then by output tokens, then by their recorded fields to keep
  selection deterministic.
- Session rows use the session ID from the log header or the file name. The project path is
  the header `cwd`, or `AtomCode` when absent.

## Testing

```text
cargo test -p ccusage-adapter-atomcode
```

The fixture tests cover route tracking, the prompt/cached mapping, fork inheritance,
headerless journals, blank lines, legacy transcripts, undated and zero-usage records,
diagnostics, deduplication and the focused report snapshots.

## Build layer

Built in the `adapters` Crane artifact layer.
