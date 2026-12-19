use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DESCRIPTION_MAX_CHARS: usize = 4000;
pub const SUMMARY_MAX_CHARS: usize = 300;
pub const SEARCH_LIMIT: usize = 50;
pub const BRANCH_SLUG_MAX: usize = 40;
pub const DEFAULT_JQL: &str =
    "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusCategory {
    ToDo,
    InProgress,
    Done,
    Unknown,
}

impl StatusCategory {
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        match key {
            "new" => Self::ToDo,
            "indeterminate" => Self::InProgress,
            "done" => Self::Done,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub key: String,
    pub summary: String,
    pub status: String,
    pub category: StatusCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_type: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub description_clipped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
}

impl Issue {
    #[must_use]
    pub fn label(&self) -> String {
        format!("{} · {} · {}", self.key, self.summary, self.status)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transition {
    pub id: String,
    pub name: String,
    pub to_status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Myself {
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

#[must_use]
pub fn clip_chars(raw: &str, max: usize) -> (String, bool) {
    let mut out: String = raw.chars().take(max).collect();
    let clipped = raw.chars().nth(max).is_some();
    if clipped {
        out.push('…');
    }
    (out, clipped)
}

fn adf_text(node: &Value, out: &mut String) {
    if let Some(t) = node.get("text").and_then(Value::as_str) {
        out.push_str(t);
    }
    let kind = node.get("type").and_then(Value::as_str).unwrap_or_default();
    if kind == "hardBreak" {
        out.push('\n');
    }
    if let Some(children) = node.get("content").and_then(Value::as_array) {
        for child in children {
            if out.len() > DESCRIPTION_MAX_CHARS * 4 {
                return;
            }
            adf_text(child, out);
        }
    }
    if matches!(
        kind,
        "paragraph" | "heading" | "listItem" | "codeBlock" | "blockquote"
    ) {
        out.push('\n');
    }
}

#[must_use]
pub fn description_text(value: &Value) -> String {
    let raw = match value {
        Value::String(s) => s.clone(),
        Value::Object(_) => {
            let mut out = String::new();
            adf_text(value, &mut out);
            out
        }
        _ => String::new(),
    };
    let lines: Vec<&str> = raw.lines().map(str::trim_end).collect();
    lines.join("\n").trim().to_owned()
}

pub fn parse_issue(value: &Value) -> Result<Issue, String> {
    let key = value
        .get("key")
        .and_then(text)
        .ok_or("issue without a key")?;
    let fields = value.get("fields").unwrap_or(&Value::Null);
    let status = fields.get("status").unwrap_or(&Value::Null);
    let category = status
        .pointer("/statusCategory/key")
        .and_then(Value::as_str)
        .map_or(StatusCategory::Unknown, StatusCategory::from_key);
    let summary = fields
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (summary, _) = clip_chars(summary, SUMMARY_MAX_CHARS);
    let description = description_text(fields.get("description").unwrap_or(&Value::Null));
    let (description, description_clipped) = clip_chars(&description, DESCRIPTION_MAX_CHARS);
    Ok(Issue {
        key,
        summary,
        status: status
            .get("name")
            .and_then(text)
            .unwrap_or_else(|| "Unknown".to_owned()),
        category,
        assignee: fields.pointer("/assignee/displayName").and_then(text),
        issue_type: fields.pointer("/issuetype/name").and_then(text),
        description,
        description_clipped,
        site: value
            .get("self")
            .and_then(Value::as_str)
            .and_then(|url| url.split_once("/rest/"))
            .map(|(site, _)| site.to_owned())
            .filter(|site| site.starts_with("https://") || site.starts_with("http://")),
    })
}

pub fn parse_issue_list(value: &Value) -> Result<Vec<Issue>, String> {
    let list = value
        .get("issues")
        .or_else(|| value.get("workItems"))
        .unwrap_or(value)
        .as_array()
        .ok_or("the search reply has no issue list")?;
    list.iter().take(SEARCH_LIMIT).map(parse_issue).collect()
}

pub fn parse_transitions(value: &Value) -> Result<Vec<Transition>, String> {
    let list = value
        .get("transitions")
        .and_then(Value::as_array)
        .ok_or("the transitions reply has no list")?;
    Ok(list
        .iter()
        .filter_map(|t| {
            Some(Transition {
                id: t.get("id").and_then(text)?,
                name: t.get("name").and_then(text)?,
                to_status: t.pointer("/to/name").and_then(text).unwrap_or_default(),
            })
        })
        .collect())
}

pub fn parse_myself(value: &Value) -> Result<Myself, String> {
    let display_name = value
        .get("displayName")
        .and_then(text)
        .ok_or("the user reply has no displayName")?;
    Ok(Myself {
        display_name,
        account_id: value.get("accountId").and_then(text),
        name: value.get("name").and_then(text),
    })
}

#[must_use]
pub fn error_messages(value: &Value) -> Option<String> {
    let mut parts: Vec<String> = value
        .get("errorMessages")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(text).collect())
        .unwrap_or_default();
    if let Some(map) = value.get("errors").and_then(Value::as_object) {
        parts.extend(
            map.iter()
                .filter_map(|(k, v)| Some(format!("{k}: {}", v.as_str()?))),
        );
    }
    (!parts.is_empty()).then(|| clip_chars(&parts.join("; "), 300).0)
}

fn key_at(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    if !bytes.get(i)?.is_ascii_uppercase() {
        return None;
    }
    i += 1;
    let project_end = i + bytes[i..]
        .iter()
        .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        .count();
    if project_end == i || bytes.get(project_end) != Some(&b'-') {
        return None;
    }
    let digits = bytes[project_end + 1..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    let end = project_end + 1 + digits;
    let boundary = bytes.get(end).is_none_or(|b| !b.is_ascii_alphanumeric());
    (digits > 0 && boundary).then_some(end)
}

#[must_use]
pub fn extract_issue_key(branch: &str) -> Option<String> {
    let bytes = branch.as_bytes();
    (0..bytes.len()).find_map(|start| {
        let fresh = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let end = fresh.then(|| key_at(bytes, start)).flatten()?;
        Some(branch[start..end].to_owned())
    })
}

#[must_use]
pub fn is_issue_key(raw: &str) -> bool {
    key_at(raw.as_bytes(), 0) == Some(raw.len())
}

#[must_use]
pub fn branch_name(key: &str, summary: &str) -> String {
    let mut slug = String::new();
    for c in summary.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= BRANCH_SLUG_MAX {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        key.to_owned()
    } else {
        format!("{key}-{slug}")
    }
}

#[must_use]
pub fn jql_for_query(query: &str) -> String {
    let query = query.trim();
    if query.is_empty() {
        return DEFAULT_JQL.to_owned();
    }
    let upper = query.to_ascii_uppercase();
    if is_issue_key(&upper) {
        return format!("key = {upper}");
    }
    let escaped: String = query
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .flat_map(|c| match c {
            '"' | '\\' => vec!['\\', c],
            _ => vec![c],
        })
        .collect();
    format!("text ~ \"{escaped}\" ORDER BY updated DESC")
}

#[must_use]
pub fn first_message(issue: &Issue, url: Option<&str>) -> String {
    let mut message = format!("Work on Jira issue {}: {}", issue.key, issue.summary);
    if let Some(url) = url {
        message.push_str(&format!("\nIssue: {url}"));
    }
    message.push_str(&format!("\nStatus: {}", issue.status));
    if !issue.description.is_empty() {
        message.push_str(&format!("\n\nDescription:\n{}", issue.description));
    }
    message
}
