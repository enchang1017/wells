use std::path::{Path, PathBuf};

use serde_json::json;

use super::*;
use crate::provider_history::parse_rfc3339_ms;

const ID_A: &str = "0199aaaa-1111-7111-8111-111111111111";
const ID_B: &str = "0199bbbb-2222-7222-8222-222222222222";
const ID_C: &str = "0199cccc-3333-7333-8333-333333333333";

fn rollout(dir: &str, clock: &str, id: &str) -> PathBuf {
    PathBuf::from(format!("{dir}/rollout-2026-12-01T{clock}-{id}.jsonl"))
}

fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
    move |key: &str| {
        pairs
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| (*v).to_owned())
    }
}

#[test]
fn sessions_root_prefers_codex_home_then_home() {
    assert_eq!(
        codex_sessions_root(env(&[("CODEX_HOME", "/cx"), ("HOME", "/h")])),
        Some(PathBuf::from("/cx/sessions"))
    );
    assert_eq!(
        codex_sessions_root(env(&[("CODEX_HOME", "  "), ("HOME", "/h")])),
        Some(PathBuf::from("/h/.codex/sessions"))
    );
    assert_eq!(codex_sessions_root(env(&[("HOME", "")])), None);
    assert_eq!(codex_sessions_root(env(&[])), None);
}

#[test]
fn rollout_names_yield_their_trailing_uuid() {
    let path = rollout("/c/sessions/2026/12/01", "10-00-00", ID_A);
    assert_eq!(rollout_id_from_path(&path), Some(ID_A.to_owned()));
    let bare = PathBuf::from(format!("/x/rollout-{ID_B}.jsonl"));
    assert_eq!(rollout_id_from_path(&bare), Some(ID_B.to_owned()));
}

#[test]
fn non_rollout_names_are_rejected() {
    let rejected = [
        format!("/x/{ID_A}.jsonl"),
        format!("/x/rollout-2026-12-01T10-00-00-{ID_A}.json"),
        format!("/x/rollout-2026-12-01T10-00-00-{ID_A}.jsonl.tmp"),
        "/x/rollout-2026-12-01T10-00-00-short.jsonl".to_owned(),
        "/x/rollout-2026-12-01T10-00-00-0199aaaa-1111-7111-8111-11111111111z.jsonl".to_owned(),
        "/x/rollout-2026-12-01T10-00-00-0199aaaa_1111_7111_8111_111111111111.jsonl".to_owned(),
        format!("/x/rollout-2026-12-01T10-00-00x{ID_A}.jsonl"),
        "/x/rollout-.jsonl".to_owned(),
        "/".to_owned(),
    ];
    for path in rejected {
        assert_eq!(rollout_id_from_path(Path::new(&path)), None, "{path}");
    }
}

#[test]
fn single_open_rollout_wins_without_reading_it() {
    let path = rollout("/missing", "10-00-00", ID_A);
    let picked = pick_open_rollout(vec![(path, ID_A.to_owned())], |_| {
        panic!("a single candidate must not be read")
    });
    assert_eq!(picked, Some(ID_A.to_owned()));
    assert_eq!(pick_open_rollout(Vec::new(), |_| false), None);
}

#[test]
fn newest_main_rollout_wins_over_older_and_subagents() {
    let old = rollout("/d", "09-00-00", ID_A);
    let main = rollout("/d", "10-00-00", ID_B);
    let sub = rollout("/d", "11-00-00", ID_C);
    let candidates = vec![
        (old, ID_A.to_owned()),
        (sub.clone(), ID_C.to_owned()),
        (main, ID_B.to_owned()),
    ];
    let picked = pick_open_rollout(candidates, |path| path == sub);
    assert_eq!(picked, Some(ID_B.to_owned()));
}

#[test]
fn the_same_rollout_held_by_two_processes_counts_once() {
    let path = rollout("/d", "10-00-00", ID_A);
    let candidates = vec![(path.clone(), ID_A.to_owned()), (path, ID_A.to_owned())];
    let picked = pick_open_rollout(candidates, |_| panic!("deduplicated to one"));
    assert_eq!(picked, Some(ID_A.to_owned()));
}

#[test]
fn only_subagent_rollouts_yield_nothing() {
    let a = rollout("/d", "10-00-00", ID_A);
    let b = rollout("/d", "11-00-00", ID_B);
    let candidates = vec![(a, ID_A.to_owned()), (b, ID_B.to_owned())];
    assert_eq!(pick_open_rollout(candidates, |_| true), None);
}

#[test]
fn subagent_meta_is_recognized_wrapped_or_flat() {
    let wrapped =
        json!({"type":"session_meta","payload":{"id":ID_A,"source":{"subagent":"review"}}});
    let flat = json!({"id":ID_A,"source":{"subagent":{"thread_spawn":{}}}});
    let cli = json!({"type":"session_meta","payload":{"id":ID_A,"source":"cli"}});
    let none = json!({"type":"session_meta","payload":{"id":ID_A}});
    assert!(is_subagent_meta(&wrapped));
    assert!(is_subagent_meta(&flat));
    assert!(!is_subagent_meta(&cli));
    assert!(!is_subagent_meta(&none));
}

fn write_meta(dir: &Path, clock: &str, id: &str, source: serde_json::Value) -> PathBuf {
    let path = rollout(&dir.to_string_lossy(), clock, id);
    let line = json!({"type":"session_meta","payload":{"id":id,"cwd":"/w","source":source}});
    std::fs::write(&path, format!("{line}\n")).expect("write rollout");
    path
}

#[test]
fn live_id_reads_heads_to_skip_subagents() {
    let sandbox = wells_test_harness::TestSandbox::new().expect("sandbox");
    let dir = sandbox.root_dir();
    let main = write_meta(dir, "10-00-00", ID_A, json!("cli"));
    let sub = write_meta(dir, "11-00-00", ID_B, json!({"subagent":"review"}));
    let noise = dir.join("log.txt");
    let open = vec![noise, sub, main];
    assert_eq!(live_rollout_id(&open), Some(ID_A.to_owned()));
    let unreadable = rollout(&dir.to_string_lossy(), "12-00-00", ID_C);
    let open = vec![unreadable, write_meta(dir, "09-00-00", ID_B, json!("cli"))];
    assert_eq!(live_rollout_id(&open), Some(ID_C.to_owned()));
    assert_eq!(live_rollout_id(&[dir.join("plain.jsonl")]), None);
}

fn ms(raw: &str) -> u64 {
    parse_rfc3339_ms(raw).expect("timestamp")
}

fn names(dirs: &[PathBuf]) -> Vec<String> {
    dirs.iter()
        .map(|dir| dir.strip_prefix("/s").expect("root").display().to_string())
        .collect()
}

#[test]
fn day_dirs_pad_one_day_each_side() {
    let start = ms("2026-12-01T00:10:00Z");
    let end = ms("2026-12-02T23:00:00Z");
    assert_eq!(
        names(&day_dirs(Path::new("/s"), start, end)),
        vec!["2026/11/30", "2026/12/01", "2026/12/02", "2026/12/03"]
    );
}

#[test]
fn day_dirs_cross_year_boundaries() {
    let start = ms("2026-12-31T23:59:00Z");
    assert_eq!(
        names(&day_dirs(Path::new("/s"), start, start)),
        vec!["2026/12/30", "2026/12/31", "2027/01/01"]
    );
}

#[test]
fn day_dirs_are_capped_to_the_most_recent_days() {
    let start = ms("2026-01-01T00:00:00Z");
    let end = ms("2026-12-01T00:00:00Z");
    let dirs = names(&day_dirs(Path::new("/s"), start, end));
    assert_eq!(dirs.len(), usize::try_from(MAX_DAY_DIRS).expect("cap"));
    assert_eq!(dirs.last().map(String::as_str), Some("2026/12/02"));
    assert!(!dirs.contains(&"2026/01/01".to_owned()));
}

#[test]
fn day_dirs_tolerate_an_end_before_the_start() {
    let start = ms("2026-12-01T12:00:00Z");
    assert_eq!(
        names(&day_dirs(Path::new("/s"), start, 0)),
        vec!["2026/11/30", "2026/12/01", "2026/12/02"]
    );
}
