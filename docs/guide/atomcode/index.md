# AtomCode Data Source (Experimental)

> AtomCode support is experimental. Expect changes while ccusage and [AtomCode](https://gitcode.com/atomgit_atomcode/atomcode) continue to evolve.

ccusage reads the local session logs that AtomCode (`atomcode`) writes. It supports the standard daily, weekly, monthly, and session reports.

## Usage

```bash
# Daily, weekly, and monthly usage
ccusage atomcode daily
ccusage atomcode weekly
ccusage atomcode monthly

# Usage grouped by AtomCode session
ccusage atomcode session
```

Use `ccusage daily`, `ccusage weekly`, `ccusage monthly`, or `ccusage session` to include detected AtomCode data in a unified report.

## Data Locations

By default, ccusage reads session logs from:

```text
~/.atomcode/sessions/<project-hash>/<session-id>.events
~/.atomcode/sessions/<project-hash>/<session-id>.jsonl
```

AtomCode buckets its session logs by a per-project hash. A `<session-id>.events` file is the current event journal; a `.jsonl` file is either an event journal from an older harness build or a per-turn transcript from the earliest releases. ccusage reads both shapes, so sessions from every AtomCode era count. The sidecar files beside the logs (`.meta`, `.lease`, `.snapshot`, `.ui.json`, and friends) carry no usage and are ignored.

A per-turn transcript records no model, so its entries are reported as `unknown`.

## Custom Data Root

Set `ATOMCODE_HOME` to one directory. Setting it replaces the default `~/.atomcode` location. The directory must contain a `sessions/` directory; a directory that does not exist is skipped.

```bash
ATOMCODE_HOME="$HOME/.atomcode" ccusage atomcode daily
```

## Supported Reports

| Command                    | Description                     | Related Report                          |
| -------------------------- | ------------------------------- | --------------------------------------- |
| `ccusage atomcode daily`   | Group usage by day              | [Daily Usage](/guide/daily-reports)     |
| `ccusage atomcode weekly`  | Group usage by week             | [Weekly Usage](/guide/weekly-reports)   |
| `ccusage atomcode monthly` | Group usage by month            | [Monthly Usage](/guide/monthly-reports) |
| `ccusage atomcode session` | Group usage by AtomCode session | [Session Usage](/guide/session-reports) |

Session rows are keyed by the session ID from the log header, such as `1767193000000-1001`.

## Token and Cost Data

ccusage counts the usage recorded for each model round. AtomCode records `prompt`, `completion`, and `cached` tokens per round: `prompt` is the whole request context and `cached` is the cached part of that same prompt, so ccusage reports the uncached remainder as input tokens and `cached` as cache-read tokens. The usage mirrored on assistant messages is never counted twice.

A request is attributed to the model of the most recent request header that opened it. AtomCode logs no provider, so the logged model is looked up directly in the shared pricing map; a model without known pricing remains visible with a missing-pricing warning.

A forked session starts with a copy of its parent's log. ccusage skips the copied head, so a parent and its forks are not counted twice. Resuming a session appends to the same log. Compaction, rewinds, and interrupts keep their recorded usage in the log, so those requests stay counted.

When copies of a request disagree, ccusage keeps the copy with the most billable tokens. If the totals match, it prefers the copy with more output tokens.

AtomCode does not record costs, so ccusage calculates them from token counts and known model pricing. `auto` and `calculate` produce the same result, and `display` shows `$0.00`.

## Environment Variables

| Variable        | Description                                                |
| --------------- | ---------------------------------------------------------- |
| `ATOMCODE_HOME` | Single root containing `sessions/`; replaces `~/.atomcode` |

## Troubleshooting

::: details No AtomCode usage data found
Check that `~/.atomcode/sessions/` contains project-hash directories with `.events` or `.jsonl` session logs. If your data lives elsewhere, set `ATOMCODE_HOME` to the directory that contains `sessions/`.
:::
