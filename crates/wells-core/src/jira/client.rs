use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};

use super::config::{JiraConfig, default_config_dir, load_config};
use super::http::{HttpRequest, JiraError, Method, http_call};
use super::keychain::Keychain;
use super::model::{
    Issue, Myself, SEARCH_LIMIT, Transition, is_issue_key, jql_for_query, parse_issue,
    parse_issue_list, parse_myself, parse_transitions,
};
use super::run::{ToolError, run_tool};

pub const JIRA_TIMEOUT: Duration = Duration::from_secs(10);
const ACLI_MAX_BYTES: usize = 2 * 1024 * 1024;
const ISSUE_FIELDS: &str = "summary,status,assignee,description,issuetype";
pub const DEDUP_PROPERTY: &str = "wells.dedup";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JiraEnv {
    pub config_dir: Option<PathBuf>,
    pub keychain: Keychain,
    pub search_path: String,
    pub timeout: Duration,
    pub use_acli: bool,
}

impl Default for JiraEnv {
    fn default() -> Self {
        Self {
            config_dir: default_config_dir(),
            keychain: Keychain::default(),
            search_path: std::env::var("PATH").unwrap_or_default(),
            timeout: JIRA_TIMEOUT,
            use_acli: true,
        }
    }
}

impl JiraEnv {
    #[must_use]
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        std::env::split_paths(&self.search_path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(|candidate| {
                candidate
                    .metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            })
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command.env("PATH", &self.search_path).env("NO_COLOR", "1");
        command
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RestAuth {
    curl: PathBuf,
    token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JiraSession {
    pub config: Option<JiraConfig>,
    rest: Option<RestAuth>,
    acli: Option<PathBuf>,
    env: JiraEnv,
}

fn acli_logged_in(env: &JiraEnv, acli: &Path) -> bool {
    let mut command = env.command(acli);
    command.args(["jira", "auth", "status"]);
    run_tool(command, None, env.timeout, 64 * 1024).is_ok_and(|out| out.status.success())
}

fn rest_auth(env: &JiraEnv, config: &JiraConfig) -> Result<RestAuth, JiraError> {
    let token = env
        .keychain
        .read(&config.keychain_account())
        .map_err(JiraError::Failed)?
        .ok_or(JiraError::NoToken)?;
    let curl = env
        .find("curl")
        .ok_or_else(|| JiraError::ToolMissing("curl".to_owned()))?;
    Ok(RestAuth { curl, token })
}

fn validate_key(key: &str) -> Result<(), JiraError> {
    if is_issue_key(key) {
        Ok(())
    } else {
        Err(JiraError::Failed(format!(
            "{key:?} is not a Jira issue key"
        )))
    }
}

impl JiraSession {
    pub fn connect(env: &JiraEnv) -> Result<Self, JiraError> {
        let config = match &env.config_dir {
            Some(dir) => load_config(dir).map_err(JiraError::Failed)?,
            None => None,
        };
        let acli = env
            .use_acli
            .then(|| env.find("acli"))
            .flatten()
            .filter(|acli| acli_logged_in(env, acli));
        let rest = match &config {
            Some(config) => match rest_auth(env, config) {
                Ok(auth) => Some(auth),
                Err(err) if acli.is_none() => return Err(err),
                Err(_) => None,
            },
            None if acli.is_none() => return Err(JiraError::NotConfigured),
            None => None,
        };
        Ok(Self {
            config,
            rest,
            acli,
            env: env.clone(),
        })
    }

    #[must_use]
    pub fn source_label(&self) -> &'static str {
        match (&self.acli, &self.rest) {
            (Some(_), Some(_)) => "acli + REST",
            (Some(_), None) => "acli (read-only)",
            _ => "REST",
        }
    }

    #[must_use]
    pub const fn can_write(&self) -> bool {
        self.rest.is_some()
    }

    #[must_use]
    pub fn browse_url(&self, key: &str) -> Option<String> {
        self.config.as_ref().map(|c| c.browse_url(key))
    }

    fn rest(&self) -> Result<(&JiraConfig, &RestAuth), JiraError> {
        match (&self.config, &self.rest) {
            (Some(config), Some(auth)) => Ok((config, auth)),
            (None, _) => Err(JiraError::NotConfigured),
            (Some(_), None) => Err(JiraError::NoToken),
        }
    }

    fn call(&self, request: &HttpRequest) -> Result<Option<Value>, JiraError> {
        let (config, auth) = self.rest()?;
        http_call(&auth.curl, config, &auth.token, request, self.env.timeout)
    }

    fn call_json(&self, request: &HttpRequest) -> Result<Value, JiraError> {
        self.call(request)?
            .ok_or_else(|| JiraError::Failed("empty reply".to_owned()))
    }

    fn acli_json(&self, args: &[&str]) -> Result<Value, JiraError> {
        let acli = self.acli.as_ref().ok_or(JiraError::NotConfigured)?;
        let mut command = self.env.command(acli);
        command.args(args);
        let out = match run_tool(command, None, self.env.timeout, ACLI_MAX_BYTES) {
            Ok(out) => out,
            Err(ToolError::TimedOut(after)) => return Err(JiraError::TimedOut(after.as_secs())),
            Err(ToolError::NotFound) => return Err(JiraError::ToolMissing("acli".to_owned())),
            Err(ToolError::Failed(m)) => return Err(JiraError::Failed(m)),
        };
        if !out.status.success() {
            return Err(JiraError::Failed(format!(
                "acli: {}",
                out.first_error_line()
            )));
        }
        serde_json::from_str(&out.stdout_text())
            .map_err(|err| JiraError::Failed(format!("acli printed no JSON: {err}")))
    }

    fn with_fallback<T>(
        &self,
        acli: impl FnOnce() -> Result<T, JiraError>,
        rest: impl FnOnce() -> Result<T, JiraError>,
    ) -> Result<T, JiraError> {
        if self.acli.is_none() {
            return rest();
        }
        match acli() {
            Ok(value) => Ok(value),
            Err(err) if self.rest.is_none() => Err(err),
            Err(_) => rest(),
        }
    }

    pub fn search(&self, query: &str) -> Result<Vec<Issue>, JiraError> {
        let jql = jql_for_query(query);
        let limit = SEARCH_LIMIT.to_string();
        self.with_fallback(
            || {
                let value = self.acli_json(&[
                    "jira", "workitem", "search", "--jql", &jql, "--limit", &limit, "--json",
                ])?;
                parse_issue_list(&value).map_err(JiraError::Failed)
            },
            || {
                let (config, _) = self.rest()?;
                let request = HttpRequest::get(config.flavor.search_path())
                    .param("jql", &jql)
                    .param("maxResults", &limit)
                    .param("fields", ISSUE_FIELDS);
                parse_issue_list(&self.call_json(&request)?).map_err(JiraError::Failed)
            },
        )
    }

    pub fn issue(&self, key: &str) -> Result<Issue, JiraError> {
        validate_key(key)?;
        self.with_fallback(
            || {
                parse_issue(&self.acli_json(&["jira", "workitem", "view", key, "--json"])?)
                    .map_err(JiraError::Failed)
            },
            || {
                let (config, _) = self.rest()?;
                let path = format!("{}/issue/{key}", config.flavor.read_api());
                let request = HttpRequest::get(path).param("fields", ISSUE_FIELDS);
                parse_issue(&self.call_json(&request)?).map_err(JiraError::Failed)
            },
        )
    }

    pub fn myself(&self) -> Result<Myself, JiraError> {
        parse_myself(&self.call_json(&HttpRequest::get("/rest/api/2/myself"))?)
            .map_err(JiraError::Failed)
    }

    pub fn transitions(&self, key: &str) -> Result<Vec<Transition>, JiraError> {
        validate_key(key)?;
        let request = HttpRequest::get(format!("/rest/api/2/issue/{key}/transitions"));
        parse_transitions(&self.call_json(&request)?).map_err(JiraError::Failed)
    }

    pub fn assign(&self, key: &str, me: &Myself) -> Result<(), JiraError> {
        validate_key(key)?;
        let body = match (&me.account_id, &me.name) {
            (Some(id), _) => json!({ "accountId": id }),
            (None, Some(name)) => json!({ "name": name }),
            (None, None) => return Err(JiraError::Failed("your Jira user has no id".to_owned())),
        };
        self.call(&HttpRequest::send(
            Method::Put,
            format!("/rest/api/2/issue/{key}/assignee"),
            body,
        ))
        .map(|_| ())
    }

    pub fn transition(&self, key: &str, id: &str) -> Result<(), JiraError> {
        validate_key(key)?;
        let body = json!({ "transition": { "id": id } });
        self.call(&HttpRequest::send(
            Method::Post,
            format!("/rest/api/2/issue/{key}/transitions"),
            body,
        ))
        .map(|_| ())
    }

    pub fn comment(&self, key: &str, text: &str, dedup: &str) -> Result<(), JiraError> {
        validate_key(key)?;
        let body = json!({
            "body": text,
            "properties": [{ "key": DEDUP_PROPERTY, "value": { "id": dedup } }],
        });
        self.call(&HttpRequest::send(
            Method::Post,
            format!("/rest/api/2/issue/{key}/comment"),
            body,
        ))
        .map(|_| ())
    }

    pub fn has_comment(&self, key: &str, text: &str, dedup: &str) -> Result<bool, JiraError> {
        validate_key(key)?;
        let request = HttpRequest::get(format!("/rest/api/2/issue/{key}/comment"))
            .param("orderBy", "-created")
            .param("maxResults", "50")
            .param("expand", "properties");
        let value = self.call_json(&request)?;
        let comments = value
            .get("comments")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(comments.iter().any(|c| comment_matches(c, text, dedup)))
    }
}

fn comment_matches(comment: &Value, text: &str, dedup: &str) -> bool {
    let tagged = comment
        .get("properties")
        .and_then(Value::as_array)
        .is_some_and(|props| {
            props.iter().any(|p| {
                p.get("key").and_then(Value::as_str) == Some(DEDUP_PROPERTY)
                    && p.pointer("/value/id").and_then(Value::as_str) == Some(dedup)
            })
        });
    tagged || comment.get("body").and_then(Value::as_str).map(str::trim) == Some(text.trim())
}

#[must_use]
pub fn acli_state(env: &JiraEnv) -> Option<bool> {
    let acli = env.find("acli")?;
    Some(acli_logged_in(env, &acli))
}

pub fn verify_token(env: &JiraEnv, config: &JiraConfig, token: &str) -> Result<Myself, JiraError> {
    let curl = env
        .find("curl")
        .ok_or_else(|| JiraError::ToolMissing("curl".to_owned()))?;
    let request = HttpRequest::get("/rest/api/2/myself");
    let value = http_call(&curl, config, token, &request, env.timeout)?
        .ok_or_else(|| JiraError::Failed("empty reply".to_owned()))?;
    parse_myself(&value).map_err(JiraError::Failed)
}
