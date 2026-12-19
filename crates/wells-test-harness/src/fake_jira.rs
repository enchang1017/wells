//! Stateful fake Jira REST site, fake `security` Keychain and fake `acli` for F58 tests.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};

use crate::fake_http::{FakeHttpServer, FakeResponse, RecordedRequest};
use crate::stub_exec::write_script;

pub const FAKE_JIRA_TOKEN: &str = "tok-ada-123";
pub const FAKE_JIRA_ME: &str = "Ada Lovelace";

#[derive(Debug, Clone, Default)]
pub struct JiraKnobs {
    pub deny_writes: bool,
    pub comment_delay: Duration,
    pub delay_all: Duration,
    pub expected_auth: Option<String>,
}

#[derive(Debug, Default)]
struct JiraState {
    issues: Vec<Value>,
    comments: Vec<(String, Value)>,
    knobs: JiraKnobs,
}

pub struct FakeJira {
    server: FakeHttpServer,
    state: Arc<Mutex<JiraState>>,
}

fn issue(key: &str, summary: &str, status: &str, category: &str, assignee: Option<&str>) -> Value {
    json!({
        "key": key,
        "fields": {
            "summary": summary,
            "status": {"name": status, "statusCategory": {"key": category}},
            "assignee": assignee.map(|name| json!({"displayName": name})),
            "issuetype": {"name": "Task"},
            "description": format!("Details for {key}.\nSecond line."),
        }
    })
}

fn seed() -> Vec<Value> {
    vec![
        issue(
            "AB-1",
            "Fix login crash",
            "In Progress",
            "indeterminate",
            Some(FAKE_JIRA_ME),
        ),
        issue("AB-2", "Add dark mode", "To Do", "new", None),
        issue("AB-3", "Old cleanup", "Done", "done", Some(FAKE_JIRA_ME)),
    ]
}

fn ok(body: &Value) -> FakeResponse {
    FakeResponse::json(200, body.to_string())
}

fn status_of(issue: &Value) -> (&str, &str) {
    (
        issue
            .pointer("/fields/status/name")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        issue
            .pointer("/fields/status/statusCategory/key")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )
}

impl JiraState {
    fn find(&mut self, key: &str) -> Option<&mut Value> {
        self.issues.iter_mut().find(|i| i["key"] == key)
    }

    fn search(&self, jql: &str) -> Value {
        let matches = |issue: &Value| {
            if let Some(key) = jql.strip_prefix("key = ") {
                return issue["key"] == key;
            }
            if let Some(text) = jql.strip_prefix("text ~ \"") {
                let text = text.split('"').next().unwrap_or_default().to_lowercase();
                let summary = issue
                    .pointer("/fields/summary")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                return summary.to_lowercase().contains(&text);
            }
            let mine = issue
                .pointer("/fields/assignee/displayName")
                .and_then(Value::as_str)
                == Some(FAKE_JIRA_ME);
            mine && status_of(issue).1 != "done"
        };
        let found: Vec<Value> = self.issues.iter().filter(|i| matches(i)).cloned().collect();
        json!({"issues": found})
    }

    fn handle(&mut self, request: &RecordedRequest) -> FakeResponse {
        if let Some(expected) = &self.knobs.expected_auth
            && request.header("authorization") != Some(expected.as_str())
        {
            return FakeResponse::json(
                401,
                r#"{"errorMessages":["Client must be authenticated"]}"#,
            );
        }
        let write = request.method != "GET";
        if write && self.knobs.deny_writes {
            return FakeResponse::json(
                403,
                r#"{"errorMessages":["You do not have permission to edit this issue"]}"#,
            );
        }
        let path = request.path().to_owned();
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match (request.method.as_str(), parts.as_slice()) {
            ("GET", ["rest", "api", "2", "myself"]) => {
                ok(&json!({"displayName": FAKE_JIRA_ME, "accountId": "acc-ada", "name": "ada"}))
            }
            ("GET", ["rest", "api", "3", "search", "jql"] | ["rest", "api", "2", "search"]) => {
                ok(&self.search(&request.query("jql").unwrap_or_default()))
            }
            ("GET", ["rest", "api", _, "issue", key]) => match self.find(key) {
                Some(issue) => ok(issue),
                None => FakeResponse::json(404, r#"{"errorMessages":["Issue does not exist"]}"#),
            },
            (_, ["rest", "api", "2", "issue", key, rest]) => self.issue_action(request, key, rest),
            _ => FakeResponse::json(404, r#"{"errorMessages":["no such endpoint"]}"#),
        }
    }

    fn issue_action(&mut self, request: &RecordedRequest, key: &str, action: &str) -> FakeResponse {
        let body: Value = serde_json::from_str(&request.body).unwrap_or(Value::Null);
        if self.find(key).is_none() {
            return FakeResponse::json(404, r#"{"errorMessages":["Issue does not exist"]}"#);
        }
        match (request.method.as_str(), action) {
            ("GET", "transitions") => ok(&json!({"transitions": [
                {"id": "21", "name": "Start progress", "to": {"name": "In Progress"}},
                {"id": "31", "name": "Resolve", "to": {"name": "Done"}}
            ]})),
            ("POST", "transitions") => {
                let (name, category) = match body.pointer("/transition/id").and_then(Value::as_str)
                {
                    Some("21") => ("In Progress", "indeterminate"),
                    Some("31") => ("Done", "done"),
                    _ => return FakeResponse::json(400, r#"{"errorMessages":["bad transition"]}"#),
                };
                if let Some(issue) = self.find(key) {
                    issue["fields"]["status"] =
                        json!({"name": name, "statusCategory": {"key": category}});
                }
                FakeResponse::json(204, "")
            }
            ("PUT", "assignee") => {
                if let Some(issue) = self.find(key) {
                    issue["fields"]["assignee"] = json!({"displayName": FAKE_JIRA_ME});
                }
                FakeResponse::json(204, "")
            }
            ("POST", "comment") => {
                self.comments.push((key.to_owned(), body.clone()));
                FakeResponse {
                    delay: self.knobs.comment_delay,
                    ..FakeResponse::json(201, json!({"id": "1"}).to_string())
                }
            }
            ("GET", "comment") => {
                let list: Vec<Value> = self
                    .comments
                    .iter()
                    .filter(|(k, _)| k == key)
                    .map(|(_, c)| c.clone())
                    .collect();
                ok(&json!({"comments": list}))
            }
            _ => FakeResponse::json(405, "{}"),
        }
    }
}

impl FakeJira {
    pub fn start() -> Result<Self> {
        let state = Arc::new(Mutex::new(JiraState {
            issues: seed(),
            ..JiraState::default()
        }));
        let shared = Arc::clone(&state);
        let server = FakeHttpServer::start(move |request| {
            let Ok(mut state) = shared.lock() else {
                return FakeResponse::json(500, "{}");
            };
            let delay = state.knobs.delay_all;
            let mut response = state.handle(request);
            response.delay += delay;
            response
        })?;
        Ok(Self { server, state })
    }

    pub fn base_url(&self) -> String {
        self.server.base_url()
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.server.requests()
    }

    pub fn writes(&self) -> Vec<RecordedRequest> {
        self.requests()
            .into_iter()
            .filter(|r| r.method != "GET")
            .collect()
    }

    pub fn set_knobs(&self, knobs: JiraKnobs) {
        if let Ok(mut state) = self.state.lock() {
            state.knobs = knobs;
        }
    }

    pub fn comments(&self, key: &str) -> Vec<Value> {
        self.state
            .lock()
            .map(|s| {
                s.comments
                    .iter()
                    .filter(|(k, _)| k == key)
                    .map(|(_, c)| c.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn issue(&self, key: &str) -> Option<Value> {
        self.state.lock().ok()?.find(key).cloned()
    }
}

const FAKE_SECURITY: &str = r#"store="${0%/*}/keychain.db"
log="${0%/*}/security.log"
printf '%s\n' "$*" >> "$log"
cmd="$1"
if [ "$cmd" = "-i" ]; then
  read -r line
  printf 'stdin %s\n' "${line%% -w *}" >> "$log"
  acct=$(printf '%s' "$line" | /usr/bin/sed -n 's/.* -a "\([^"]*\)".*/\1/p')
  tok=$(printf '%s' "$line" | /usr/bin/sed -n 's/.* -w "\([^"]*\)".*/\1/p')
  /usr/bin/grep -v "^$acct	" "$store" > "$store.tmp" 2>/dev/null
  printf '%s\t%s\n' "$acct" "$tok" >> "$store.tmp"
  /bin/mv "$store.tmp" "$store"
  exit 0
fi
acct=""
while [ $# -gt 0 ]; do
  if [ "$1" = "-a" ]; then acct="$2"; fi
  shift
done
line=$(/usr/bin/grep "^$acct	" "$store" 2>/dev/null)
case "$cmd" in
  find-generic-password)
    [ -n "$line" ] || exit 44
    printf '%s\n' "${line#*	}" ;;
  delete-generic-password)
    [ -n "$line" ] || exit 44
    /usr/bin/grep -v "^$acct	" "$store" > "$store.tmp"; /bin/mv "$store.tmp" "$store" ;;
  *) exit 2 ;;
esac
"#;

pub fn write_fake_security(dir: &Path) -> Result<PathBuf> {
    write_script(dir, "security", FAKE_SECURITY)
}
