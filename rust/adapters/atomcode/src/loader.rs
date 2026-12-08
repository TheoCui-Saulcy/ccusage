use ccusage_adapter_common::{dedupe::dedupe_preferred, read_units, source::LoadContext};
use ccusage_core::cli::AgentReportKind;

use crate::{LoadedEntry, Result};

use super::{
    parser::{AtomcodeUsageEntry, atomcode_entry_key, atomcode_entry_to_loaded, read_session_file},
    paths::discover_session_files,
};

pub(crate) fn load_entries(cx: &LoadContext<'_>) -> Result<Vec<LoadedEntry>> {
    let mut files = discover_session_files(cx.diagnostics)?;
    // NOTE(2026-12-08, #2531): AtomCode keeps one log per session, so only the reports that bucket by time skip a log last changed before the window. A session report keeps the whole session.
    if cx.kind != AgentReportKind::Session {
        let stale = cx.stale_files();
        files.retain(|file| !stale(file));
    }
    let pricing = cx.pricing.table(cx.shared.mode);
    let loaded = read_units(&files, cx.shared.single_thread, cx.diagnostics, |file| {
        read_session_file(file, cx.diagnostics)
    });
    let mut entries = dedupe_preferred(
        loaded.into_iter().flatten().flatten(),
        atomcode_entry_key,
        AtomcodeUsageEntry::preferred_over,
    )
    .into_iter()
    .map(|entry| atomcode_entry_to_loaded(entry, cx.window.timezone(), pricing))
    .collect::<Vec<_>>();
    LoadedEntry::sort_by_timestamp(&mut entries);
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::super::paths::ATOMCODE_HOME_ENV;
    use ccusage_core::{Diagnostics, LoadedEntry, PricingMap, cli::SharedArgs};
    use ccusage_test_support::{Environment, fs_fixture};

    fn load(fixture: &ccusage_test_support::Fixture) -> (Vec<LoadedEntry>, Diagnostics) {
        Environment::with_var(ATOMCODE_HOME_ENV, fixture.root()).run(|| {
            let shared = SharedArgs {
                timezone: Some(ccusage_core::cli::ReportTimezone::UTC),
                ..SharedArgs::default()
            };
            ccusage_adapter_common::testing::load_entries(
                &crate::SOURCE,
                &shared,
                Default::default(),
                Some(&PricingMap::load_embedded()),
            )
            .unwrap()
        })
    }

    #[test]
    fn loads_event_journals_and_legacy_transcripts_through_the_source() {
        ccusage_test_support::install_pricing_snapshots();
        let fixture = fs_fixture!({
            "sessions/0319fdd5baf8bac3/s1.events": include_str!("../tests/fixtures/journal.events"),
            "sessions/00135f1bab623c05/s9.jsonl": include_str!("../tests/fixtures/transcript.jsonl"),
        });

        let (entries, _) = load(&fixture);

        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].model.as_deref(), Some("unknown"));
        assert_eq!(entries[0].usage.input_tokens, 500);
        assert_eq!(entries[1].model.as_deref(), Some("glm5.3-flash-pro"));
        assert_eq!(entries[1].usage.input_tokens, 400);
        assert_eq!(entries[1].usage.cache_read_input_tokens, 800);
        assert_eq!(entries[2].model.as_deref(), Some("unknown"));
        assert_eq!(entries[2].usage.input_tokens, 2000);
        for entry in &entries {
            assert_eq!(&*entry.project, "atomcode");
        }
    }
}
