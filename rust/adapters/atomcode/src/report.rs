#[cfg(test)]
mod tests {
    use crate::*;
    use crate::{cli::SharedArgs, paths::ATOMCODE_HOME_ENV};
    use ccusage_core::PricingMap;
    use ccusage_core::cli::{AgentReportKind, WeekDay};
    use ccusage_test_support::{Environment, fs_fixture};

    #[test]
    fn snapshots_focused_reports_from_fixture_sessions() {
        ccusage_test_support::install_pricing_snapshots();
        let fixture = fs_fixture!({
            "sessions/0319fdd5baf8bac3/s1.events":
                include_str!("../tests/fixtures/journal.events"),
            "sessions/00135f1bab623c05/s9.jsonl":
                include_str!("../tests/fixtures/transcript.jsonl"),
        });
        Environment::with_var(ATOMCODE_HOME_ENV, fixture.root()).run(|| {
            let shared = SharedArgs {
                timezone: Some(ccusage_core::cli::ReportTimezone::UTC),
                offline: true,
                ..SharedArgs::default()
            };
            let (entries, _) = ccusage_adapter_common::testing::load_entries(
                &crate::SOURCE,
                &shared,
                Default::default(),
                Some(&PricingMap::load_embedded()),
            )
            .unwrap();

            for kind in [
                AgentReportKind::Daily,
                AgentReportKind::Weekly,
                AgentReportKind::Monthly,
                AgentReportKind::Session,
            ] {
                let rows = SOURCE
                    .summarize(
                        &entries,
                        ccusage_adapter_common::source::SummaryKind::for_report(
                            kind,
                            WeekDay::Monday,
                        ),
                    )
                    .unwrap();
                insta::assert_json_snapshot!(
                    format!("focused_atomcode_{kind:?}_json").to_lowercase(),
                    ccusage_adapter_common::source::EntrySource::report_json(
                        &crate::SOURCE,
                        &rows,
                        kind
                    )
                );
            }
        })
    }

    #[test]
    fn weeks_start_on_monday_like_the_last_window() {
        ccusage_test_support::install_pricing_snapshots();
        let fixture = fs_fixture!({
            "sessions/p/s1.events": concat!(
                r#"{"header":{"created_at":1794744000000,"cwd":"/home/u/proj","id":"s","inherited":0,"version":15}}"#, "\n",
                r#"{"at":1794744000000,"event":{"kind":"request_header","model":"glm","reason":"series","round":1,"turn":1},"seq":1}"#, "\n",
                r#"{"at":1794744000000,"event":{"kind":"usage","round":1,"turn":1,"usage":{"cached":0,"completion":1,"prompt":1}},"seq":2}"#, "\n",
                r#"{"at":1794830400000,"event":{"kind":"usage","round":1,"turn":2,"usage":{"cached":0,"completion":1,"prompt":1}},"seq":3}"#, "\n",
            ),
        });
        Environment::with_var(ATOMCODE_HOME_ENV, fixture.root()).run(|| {
            let shared = SharedArgs {
                timezone: Some(ccusage_core::cli::ReportTimezone::UTC),
                offline: true,
                ..SharedArgs::default()
            };
            let (entries, _) = ccusage_adapter_common::testing::load_entries(
                &crate::SOURCE,
                &shared,
                Default::default(),
                Some(&PricingMap::load_embedded()),
            )
            .unwrap();

            let rows = SOURCE
                .summarize(
                    &entries,
                    ccusage_adapter_common::source::SummaryKind::Weekly(WeekDay::Monday),
                )
                .unwrap();
            let weeks = rows
                .iter()
                .map(|row| row.week.as_deref())
                .collect::<Vec<_>>();
            assert_eq!(weeks, [Some("2026-11-09"), Some("2026-11-16")]);
        })
    }
}
