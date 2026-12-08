use std::ffi::OsString;
use std::path::Path;

const SONNET: &str = "claude-sonnet-4-20250514";
const DEEPSEEK: &str = "deepseek-v4-pro";
const UNPRICED: &str = "atomcode-mystery-1";

fn header(
    id: &str,
    created_at: i64,
    cwd: Option<&str>,
    parent: Option<&str>,
    inherited: u32,
) -> String {
    let mut fields =
        format!(r#""created_at":{created_at},"id":"{id}","inherited":{inherited},"version":15"#);
    if let Some(cwd) = cwd {
        fields = format!(r#""cwd":"{cwd}",{fields}"#);
    }
    if let Some(parent) = parent {
        fields = format!(r#""parent":"{parent}",{fields}"#);
    }
    format!(r#"{{"header":{{{fields}}}}}"#)
}

fn event(seq: i64, at: Option<i64>, body: &str) -> String {
    match at {
        Some(at) => format!(r#"{{"at":{at},"event":{body},"seq":{seq}}}"#),
        None => format!(r#"{{"event":{body},"seq":{seq}}}"#),
    }
}

fn request_header(seq: i64, at: i64, turn: u32, round: u32, model: &str) -> String {
    event(
        seq,
        Some(at),
        &format!(
            r#"{{"kind":"request_header","model":"{model}","reason":"series","round":{round},"turn":{turn}}}"#
        ),
    )
}

fn usage(
    seq: i64,
    at: Option<i64>,
    turn: u32,
    round: u32,
    prompt: u64,
    completion: u64,
    cached: u64,
) -> String {
    event(
        seq,
        at,
        &format!(
            r#"{{"kind":"usage","round":{round},"turn":{turn},"usage":{{"cached":{cached},"completion":{completion},"prompt":{prompt}}}}}"#
        ),
    )
}

fn turn_record(
    session_id: &str,
    turn_id: u64,
    started_at: i64,
    ts: i64,
    prompt: u64,
    completion: u64,
    cached: u64,
) -> String {
    format!(
        r#"{{"v":1,"started_at":{started_at},"ts":{ts},"session_id":"{session_id}","turn_id":{turn_id},"undone":false,"user":"hello","assistant":"hi","reasoning":"","tools":[],"usage":{{"prompt":{prompt},"completion":{completion},"cached":{cached}}}}}"#
    )
}

pub(crate) fn seed(root: &Path) -> Vec<(&'static str, Vec<OsString>)> {
    let sessions = root.join("atomcode/sessions");
    let write = |dir: &Path, name: &str, contents: &str| {
        std::fs::create_dir_all(dir).expect("failed to create an atomcode sessions directory");
        std::fs::write(dir.join(name), contents).expect("failed to write an atomcode session log");
    };

    // The journal bucket: two rounds on two models, one Tokyo date rollover apart,
    // with sidecars that carry no usage beside the log.
    let journal = sessions.join("0319fdd5baf8bac3");
    write(
        &journal,
        "1767193000000-1001.events",
        &format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            header(
                "1767193000000-1001",
                1767193140000,
                Some("/home/u/proj-one"),
                None,
                0
            ),
            event(1, Some(1767193140000), r#"{"kind":"turn_start","turn":1}"#),
            event(
                2,
                Some(1767193140001),
                r#"{"kind":"user_message","text":"first round","turn":1}"#
            ),
            request_header(3, 1767193141000, 1, 1, SONNET),
            usage(4, Some(1767193145000), 1, 1, 5000, 300, 4000),
            event(
                5,
                Some(1767193146000),
                r#"{"kind":"assistant_message","meta":{"round":1,"tokens":{"cached":4000,"completion":300,"prompt":5000},"turn_id":1},"round":1,"text":"first answer","turn":1}"#,
            ),
            request_header(6, 1767193260000, 2, 1, DEEPSEEK),
            usage(7, Some(1767193265000), 2, 1, 900, 120, 0),
        ),
    );
    write(&journal, "1767193000000-1001.meta", "{}");
    write(&journal, "1767193000000-1001.ui.json", "{}");
    write(&journal, "notes.txt", "not a session log\n");

    // The transcript bucket: the legacy per-turn era, a session that starts before
    // the shared window and runs past its end.
    let transcript = sessions.join("00135f1bab623c05");
    write(
        &transcript,
        "1767224900000-1002.jsonl",
        &format!(
            "{}\n{}\n{}\n{}\n",
            turn_record(
                "1767224900000-1002",
                1,
                1766872790000,
                1766872800000,
                800,
                90,
                0
            ),
            turn_record(
                "1767224900000-1002",
                2,
                1767224930000,
                1767224940000,
                2000,
                400,
                1500
            ),
            turn_record(
                "1767224900000-1002",
                3,
                1767225050000,
                1767225060000,
                3000,
                200,
                0
            ),
            turn_record(
                "1767224900000-1002",
                4,
                1767268790000,
                1767268800000,
                100,
                50,
                0
            ),
        ),
    );

    // The fork bucket: an inherited head that must not be counted twice, then the
    // fork's own unpriced round, plus a zero-usage session and the coordination
    // directory that holds no readable session log.
    let fork = sessions.join("0421d329ce867649");
    write(
        &fork,
        "1767347000000-1003.events",
        &format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n",
            header(
                "1767347000000-1003",
                1767347000000,
                Some("/home/u/proj-one"),
                Some("1767193000000-1001"),
                3
            ),
            event(1, Some(1767193140000), r#"{"kind":"turn_start","turn":1}"#),
            event(
                2,
                Some(1767193140001),
                r#"{"kind":"user_message","text":"first round","turn":1}"#
            ),
            usage(3, Some(1767193145000), 1, 1, 5000, 300, 4000),
            request_header(4, 1767348000000, 1, 1, UNPRICED),
            usage(5, Some(1767348005000), 1, 1, 300, 70, 0),
        ),
    );
    write(
        &fork,
        "1767340000000-1004.events",
        &format!(
            "{}\n{}\n",
            header(
                "1767340000000-1004",
                1767340000000,
                Some("/home/u/proj-one"),
                None,
                0
            ),
            usage(1, Some(1767340005000), 1, 1, 0, 0, 0),
        ),
    );
    write(
        &sessions,
        "1766872000000-1005.jsonl",
        &turn_record(
            "1766872000000-1005",
            1,
            1766872790000,
            1766872800000,
            600,
            60,
            0,
        ),
    );
    write(
        &sessions.join("harness/.jsonl-locks"),
        "0319fdd5baf8bac3.lock",
        "",
    );

    vec![(
        "ATOMCODE_HOME",
        vec![root.join("atomcode").into_os_string()],
    )]
}
