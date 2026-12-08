use std::path::{Path, PathBuf};

use ccusage_adapter_common::collect_files_matching;
use ccusage_adapter_common::roots::{self, RootsEnv};

use crate::{Diagnostics, Result};

pub(super) const ATOMCODE_HOME_ENV: &str = "ATOMCODE_HOME";
const ATOMCODE_HOME_DIR_NAME: &str = ".atomcode";
const ATOMCODE_SESSIONS_DIR_NAME: &str = "sessions";

fn roots() -> Vec<PathBuf> {
    roots::resolve(RootsEnv::Single(ATOMCODE_HOME_ENV), || {
        crate::cli::home::home_dir()
            .map(|home| home.join(ATOMCODE_HOME_DIR_NAME))
            .into_iter()
            .collect()
    })
}

// NOTE(2026-12-08, #2689): AtomCode buckets session logs by a per-project hash under its sessions root. The native `<id>.events` event journal and the earlier `<id>.jsonl` logs (event journals or per-turn transcripts) sit beside sidecar files (.meta, .lease, .snapshot, .ui.json, .index, .rewind, ...) that carry no usage.
pub(super) fn discover_session_files(diagnostics: &Diagnostics) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for root in roots() {
        collect_files_matching(
            &root.join(ATOMCODE_SESSIONS_DIR_NAME),
            &is_session_log,
            &mut files,
            diagnostics,
        );
    }
    Ok(files)
}

fn is_session_log(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext, "events" | "jsonl"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccusage_test_support::{Environment, fs_fixture};

    #[test]
    fn discovers_event_journals_and_jsonl_logs_but_not_sidecars() {
        let fixture = fs_fixture!({
            "sessions/0319fdd5baf8bac3/s1.events": "",
            "sessions/0319fdd5baf8bac3/s1.index": "",
            "sessions/0319fdd5baf8bac3/s1.meta": "",
            "sessions/0319fdd5baf8bac3/s1.lease": "",
            "sessions/0319fdd5baf8bac3/s1.snapshot": "",
            "sessions/0319fdd5baf8bac3/s1.ui.json": "",
            "sessions/00135f1bab623c05/s2.jsonl": "",
            "sessions/harness/.jsonl-locks/0319fdd5baf8bac3/s1.events.lock": "",
            "sessions/harness/0319fdd5baf8bac3/old.jsonl": "",
            "sessions/s3.jsonl": "",
            "sessions/0421d329ce867649/notes.txt": "",
        });
        Environment::with_var(ATOMCODE_HOME_ENV, fixture.root()).run(|| {
            assert_eq!(
                discover_session_files(&Diagnostics::new("atomcode")).unwrap(),
                vec![
                    fixture.path("sessions/00135f1bab623c05/s2.jsonl"),
                    fixture.path("sessions/0319fdd5baf8bac3/s1.events"),
                    fixture.path("sessions/harness/0319fdd5baf8bac3/old.jsonl"),
                    fixture.path("sessions/s3.jsonl"),
                ]
            );
        })
    }

    #[test]
    fn reads_the_atomcode_home_root_and_skips_a_missing_root() {
        let fixture = fs_fixture!({ "sessions/p/s1.events": "" });
        Environment::with_var(ATOMCODE_HOME_ENV, fixture.root()).run(|| {
            assert_eq!(
                discover_session_files(&Diagnostics::new("atomcode")).unwrap(),
                vec![fixture.path("sessions/p/s1.events")]
            );
        });
        let missing = "/missing/atomcode-home".to_owned();
        Environment::with_var(ATOMCODE_HOME_ENV, &missing).run(|| {
            assert!(
                discover_session_files(&Diagnostics::new("atomcode"))
                    .unwrap()
                    .is_empty()
            );
        })
    }
}
