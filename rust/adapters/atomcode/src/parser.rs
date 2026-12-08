use ccusage_adapter_common::UnitError;
use ccusage_adapter_common::jsonl::{self, Line, ReadPolicy};
use ccusage_core::cost::{EntryPricing, PriceTable, UsageGranularity, price_entry};
use ccusage_core::pricing::MatchKind;
use std::{ops::ControlFlow, path::Path, sync::Arc};

use jiff::tz::TimeZone as JiffTimeZone;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    Diagnostics, LoadedEntry, Skip, SkipKind, TimestampMs, TokenUsageRaw, date_at,
    fast::LinePrefilter, total_usage_tokens,
};

const UNKNOWN_MODEL: &str = "unknown";
const ATOMCODE_LABEL: &str = "AtomCode";

// NOTE(2026-12-08, #2689): AtomCode writes events with serde_json's compact alphabetical keys, so the kind string is a safe prefilter marker. The only kinds carrying accounting facts are `usage` and `request_header`.
const EVENT_MARKERS: [&[u8]; 2] = [b"\"kind\":\"usage\"", b"\"kind\":\"request_header\""];

#[derive(Debug, Default, Deserialize)]
struct UsageTokens {
    #[serde(default, deserialize_with = "jsonl::lenient_u64")]
    prompt: u64,
    #[serde(default, deserialize_with = "jsonl::lenient_u64")]
    completion: u64,
    #[serde(default, deserialize_with = "jsonl::lenient_u64")]
    cached: u64,
}

impl UsageTokens {
    // NOTE(2026-12-08, #2689): AtomCode reports `prompt` as the whole request context and `cached` as the cached part of that same prompt. The uncached input is therefore prompt minus cached.
    fn to_raw(&self) -> TokenUsageRaw {
        TokenUsageRaw {
            input_tokens: self.prompt.saturating_sub(self.cached),
            output_tokens: self.completion,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: self.cached,
            speed: None,
            cache_creation: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct JournalEventLine {
    #[serde(default, deserialize_with = "jsonl::lenient_i64")]
    seq: Option<i64>,
    #[serde(default, deserialize_with = "jsonl::lenient_i64")]
    at: Option<i64>,
    #[serde(default, deserialize_with = "jsonl::lenient_object")]
    event: Option<JournalEvent>,
}

#[derive(Debug, Default, Deserialize)]
struct JournalEvent {
    #[serde(default, deserialize_with = "jsonl::non_empty_string")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "jsonl::non_empty_string")]
    model: Option<String>,
    #[serde(default, deserialize_with = "jsonl::lenient_object")]
    usage: Option<UsageTokens>,
}

// NOTE(2026-12-08, #2689): The `<id>.jsonl` transcript is the per-turn log an older AtomCode build kept. It records no model, so its entries price as `unknown`.
#[derive(Debug, Deserialize)]
struct TurnLine {
    #[serde(default, deserialize_with = "jsonl::lenient_i64")]
    started_at: Option<i64>,
    #[serde(default, deserialize_with = "jsonl::lenient_i64")]
    ts: Option<i64>,
    #[serde(default, deserialize_with = "jsonl::non_empty_string")]
    session_id: Option<String>,
    #[serde(default, deserialize_with = "jsonl::lenient_object")]
    usage: Option<UsageTokens>,
}

fn is_usage_event(value: &Value) -> bool {
    value
        .pointer("/event/kind")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind == "usage")
}

fn is_turn_usage(value: &Value) -> bool {
    value.get("usage").is_some()
}

#[derive(Debug, Clone)]
pub(super) struct AtomcodeUsageEntry {
    timestamp: TimestampMs,
    session_id: String,
    cwd: Option<Arc<str>>,
    seq: Option<i64>,
    model: String,
    usage: TokenUsageRaw,
}

pub(super) fn read_session_file(
    path: &Path,
    diagnostics: &Diagnostics,
) -> Result<Vec<AtomcodeUsageEntry>, UnitError> {
    let mut session = SessionFold::default();
    let prefilter = LinePrefilter::any(&EVENT_MARKERS);
    jsonl::read(
        path,
        Some(diagnostics),
        ReadPolicy {
            stage_diagnostics: true,
            ..ReadPolicy::PLAIN
        },
        |line, _, local| {
            if let Some(local) = local {
                session.record(line, path, local, &prefilter);
            }
            ControlFlow::<()>::Continue(())
        },
    )?;
    Ok(session.finish(path, diagnostics))
}

#[derive(Default)]
enum Format {
    #[default]
    Pending,
    Journal,
    Transcript,
    Rejected,
}

#[derive(Default)]
struct SessionFold {
    format: Format,
    session_id: Option<String>,
    created_at: Option<TimestampMs>,
    cwd: Option<Arc<str>>,
    inherited_remaining: usize,
    route: Option<String>,
    entries: Vec<AtomcodeUsageEntry>,
    undated: Vec<u32>,
}

impl SessionFold {
    fn record(
        &mut self,
        line: Line<'_>,
        path: &Path,
        diagnostics: &Diagnostics,
        prefilter: &LinePrefilter,
    ) {
        if matches!(self.format, Format::Pending) {
            if line.bytes().iter().all(u8::is_ascii_whitespace) {
                return;
            }
            if self.discriminate(line, path, diagnostics) {
                return;
            }
        }
        match self.format {
            Format::Journal => self.record_journal(line, path, diagnostics, prefilter),
            Format::Transcript => self.record_turn(line, path, diagnostics),
            Format::Pending | Format::Rejected => {}
        }
    }

    /// Reads the first record and decides which log shape the file has. Returns
    /// whether that first record was consumed as a session header.
    fn discriminate(&mut self, line: Line<'_>, path: &Path, diagnostics: &Diagnostics) -> bool {
        let Some(first) = line.record::<Value>(path, diagnostics, Some(|_| true)) else {
            self.format = Format::Rejected;
            return false;
        };
        if let Some(header) = first.get("header").and_then(Value::as_object) {
            self.format = Format::Journal;
            self.read_journal_header(header);
            return true;
        }
        if first.get("event").is_some() || first.get("seq").is_some() {
            // NOTE(2026-12-08, #2689): Journals written before session headers existed start directly with an event record. The first record decides the file's shape.
            self.format = Format::Journal;
            return false;
        }
        if first.get("turn_id").is_some() {
            self.format = Format::Transcript;
            return false;
        }
        diagnostics.record(Skip::record(
            path,
            line.number(),
            SkipKind::InvalidData,
            "first record is not an atomcode session header, event, or turn record",
        ));
        self.format = Format::Rejected;
        false
    }

    // NOTE(2026-12-08, #2689): A fork copies its parent's whole log under a new identity: `header.parent` names the source and `header.inherited` counts the copied event records. Only events after them belong to this session.
    fn read_journal_header(&mut self, header: &serde_json::Map<String, Value>) {
        self.session_id = header
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        self.created_at = header
            .get("created_at")
            .and_then(Value::as_u64)
            .and_then(|millis| i64::try_from(millis).ok())
            .filter(|millis| *millis > 0)
            .map(TimestampMs::from_millis);
        self.cwd = header
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|cwd| !cwd.is_empty())
            .map(Arc::from);
        self.inherited_remaining = header
            .get("inherited")
            .and_then(Value::as_u64)
            .and_then(|count| usize::try_from(count).ok())
            .unwrap_or(0);
    }

    fn record_journal(
        &mut self,
        line: Line<'_>,
        path: &Path,
        diagnostics: &Diagnostics,
        prefilter: &LinePrefilter,
    ) {
        if line.bytes().iter().all(u8::is_ascii_whitespace) {
            return;
        }
        if self.inherited_remaining > 0 {
            self.inherited_remaining -= 1;
            return;
        }
        if !line.selected(Some(prefilter)) {
            return;
        }
        let Some(record) = line.record::<JournalEventLine>(path, diagnostics, Some(is_usage_event))
        else {
            return;
        };
        let Some(event) = record.event else {
            return;
        };
        if event.kind.as_deref() == Some("request_header") {
            if let Some(model) = event.model {
                self.route = Some(model);
            }
            return;
        }
        if event.kind.as_deref() != Some("usage") {
            return;
        }
        let Some(usage) = event.usage else {
            return;
        };
        let raw_usage = usage.to_raw();
        if total_usage_tokens(raw_usage) == 0 {
            return;
        }
        let Some(timestamp) = timestamp_ms(record.at).or(self.created_at) else {
            self.undated.push(line.number());
            return;
        };
        let Self {
            session_id,
            cwd,
            route,
            entries,
            ..
        } = self;
        entries.push(AtomcodeUsageEntry {
            timestamp,
            session_id: session_id
                .clone()
                .unwrap_or_else(|| session_id_from_path(path)),
            cwd: cwd.clone(),
            seq: record.seq,
            model: route.clone().unwrap_or_else(|| UNKNOWN_MODEL.to_string()),
            usage: raw_usage,
        });
    }

    fn record_turn(&mut self, line: Line<'_>, path: &Path, diagnostics: &Diagnostics) {
        let Some(record) = line.record::<TurnLine>(path, diagnostics, Some(is_turn_usage)) else {
            return;
        };
        let Some(usage) = record.usage else {
            return;
        };
        let raw_usage = usage.to_raw();
        if total_usage_tokens(raw_usage) == 0 {
            return;
        }
        let Some(timestamp) = timestamp_ms(record.ts).or_else(|| timestamp_ms(record.started_at))
        else {
            self.undated.push(line.number());
            return;
        };
        let Self { cwd, entries, .. } = self;
        entries.push(AtomcodeUsageEntry {
            timestamp,
            session_id: record
                .session_id
                .unwrap_or_else(|| session_id_from_path(path)),
            cwd: cwd.clone(),
            // NOTE(2026-12-08, #2689): Turn transcripts predate the event journal and record no model or provider. Their entries price as `unknown`.
            seq: None,
            model: UNKNOWN_MODEL.to_string(),
            usage: raw_usage,
        });
    }

    fn finish(self, path: &Path, diagnostics: &Diagnostics) -> Vec<AtomcodeUsageEntry> {
        let Self {
            format,
            undated,
            entries,
            ..
        } = self;
        for number in undated {
            diagnostics.record(Skip::record(
                path,
                number,
                SkipKind::InvalidTimestamp,
                match format {
                    Format::Transcript => "turn record has no timestamp",
                    Format::Pending | Format::Rejected | Format::Journal => {
                        "record has no time and its session header no created_at"
                    }
                },
            ));
        }
        entries
    }
}

fn timestamp_ms(millis: Option<i64>) -> Option<TimestampMs> {
    millis
        .filter(|millis| *millis > 0)
        .map(TimestampMs::from_millis)
}

fn session_id_from_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or(UNKNOWN_MODEL)
        .to_string()
}

pub(super) fn atomcode_entry_key(entry: &AtomcodeUsageEntry) -> String {
    match entry.seq {
        Some(seq) => format!("{}:s{seq}", entry.session_id),
        None => format!(
            "{}:{}:{}:{}:{}:{}",
            entry.session_id,
            entry.timestamp.as_millis(),
            entry.model,
            entry.usage.input_tokens,
            entry.usage.output_tokens,
            entry.usage.cache_read_input_tokens,
        ),
    }
}

impl AtomcodeUsageEntry {
    pub(super) fn preferred_over(&self, other: &Self) -> bool {
        self.billable_rank()
            .cmp(&other.billable_rank())
            .then_with(|| other.timestamp.cmp(&self.timestamp))
            .then_with(|| (&self.model, &self.cwd).cmp(&(&other.model, &other.cwd)))
            .is_gt()
    }

    fn billable_rank(&self) -> (u128, u64, u64) {
        let usage = self.usage;
        (
            u128::from(usage.input_tokens)
                + u128::from(usage.output_tokens)
                + u128::from(usage.cache_read_input_tokens),
            usage.output_tokens,
            usage.input_tokens,
        )
    }
}

pub(super) fn atomcode_entry_to_loaded(
    entry: AtomcodeUsageEntry,
    tz: &JiffTimeZone,
    pricing: PriceTable<'_>,
) -> LoadedEntry {
    // NOTE(2026-12-08, #2689): AtomCode logs no provider, so the logged model is the only pricing candidate. It resolves through aliases as a fuzzy match.
    let candidates = [(entry.model.as_str(), MatchKind::Fuzzy)];
    let entry_pricing = EntryPricing {
        granularity: UsageGranularity::Request,
        usage: entry.usage,
        reasoning_tokens: 0,
        reported_model: Some(&entry.model),
        candidates: &candidates,
        stored_cost: None,
        timestamp: Some(entry.timestamp),
    };
    let priced = price_entry(entry_pricing, pricing);
    let cost = priced.cost;
    let estimated_pricing = priced.estimated;
    let missing_pricing_model = priced
        .missing_pricing
        .then(|| ccusage_core::model_aliases::resolve_model_name(&entry.model).into_owned());
    LoadedEntry {
        date: date_at(entry.timestamp, tz),
        timestamp: entry.timestamp,
        project: Arc::from("atomcode"),
        session_id: Arc::from(entry.session_id),
        project_path: entry.cwd.unwrap_or_else(|| Arc::from(ATOMCODE_LABEL)),
        cost,
        extra_total_tokens: 0,
        credits: None,
        message_count: None,
        model: Some(entry.model),
        usage_limit_reset_time: None,
        missing_pricing_model,
        estimated_pricing,
        usage: entry.usage,
        message_id: None,
        version: None,
        recorded_cost: None,
        stored_cost: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(lines: &[&str]) -> Vec<u8> {
        lines.join("\n").into_bytes()
    }

    fn parse(content: &[u8]) -> Vec<AtomcodeUsageEntry> {
        parse_diagnosed(content).0
    }

    fn parse_diagnosed(content: &[u8]) -> (Vec<AtomcodeUsageEntry>, Diagnostics) {
        let diagnostics = Diagnostics::new("atomcode");
        let fixture = ccusage_test_support::Fixture::new();
        let path = fixture.path("sessions/0319fdd5baf8bac3/s1.events");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        let entries = read_session_file(&path, &diagnostics).unwrap();
        (entries, diagnostics)
    }

    fn parse_transcript(content: &[u8]) -> (Vec<AtomcodeUsageEntry>, Diagnostics) {
        let diagnostics = Diagnostics::new("atomcode");
        let fixture = ccusage_test_support::Fixture::new();
        let path = fixture.path("sessions/00135f1bab623c05/s9.jsonl");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        let entries = read_session_file(&path, &diagnostics).unwrap();
        (entries, diagnostics)
    }

    fn debug_warnings(diagnostics: &Diagnostics) -> String {
        diagnostics
            .warnings(&crate::cli::SharedArgs {
                debug: true,
                ..crate::cli::SharedArgs::default()
            })
            .join("\n")
    }

    const HEADER: &str = r#"{"header":{"created_at":1785015039278,"cwd":"/home/u/proj","id":"sid-1","inherited":0,"version":15}}"#;

    #[test]
    fn maps_journal_usage_and_tracks_the_request_route() {
        let entries = parse(&lines(&[
            HEADER,
            r#"{"at":1785015040000,"event":{"kind":"request_header","model":"glm5.3-flash-pro","reason":"series","round":1,"turn":1},"seq":1}"#,
            r#"{"at":1785015045000,"event":{"kind":"usage","round":1,"turn":1,"usage":{"cached":800,"completion":300,"prompt":1200}},"seq":2}"#,
            r#"{"at":1785015046000,"event":{"kind":"request_header","model":"deepseek-v4","reason":"series","round":1,"turn":2},"seq":3}"#,
            r#"{"at":1785015047000,"event":{"kind":"usage","round":1,"turn":2,"usage":{"cached":0,"completion":50,"prompt":100}},"seq":4}"#,
        ]));

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].session_id, "sid-1");
        assert_eq!(entries[0].model, "glm5.3-flash-pro");
        assert_eq!(entries[0].usage.input_tokens, 400);
        assert_eq!(entries[0].usage.output_tokens, 300);
        assert_eq!(entries[0].usage.cache_read_input_tokens, 800);
        assert_eq!(entries[0].timestamp.as_millis(), 1785015045000);
        assert_eq!(entries[0].seq, Some(2));
        assert_eq!(entries[0].cwd.as_deref(), Some("/home/u/proj"));
        assert_eq!(entries[1].model, "deepseek-v4");
        assert_eq!(entries[1].usage.input_tokens, 100);
        assert_eq!(entries[1].usage.cache_read_input_tokens, 0);
    }

    #[test]
    fn ignores_assistant_message_meta_tokens_and_other_kinds() {
        let entries = parse(&lines(&[
            HEADER,
            r#"{"at":1785015040000,"event":{"kind":"request_header","model":"glm","reason":"series","round":1,"turn":1},"seq":1}"#,
            r#"{"at":1785015045000,"event":{"kind":"usage","round":1,"turn":1,"usage":{"cached":0,"completion":300,"prompt":1200}},"seq":2}"#,
            r#"{"at":1785015045100,"event":{"kind":"assistant_message","meta":{"tokens":{"cached":0,"completion":300,"prompt":1200},"round":1,"turn_id":1},"round":1,"text":"hi","turn":1},"seq":3}"#,
        ]));

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].usage.output_tokens, 300);
    }

    #[test]
    fn keeps_the_previous_route_and_reports_missing_routes_as_unknown() {
        let entries = parse(&lines(&[
            HEADER,
            r#"{"at":1785015045000,"event":{"kind":"usage","round":1,"turn":1,"usage":{"cached":0,"completion":5,"prompt":10}},"seq":1}"#,
            r#"{"at":1785015046000,"event":{"kind":"request_header","model":"glm","reason":"series","round":1,"turn":2},"seq":2}"#,
            r#"{"at":1785015047000,"event":{"kind":"usage","round":1,"turn":2,"usage":{"cached":0,"completion":5,"prompt":10}},"seq":3}"#,
            r#"{"at":1785015048000,"event":{"kind":"request_header","round":1,"turn":3},"seq":4}"#,
            r#"{"at":1785015049000,"event":{"kind":"usage","round":1,"turn":3,"usage":{"cached":0,"completion":5,"prompt":10}},"seq":5}"#,
        ]));

        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].model, UNKNOWN_MODEL);
        assert_eq!(entries[1].model, "glm");
        assert_eq!(entries[2].model, "glm");
    }

    // NOTE(2026-12-08, #2689): The inherited counter covers every copied event record, including ones the prefilter never selects, so a fork's own usage is only counted after the whole copied head.
    #[test]
    fn skips_the_records_a_fork_inherited_from_its_parent() {
        let entries = parse(&lines(&[
            r#"{"header":{"created_at":1785015039278,"cwd":"/home/u/proj","id":"sid-2","inherited":2,"parent":"sid-1","version":15}}"#,
            r#"{"at":1785015039300,"event":{"kind":"usage","round":1,"turn":1,"usage":{"cached":0,"completion":5,"prompt":10}},"seq":1}"#,
            r#"{"at":1785015039400,"event":{"kind":"turn_start","turn":1},"seq":2}"#,
            r#"{"at":1785015040000,"event":{"kind":"request_header","model":"glm","reason":"series","round":1,"turn":1},"seq":3}"#,
            r#"{"at":1785015045000,"event":{"kind":"usage","round":1,"turn":1,"usage":{"cached":0,"completion":5,"prompt":10}},"seq":4}"#,
        ]));

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].session_id, "sid-2");
        assert_eq!(entries[0].timestamp.as_millis(), 1785015045000);
    }

    #[test]
    fn ignores_zero_usage_records() {
        let (entries, diagnostics) = parse_diagnosed(&lines(&[
            HEADER,
            r#"{"at":1785015045000,"event":{"kind":"usage","round":1,"turn":1,"usage":{"cached":0,"completion":0,"prompt":0}},"seq":1}"#,
        ]));

        assert!(entries.is_empty());
        assert_eq!(diagnostics.skipped(SkipKind::InvalidData), 0);
    }

    #[test]
    fn dates_requests_by_the_header_when_an_event_has_no_time() {
        let entries = parse(&lines(&[
            HEADER,
            r#"{"event":{"kind":"usage","round":1,"turn":1,"usage":{"cached":0,"completion":5,"prompt":10}},"seq":1}"#,
        ]));

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].timestamp.as_millis(), 1785015039278);
    }

    #[test]
    fn reports_requests_dated_by_neither_their_time_nor_the_header() {
        let (entries, diagnostics) = parse_diagnosed(&lines(&[
            r#"{"header":{"cwd":"/home/u/proj","id":"sid-1","inherited":0,"version":15}}"#,
            r#"{"event":{"kind":"usage","round":1,"turn":1,"usage":{"cached":0,"completion":5,"prompt":10}},"seq":1}"#,
        ]));

        assert!(entries.is_empty());
        assert_eq!(diagnostics.skipped(SkipKind::InvalidTimestamp), 1);
        assert!(
            debug_warnings(&diagnostics)
                .contains("record has no time and its session header no created_at"),
            "{}",
            debug_warnings(&diagnostics)
        );
    }

    #[test]
    fn reads_a_journal_without_a_header_and_ignores_blank_lines() {
        let entries = parse(&lines(&[
            "",
            r#"{"at":1785015040000,"event":{"kind":"request_header","model":"glm","reason":"series","round":1,"turn":1},"seq":1}"#,
            "   ",
            r#"{"at":1785015045000,"event":{"kind":"usage","round":1,"turn":1,"usage":{"cached":0,"completion":5,"prompt":10}},"seq":2}"#,
        ]));

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].session_id, "s1");
        assert_eq!(entries[0].model, "glm");
    }

    #[test]
    fn reports_a_first_record_that_is_neither_header_event_nor_turn() {
        let (entries, diagnostics) = parse_diagnosed(&lines(&[r#"{"nope":true}"#]));

        assert!(entries.is_empty());
        assert_eq!(diagnostics.skipped(SkipKind::InvalidData), 1);
        assert!(
            debug_warnings(&diagnostics)
                .contains("first record is not an atomcode session header, event, or turn record"),
            "{}",
            debug_warnings(&diagnostics)
        );
    }

    #[test]
    fn reads_legacy_turn_transcripts_with_an_unknown_model() {
        let (entries, _) = parse_transcript(&lines(&[
            r#"{"v":1,"started_at":1785015030000,"ts":1785015036448,"iso":"2026-07-25T14:30:36.448+00:00","session_id":"sid-9","turn_id":1,"undone":false,"user":"hi","assistant":"hello","reasoning":"","tools":[],"usage":{"prompt":1200,"completion":300,"cached":800}}"#,
            r#"{"v":1,"started_at":1785015050000,"iso":"2026-07-25T14:34:10+00:00","session_id":"sid-9","turn_id":2,"undone":false,"user":"again","assistant":"ok","reasoning":"","tools":[],"usage":{"prompt":1000,"completion":100,"cached":0}}"#,
        ]));

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].session_id, "sid-9");
        assert_eq!(entries[0].model, UNKNOWN_MODEL);
        assert_eq!(entries[0].usage.input_tokens, 400);
        assert_eq!(entries[0].usage.output_tokens, 300);
        assert_eq!(entries[0].usage.cache_read_input_tokens, 800);
        assert_eq!(entries[0].timestamp.as_millis(), 1785015036448);
        assert_eq!(entries[0].seq, None);
        assert!(entries[0].cwd.is_none());
        assert_eq!(entries[1].timestamp.as_millis(), 1785015050000);
    }

    #[test]
    fn turn_records_fall_back_to_the_file_stem_and_skip_usageless_lines() {
        let (entries, diagnostics) = parse_transcript(&lines(&[
            r#"{"v":1,"ts":1785015036448,"iso":"2026-07-25T14:30:36.448+00:00","turn_id":1,"user":"hi","assistant":"hello","usage":{"prompt":0,"completion":0,"cached":0}}"#,
            r#"{"v":1,"ts":1785015036448,"iso":"2026-07-25T14:30:36.448+00:00","turn_id":2,"user":"hi","assistant":"hello"}"#,
            r#"{"v":1,"ts":1785015037448,"iso":"2026-07-25T14:30:37.448+00:00","turn_id":3,"user":"hi","assistant":"hello","usage":{"prompt":10,"completion":5,"cached":0}}"#,
        ]));

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].session_id, "s9");
        assert_eq!(entries[0].usage.output_tokens, 5);
        assert_eq!(diagnostics.skipped(SkipKind::InvalidData), 0);
    }

    #[test]
    fn dedupes_identical_sequences_and_prefers_the_bigger_record() {
        let entry = |input_tokens: u64| AtomcodeUsageEntry {
            timestamp: TimestampMs::from_millis(1785015045000),
            session_id: "sid-1".to_string(),
            cwd: None,
            seq: Some(3),
            model: "glm".to_string(),
            usage: TokenUsageRaw {
                input_tokens,
                output_tokens: 5,
                ..TokenUsageRaw::default()
            },
        };
        let small = entry(10);
        let big = entry(100);

        assert_eq!(atomcode_entry_key(&small), atomcode_entry_key(&big));
        assert!(big.preferred_over(&small));
        assert!(!small.preferred_over(&big));
        assert!(!big.preferred_over(&big.clone()));
    }
}
