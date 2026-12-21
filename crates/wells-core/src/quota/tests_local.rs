use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use wells_test_harness::TestSandbox;

use super::*;

const NOW: i64 = 1_766_400_000;

fn write(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, body).expect("write");
}

fn set_age(path: &Path, secs_ago: u64) {
    let when = SystemTime::now() - Duration::from_secs(secs_ago);
    File::options()
        .write(true)
        .open(path)
        .expect("open")
        .set_modified(when)
        .expect("mtime");
}

fn codex_line(used: u32) -> String {
    format!(
        r#"{{"timestamp":"2025-12-22T10:40:00Z","type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"primary":{{"used_percent":{used},"window_minutes":300,"resets_at":1766410000}}}}}}}}"#
    )
}

struct Fixture {
    _sandbox: TestSandbox,
    home: PathBuf,
    state: PathBuf,
}

fn fixture() -> Fixture {
    let sandbox = TestSandbox::new().expect("sandbox");
    let home = sandbox.root_dir().join("home");
    let state = sandbox.state_dir().to_path_buf();
    fs::create_dir_all(&home).expect("home");
    Fixture {
        _sandbox: sandbox,
        home,
        state,
    }
}

fn reader(f: &Fixture, codex_home: Option<&Path>) -> LocalReader {
    LocalReader::new(LocalSources::new(&f.home, codex_home, &f.state))
}

fn used(map: &BTreeMap<QuotaProvider, QuotaSnapshot>, provider: QuotaProvider) -> f64 {
    map[&provider].windows[0].used_percent
}

#[test]
fn an_empty_home_reports_no_data_without_errors() {
    let f = fixture();
    assert!(reader(&f, None).read_all(NOW).is_empty());
    assert!(installed_providers(&LocalSources::new(&f.home, None, &f.state), None).is_empty());
}

#[test]
fn codex_uses_the_newest_rollout_in_codex_home() {
    let f = fixture();
    let codex = f.home.join("elsewhere-codex");
    let day = codex.join("sessions/2025/12/22");
    write(&day.join("rollout-a.jsonl"), &(codex_line(11) + "\n"));
    write(&day.join("rollout-b.jsonl"), &(codex_line(55) + "\n"));
    write(&day.join("notes.jsonl"), &(codex_line(99) + "\n"));
    write(
        &codex.join("sessions/2025/12/21/rollout-old.jsonl"),
        &(codex_line(1) + "\n"),
    );
    set_age(&day.join("rollout-a.jsonl"), 600);
    set_age(&day.join("notes.jsonl"), 0);
    set_age(&codex.join("sessions/2025/12/21/rollout-old.jsonl"), 1200);
    let found = reader(&f, Some(&codex)).read_all(NOW);
    assert!((used(&found, QuotaProvider::Codex) - 55.0).abs() < 1e-9);
    assert!(reader(&f, None).read_all(NOW).is_empty());
}

#[test]
fn codex_falls_back_to_an_older_file_when_the_newest_has_no_limits() {
    let f = fixture();
    let day = f.home.join(".codex/sessions/2025/12/22");
    write(&day.join("rollout-old.jsonl"), &(codex_line(30) + "\n"));
    write(
        &day.join("rollout-new.jsonl"),
        "{\"type\":\"session_meta\"}\n",
    );
    set_age(&day.join("rollout-old.jsonl"), 900);
    let found = reader(&f, None).read_all(NOW);
    assert!((used(&found, QuotaProvider::Codex) - 30.0).abs() < 1e-9);
}

#[test]
fn only_the_tail_of_a_large_rollout_is_read() {
    let f = fixture();
    let path = f.home.join(".codex/sessions/2025/12/22/rollout-big.jsonl");
    let filler = format!("{}\n", "x".repeat(1023));
    let padding = filler.repeat(usize::try_from(TAIL_BYTES / 1024).expect("size") + 8);
    write(&path, &format!("{}\n{padding}", codex_line(70)));
    assert!(reader(&f, None).read_all(NOW).is_empty());
    let tail = read_tail(&path, TAIL_BYTES).expect("tail");
    assert_eq!(tail.len() as u64, TAIL_BYTES);
    write(&path, &format!("{padding}{}\n", codex_line(70)));
    let found = reader(&f, None).read_all(NOW);
    assert!((used(&found, QuotaProvider::Codex) - 70.0).abs() < 1e-9);
}

#[test]
fn unchanged_files_are_not_read_again() {
    let f = fixture();
    let path = f.home.join(".grok/logs/unified.jsonl");
    let line = |p: u32| {
        format!(
            r#"{{"ts":"2025-12-22T10:40:00Z","msg":"billing: fetched credits config","ctx":{{"config":{{"creditUsagePercent":{p}}}}}}}"#
        )
    };
    write(&path, &(line(10) + "\n"));
    let mut reader = reader(&f, None);
    assert!((used(&reader.read_all(NOW), QuotaProvider::Grok) - 10.0).abs() < 1e-9);
    let reads = reader.file_reads();
    assert!((used(&reader.read_all(NOW), QuotaProvider::Grok) - 10.0).abs() < 1e-9);
    assert_eq!(reader.file_reads(), reads);
    write(&path, &format!("{}\n{}\n", line(10), line(42)));
    assert!((used(&reader.read_all(NOW), QuotaProvider::Grok) - 42.0).abs() < 1e-9);
    assert_eq!(reader.file_reads(), reads + 1);
}

#[test]
fn antigravity_and_claude_capture_are_read_from_their_own_places() {
    let f = fixture();
    let logs = f.home.join(".gemini/antigravity-cli/log");
    write(
        &logs.join("cli-20251222.log"),
        "E1222 10:00:00.1 1 x] Individual quota reached. Resets in 1h.\n",
    );
    write(&logs.join("cli.log"), "I1222 10:30:00.1 1 x] started\n");
    set_age(&logs.join("cli-20251222.log"), 1200);
    let capture = claude_capture_path(&f.state);
    assert!(
        capture_statusline(
            br#"{"rate_limits":{"five_hour":{"used_percentage":12}}}"#,
            &capture,
            NOW
        )
        .expect("capture")
    );
    let found = reader(&f, None).read_all(NOW);
    assert!((used(&found, QuotaProvider::Antigravity) - 100.0).abs() < 1e-9);
    assert!((used(&found, QuotaProvider::Claude) - 12.0).abs() < 1e-9);
    assert_eq!(found[&QuotaProvider::Claude].observed_at, NOW);
}

#[test]
fn statusline_capture_skips_payloads_without_limits() {
    let f = fixture();
    let capture = claude_capture_path(&f.state);
    assert!(!capture_statusline(b"{\"model\":{}}", &capture, NOW).expect("ok"));
    assert!(!capture.exists());
    assert!(!capture_statusline(b"not json", &capture, NOW).expect("ok"));
}

#[test]
fn installed_providers_come_from_config_dirs_or_binaries_on_path() {
    let f = fixture();
    fs::create_dir_all(f.home.join(".claude")).expect("claude");
    fs::create_dir_all(f.home.join(".grok")).expect("grok");
    let bin = f.home.join("bin");
    let agy = wells_test_harness::write_script(&bin, "agy", "exit 0").expect("agy");
    write(&bin.join("gemini"), "not executable");
    let sources = LocalSources::new(&f.home, None, &f.state);
    let found = installed_providers(&sources, Some(bin.as_os_str()));
    assert_eq!(
        found.into_iter().collect::<Vec<_>>(),
        [
            QuotaProvider::Claude,
            QuotaProvider::Antigravity,
            QuotaProvider::Grok
        ]
    );
    assert!(agy.exists());
}

fn hook_env(home: &Path) -> BTreeMap<String, String> {
    BTreeMap::from([("HOME".to_owned(), home.display().to_string())])
}

fn only(env: &BTreeMap<String, String>) -> impl Fn(&str) -> Option<String> + '_ {
    move |key| env.get(key).cloned()
}

fn statusline(command: &str) -> String {
    format!(r#"{{"statusLine":{{"type":"command","command":"{command}","padding":1}}}}"#)
}

#[test]
fn the_hook_chains_the_most_specific_user_statusline() {
    let f = fixture();
    let project = f.home.join("project");
    fs::create_dir_all(&project).expect("project");
    write(
        &f.home.join(".claude/settings.json"),
        &statusline("user.sh"),
    );
    let hook = StatuslineHook {
        wells_bin: PathBuf::from("/w/wells"),
        state_dir: f.state.clone(),
    };
    let chain_of = |argv: Vec<String>| {
        let settings = argv.last().expect("settings").clone();
        let value: serde_json::Value = serde_json::from_str(&settings).expect("json");
        let words = shlex::split(value["statusLine"]["command"].as_str().expect("cmd")).expect("w");
        words
            .iter()
            .position(|w| w == "--chain")
            .and_then(|at| decode_chain(&words[at + 1]))
    };
    let claude = vec!["claude".to_owned()];
    let env = hook_env(&f.home);
    let argv = hook
        .argv_with(&claude, &project, &only(&env))
        .expect("hooked");
    assert_eq!(chain_of(argv).as_deref(), Some("user.sh"));
    write(
        &project.join(".claude/settings.json"),
        &statusline("project.sh"),
    );
    let argv = hook
        .argv_with(&claude, &project, &only(&env))
        .expect("hooked");
    assert_eq!(chain_of(argv).as_deref(), Some("project.sh"));
    write(
        &project.join(".claude/settings.local.json"),
        &statusline("local.sh"),
    );
    let argv = hook
        .argv_with(&claude, &project, &only(&env))
        .expect("hooked");
    assert_eq!(chain_of(argv).as_deref(), Some("local.sh"));
    let other = f.home.join("other");
    fs::create_dir_all(&other).expect("other");
    let mut config_env = env.clone();
    config_env.insert(
        "CLAUDE_CONFIG_DIR".to_owned(),
        f.home.join("nowhere").display().to_string(),
    );
    let argv = hook
        .argv_with(&claude, &other, &only(&config_env))
        .expect("hooked");
    assert_eq!(chain_of(argv), None);
    assert!(
        hook.argv_with(&["codex".to_owned()], &project, &only(&env))
            .is_none()
    );
}

#[test]
fn a_broken_user_settings_file_still_captures_without_chaining() {
    let f = fixture();
    write(&f.home.join(".claude/settings.json"), "{ not json");
    let hook = StatuslineHook {
        wells_bin: PathBuf::from("/w/wells"),
        state_dir: f.state.clone(),
    };
    let argv = hook
        .argv_with(&["claude".to_owned()], &f.home, &only(&hook_env(&f.home)))
        .expect("hooked");
    assert!(argv[2].contains("quota statusline") && !argv[2].contains("--chain"));
}
