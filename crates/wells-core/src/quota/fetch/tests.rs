use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wells_test_harness::{FakeHttpServer, FakeResponse, TestSandbox, write_script};

use super::*;
use crate::quota::{QuotaSource, QuotaWindow, WindowKind, encode_chain};

const NOW: i64 = 1_766_400_000;
const FUTURE_MS: i64 = 1_900_000_000_000;

#[derive(Default)]
struct FakeKeychain {
    items: BTreeMap<String, String>,
    calls: Mutex<Vec<String>>,
}

impl FakeKeychain {
    fn with(service: &str, secret: &str) -> Self {
        Self {
            items: BTreeMap::from([(service.to_owned(), secret.to_owned())]),
            calls: Mutex::default(),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls").clone()
    }
}

impl CredentialStore for FakeKeychain {
    fn generic_password(
        &self,
        service: &str,
        _account: Option<&str>,
    ) -> Result<Option<String>, String> {
        self.calls.lock().expect("calls").push(service.to_owned());
        Ok(self.items.get(service).cloned())
    }
}

struct Fixture {
    sandbox: TestSandbox,
    home: PathBuf,
}

fn fixture() -> Fixture {
    let sandbox = TestSandbox::new().expect("sandbox");
    let home = sandbox.root_dir().join("home");
    std::fs::create_dir_all(&home).expect("home");
    Fixture { sandbox, home }
}

fn env_with(home: &Path, keychain: Arc<FakeKeychain>, server: Option<&FakeHttpServer>) -> FetchEnv {
    let base = server.map_or_else(|| "http://127.0.0.1:9".to_owned(), FakeHttpServer::base_url);
    FetchEnv {
        home: home.to_path_buf(),
        search_path: None,
        curl: PathBuf::from("/usr/bin/curl"),
        endpoints: Endpoints {
            claude_usage: format!("{base}/api/oauth/usage"),
            gemini_base: base.clone(),
            cursor_usage: format!("{base}/api/usage-summary"),
        },
        keychain,
        timeout: Duration::from_secs(5),
    }
}

fn local(provider: QuotaProvider, observed_at: i64) -> BTreeMap<QuotaProvider, QuotaSnapshot> {
    BTreeMap::from([(
        provider,
        QuotaSnapshot {
            provider,
            windows: vec![QuotaWindow {
                kind: WindowKind::FiveHour,
                used_percent: 1.0,
                resets_at: None,
            }],
            observed_at,
            source: QuotaSource::Local,
            plan: None,
        },
    )])
}

#[test]
fn default_settings_never_read_credentials_or_contact_anyone() {
    let f = fixture();
    let keychain = Arc::new(FakeKeychain::with("Claude Code-credentials", "{}"));
    let mut env = env_with(&f.home, Arc::clone(&keychain), None);
    env.curl = PathBuf::from("/nonexistent/curl");
    let settings: FetchSettings = serde_json::from_str("{}").expect("settings");
    assert_eq!(settings, FetchSettings::default());
    assert!(!settings.any());
    let mut scheduler = FetchScheduler::default();
    let outcomes = fetch_due(&env, &settings, &mut scheduler, &BTreeMap::new(), NOW);
    assert!(outcomes.is_empty());
    assert!(keychain.calls().is_empty());
    assert_eq!(scheduler, FetchScheduler::default());
}

#[test]
fn only_known_providers_can_be_switched_on() {
    let mut settings = FetchSettings::default();
    settings.set(QuotaProvider::Grok, true);
    assert!(!settings.any());
    settings.set(QuotaProvider::Claude, true);
    assert!(settings.is_enabled(QuotaProvider::Claude));
    settings.set(QuotaProvider::Claude, false);
    assert!(!settings.any());
    assert!(disclosure(QuotaProvider::Grok).is_none());
    for provider in FETCHABLE {
        let d = disclosure(provider).expect("disclosure");
        assert!(!d.credential.is_empty() && !d.contacts.is_empty());
    }
}

#[test]
fn fetches_wait_for_missing_or_stale_local_data_and_the_interval() {
    let mut settings = FetchSettings::default();
    settings.set(QuotaProvider::Codex, true);
    let mut scheduler = FetchScheduler::default();
    let fresh = local(QuotaProvider::Codex, NOW - 60);
    assert!(due_providers(&settings, &scheduler, &fresh, NOW).is_empty());
    let stale = local(QuotaProvider::Codex, NOW - STALE_AFTER_SECS - 1);
    assert_eq!(
        due_providers(&settings, &scheduler, &stale, NOW),
        [QuotaProvider::Codex]
    );
    scheduler.record(QuotaProvider::Codex, NOW, None);
    assert!(!scheduler.is_due(QuotaProvider::Codex, NOW + MIN_FETCH_INTERVAL_SECS - 1));
    assert!(scheduler.is_due(QuotaProvider::Codex, NOW + MIN_FETCH_INTERVAL_SECS));
}

#[test]
fn failures_back_off_and_login_errors_wait_an_hour() {
    let mut scheduler = FetchScheduler::default();
    let network = FetchError::Network("x".to_owned());
    scheduler.record(QuotaProvider::Gemini, NOW, Some(&network));
    assert!(!scheduler.is_due(QuotaProvider::Gemini, NOW + 2 * MIN_FETCH_INTERVAL_SECS - 1));
    assert!(scheduler.is_due(QuotaProvider::Gemini, NOW + 2 * MIN_FETCH_INTERVAL_SECS));
    scheduler.record(QuotaProvider::Gemini, NOW, Some(&FetchError::RateLimited));
    assert!(!scheduler.is_due(QuotaProvider::Gemini, NOW + 4 * MIN_FETCH_INTERVAL_SECS - 1));
    for _ in 0..10 {
        scheduler.record(QuotaProvider::Gemini, NOW, Some(&network));
    }
    assert!(scheduler.is_due(QuotaProvider::Gemini, NOW + MAX_BACKOFF_SECS));
    scheduler.record(QuotaProvider::Claude, NOW, Some(&FetchError::ReLogin));
    assert!(!scheduler.is_due(QuotaProvider::Claude, NOW + MAX_BACKOFF_SECS - 1));
    scheduler.record(QuotaProvider::Gemini, NOW, None);
    assert!(scheduler.is_due(QuotaProvider::Gemini, NOW + MIN_FETCH_INTERVAL_SECS));
}

fn claude_creds(expires_ms: i64) -> String {
    format!(r#"{{"claudeAiOauth":{{"accessToken":"tok-claude","expiresAt":{expires_ms}}}}}"#)
}

#[test]
fn claude_fetch_sends_the_oauth_beta_header_and_parses_the_reply() {
    let f = fixture();
    let server = FakeHttpServer::start(|_| {
        FakeResponse::json(
            200,
            r#"{"five_hour":{"utilization":40,"resets_at":"2025-12-22T13:40:00Z"},"seven_day":{"utilization":10,"resets_at":null}}"#,
        )
    })
    .expect("server");
    let keychain = Arc::new(FakeKeychain::with(
        "Claude Code-credentials",
        &claude_creds(FUTURE_MS),
    ));
    let env = env_with(&f.home, Arc::clone(&keychain), Some(&server));
    let snap = fetch_provider(&env, QuotaProvider::Claude, NOW).expect("fetched");
    assert_eq!(snap.source, QuotaSource::Api);
    assert!((snap.windows[0].used_percent - 40.0).abs() < 1e-9);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path(), "/api/oauth/usage");
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer tok-claude")
    );
    assert_eq!(
        requests[0].header("anthropic-beta"),
        Some("oauth-2025-04-20")
    );
    assert_eq!(keychain.calls(), ["Claude Code-credentials"]);
}

#[test]
fn claude_401_asks_for_a_relogin_and_expired_tokens_are_never_sent() {
    let f = fixture();
    let server = FakeHttpServer::start(|_| FakeResponse::json(401, "{}")).expect("server");
    let creds = f.home.join(".claude/.credentials.json");
    std::fs::create_dir_all(creds.parent().expect("dir")).expect("mkdir");
    std::fs::write(&creds, claude_creds(FUTURE_MS)).expect("creds");
    let keychain = Arc::new(FakeKeychain::default());
    let env = env_with(&f.home, Arc::clone(&keychain), Some(&server));
    assert_eq!(
        fetch_provider(&env, QuotaProvider::Claude, NOW),
        Err(FetchError::ReLogin)
    );
    assert!(keychain.calls().is_empty());
    std::fs::write(&creds, claude_creds(1_000)).expect("expired");
    assert_eq!(
        fetch_provider(&env, QuotaProvider::Claude, NOW),
        Err(FetchError::ReLogin)
    );
    assert_eq!(server.requests().len(), 1);
    std::fs::remove_file(&creds).expect("rm");
    assert_eq!(
        fetch_provider(&env, QuotaProvider::Claude, NOW),
        Err(FetchError::NoCredentials)
    );
}

#[test]
fn gemini_fetch_finds_the_project_then_reads_quota() {
    let f = fixture();
    let creds = f.home.join(".gemini/oauth_creds.json");
    std::fs::create_dir_all(creds.parent().expect("dir")).expect("mkdir");
    std::fs::write(
        &creds,
        format!(r#"{{"access_token":"tok-gem","expiry_date":{FUTURE_MS}}}"#),
    )
    .expect("creds");
    let server = FakeHttpServer::start(|req| match req.path() {
        "/v1internal:loadCodeAssist" => {
            FakeResponse::json(200, r#"{"cloudaicompanionProject":"proj-7"}"#)
        }
        "/v1internal:retrieveUserQuota" => FakeResponse::json(
            200,
            r#"{"buckets":[{"modelId":"gemini-2.5-pro","remainingFraction":0.4,"resetTime":"2025-12-23T00:00:00Z"}]}"#,
        ),
        _ => FakeResponse::json(404, "{}"),
    })
    .expect("server");
    let env = env_with(&f.home, Arc::new(FakeKeychain::default()), Some(&server));
    let snap = fetch_provider(&env, QuotaProvider::Gemini, NOW).expect("fetched");
    assert!((snap.windows[0].used_percent - 60.0).abs() < 1e-9);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].header("authorization"), Some("Bearer tok-gem"));
    let body: serde_json::Value = serde_json::from_str(&requests[1].body).expect("body");
    assert_eq!(body["project"], "proj-7");
}

#[test]
fn cursor_fetch_sends_bearer_and_session_cookie() {
    let f = fixture();
    let payload = encode_chain(r#"{"sub":"auth0|user_ABC123","exp":1900000000}"#);
    let token = format!("eyJhbGciOiJIUzI1NiJ9.{payload}.sig");
    let server = FakeHttpServer::start(|_| {
        FakeResponse::json(
            200,
            r#"{"billingCycleEnd":"2026-01-01T00:00:00Z","membershipType":"pro","individualUsage":{"plan":{"used":100,"limit":400}}}"#,
        )
    })
    .expect("server");
    let keychain = Arc::new(FakeKeychain::with("cursor-access-token", &token));
    let env = env_with(&f.home, keychain, Some(&server));
    let snap = fetch_provider(&env, QuotaProvider::Cursor, NOW).expect("fetched");
    assert!((snap.windows[0].used_percent - 25.0).abs() < 1e-9);
    let requests = server.requests();
    assert_eq!(
        requests[0].header("cookie"),
        Some(format!("WorkosCursorSessionToken=user_ABC123%3A%3A{token}").as_str())
    );
    assert!(cursor_cookie("not-a-jwt").is_none());
}

#[test]
fn codex_is_asked_through_a_fake_app_server() {
    let f = fixture();
    let bin = f.sandbox.root_dir().join("fakebin");
    let log = f.sandbox.root_dir().join("codex-in.txt");
    write_script(
        &bin,
        "codex",
        &format!(
            "[ \"$1\" = app-server ] || exit 9\nwhile read -r line; do\n  printf '%s\\n' \"$line\" >> '{}'\n  case \"$line\" in\n    *'\"id\":1'*) echo '{{\"id\":1,\"result\":{{}}}}' ;;\n    *'\"id\":2'*) echo 'log noise'; echo '{{\"id\":2,\"result\":{{\"rateLimits\":{{\"primary\":{{\"usedPercent\":30,\"windowDurationMins\":300,\"resetsAt\":1766410000}}}}}}}}' ;;\n  esac\ndone",
            log.display()
        ),
    )
    .expect("fake codex");
    let mut env = env_with(&f.home, Arc::new(FakeKeychain::default()), None);
    env.search_path = Some(bin.into_os_string());
    let snap = fetch_provider(&env, QuotaProvider::Codex, NOW).expect("fetched");
    assert!((snap.windows[0].used_percent - 30.0).abs() < 1e-9);
    let sent = std::fs::read_to_string(&log).expect("log");
    assert!(sent.contains("initialize") && sent.contains("account/rateLimits/read"));
}

#[test]
fn agy_usage_output_and_login_failures() {
    let f = fixture();
    let bin = f.sandbox.root_dir().join("fakebin");
    write_script(
        &bin,
        "agy",
        "[ \"$1\" = usage ] || exit 9\necho '5-hour limit: 10% used (resets in 1h)'\necho 'Weekly limit: 70% remaining'",
    )
    .expect("fake agy");
    let mut env = env_with(&f.home, Arc::new(FakeKeychain::default()), None);
    env.search_path = Some(bin.clone().into_os_string());
    let snap = fetch_provider(&env, QuotaProvider::Antigravity, NOW).expect("fetched");
    assert_eq!(snap.windows.len(), 2);
    write_script(&bin, "agy", "echo 'Please log in first' >&2\nexit 1").expect("agy");
    assert_eq!(
        fetch_provider(&env, QuotaProvider::Antigravity, NOW),
        Err(FetchError::ReLogin)
    );
    env.search_path = None;
    assert_eq!(
        fetch_provider(&env, QuotaProvider::Antigravity, NOW),
        Err(FetchError::ToolMissing("agy".to_owned()))
    );
}

#[test]
fn curl_config_carries_headers_and_body_off_the_command_line() {
    let spec = gemini_quota_request("https://x.test/", "secret", Some("p"));
    let config = curl_config(&spec, Duration::from_secs(7));
    assert!(config.contains("url = \"https://x.test/v1internal:retrieveUserQuota\""));
    assert!(config.contains("header = \"Authorization: Bearer secret\""));
    assert!(config.contains("data-binary = \"{\\\"project\\\":\\\"p\\\"}\""));
    assert!(config.contains("max-time = 7"));
    assert_eq!(claude_request("u", "t").headers.len(), 3);
    assert_eq!(gemini_load_request("b", "t").method, "POST");
    assert!(
        cursor_request("u", "t")
            .headers
            .iter()
            .all(|(k, _)| k != "Cookie")
    );
    assert_eq!(codex_rpc_lines().len(), 3);
}
