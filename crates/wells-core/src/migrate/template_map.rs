use std::path::{Path, PathBuf};

use super::paths::{MigrateEnv, read_optional};
use super::plan::{Change, Group, ItemStatus, PlanItem};
use crate::templates::{TemplateScope, parse_markdown_template, validate_template_name};

const SHELL_SYNTAX: &[char] = &['|', ';', '&', '$', '`', '<', '>', '(', ')', '\n', '*', '?'];
const KNOWN_KEYS: &[&str] = &["name", "description", "command"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct HerdrTemplate {
    pub description: Option<String>,
    pub command: Option<CommandSpec>,
    pub unknown: Vec<String>,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CommandSpec {
    Line(String),
    List(Vec<String>),
}

pub(super) fn plan(env: &MigrateEnv) -> Vec<PlanItem> {
    let dir = env.herdr.core_dir.join("templates");
    let mut files: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "md") && path.is_file())
            .collect(),
        Err(_) => return Vec::new(),
    };
    files.sort();
    files
        .iter()
        .map(|path| plan_file(path, &env.wells.templates_dir))
        .collect()
}

fn plan_file(path: &Path, wells_dir: &Path) -> PlanItem {
    let name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let item = PlanItem::new(Group::Templates, name.clone(), path.display().to_string());
    if validate_template_name(&name).is_err() {
        return item.status(
            ItemStatus::Unsupported,
            "file name is not a valid Wells template name (letters, digits, . _ -)",
        );
    }
    let raw = match read_optional(path) {
        Ok(Some(raw)) => raw,
        Ok(None) => return item.status(ItemStatus::Unsupported, "file disappeared"),
        Err(err) => return item.status(ItemStatus::Unsupported, err),
    };
    let target = wells_dir.join(format!("{name}.md"));
    let item = item.target(target.display().to_string());
    match convert(&name, &raw, &target) {
        Ok((contents, dropped)) => classify(item, &name, contents, dropped, wells_dir, &target),
        Err(reason) => item.status(ItemStatus::Unsupported, reason),
    }
}

fn classify(
    item: PlanItem,
    name: &str,
    contents: String,
    dropped: Vec<String>,
    wells_dir: &Path,
    target: &Path,
) -> PlanItem {
    if wells_dir.join(format!("{name}.json")).exists() {
        return item.status(
            ItemStatus::Conflict,
            format!("a Wells JSON template `{name}.json` already exists; rename one of them"),
        );
    }
    let change = Change::File {
        path: target.to_path_buf(),
        contents: contents.clone(),
    };
    match read_optional(target) {
        Ok(Some(existing)) if existing == contents => item.status(
            ItemStatus::AlreadyPresent,
            "the same Wells template already exists",
        ),
        Ok(Some(_)) => item
            .status(
                ItemStatus::Conflict,
                "a different Wells template with this name exists (--overwrite replaces it and keeps a backup)",
            )
            .overwritable()
            .change(change),
        Ok(None) => {
            let mut reason = "Wells template; the instructions and your task go to the agent as its last argument".to_owned();
            if !dropped.is_empty() {
                reason.push_str(&format!("; dropped fields: {}", dropped.join(", ")));
            }
            item.status(ItemStatus::Import, reason).change(change)
        }
        Err(err) => item.status(ItemStatus::Conflict, err),
    }
}

pub(super) fn convert(
    name: &str,
    raw: &str,
    target: &Path,
) -> Result<(String, Vec<String>), String> {
    let parsed = parse_herdr_template(raw)?;
    let argv = match parsed.command.as_ref() {
        None => return Err("no `command` in the frontmatter".to_owned()),
        Some(CommandSpec::Line(line)) => command_argv(line)?,
        Some(CommandSpec::List(items)) if items.iter().all(|item| !item.trim().is_empty()) => {
            items.clone()
        }
        Some(CommandSpec::List(_)) => return Err("`command` list has an empty entry".to_owned()),
    };
    if argv.is_empty() {
        return Err("`command` is empty".to_owned());
    }
    let contents = render_wells_template(name, parsed.description.as_deref(), &argv, &parsed.body);
    let check = parse_markdown_template(
        &contents,
        name,
        TemplateScope::Personal,
        target.to_path_buf(),
    )
    .map_err(|err| format!("could not express it as a Wells template: {err}"))?;
    if check.command.as_deref() != Some(argv.as_slice()) || check.body != parsed.body.trim() {
        return Err("could not express it as a Wells template without changing it".to_owned());
    }
    Ok((contents, parsed.unknown))
}

pub(super) fn command_argv(line: &str) -> Result<Vec<String>, String> {
    if line.contains(SHELL_SYNTAX) {
        return Err(
            "`command` uses shell syntax (pipes, variables, globs or redirects); wrap it in a script and point a Wells template at it"
                .to_owned(),
        );
    }
    let words = shlex::split(line).ok_or_else(|| "`command` has unbalanced quotes".to_owned())?;
    let env_count = words
        .iter()
        .take_while(|word| is_env_assignment(word))
        .count();
    if env_count == words.len() {
        return Err("`command` names no program".to_owned());
    }
    if env_count == 0 {
        return Ok(words);
    }
    Ok(std::iter::once("/usr/bin/env".to_owned())
        .chain(words)
        .collect())
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

pub(super) fn render_wells_template(
    name: &str,
    description: Option<&str>,
    argv: &[String],
    body: &str,
) -> String {
    let mut out = format!("---\nname: {}\n", quote(name));
    if let Some(description) = description.filter(|d| !d.trim().is_empty()) {
        out.push_str(&format!("description: {}\n", quote(description.trim())));
    }
    out.push_str("command:\n");
    for arg in argv {
        out.push_str(&format!("  - {}\n", quote(arg)));
    }
    out.push_str("---\n\n");
    let body = body.trim();
    if !body.is_empty() {
        out.push_str(body);
        out.push('\n');
    }
    out
}

pub(super) fn parse_herdr_template(raw: &str) -> Result<HerdrTemplate, String> {
    let text = raw
        .strip_prefix('\u{feff}')
        .unwrap_or(raw)
        .replace("\r\n", "\n");
    let Some(rest) = text.strip_prefix("---\n") else {
        return Ok(HerdrTemplate {
            body: text.trim().to_owned(),
            ..HerdrTemplate::default()
        });
    };
    let (front, body) = match rest.find("\n---") {
        Some(idx) => {
            let after = &rest[idx + 4..];
            let body = after.split_once('\n').map_or("", |(_, body)| body);
            (&rest[..idx], body)
        }
        None if rest.starts_with("---") => ("", rest.trim_start_matches("---")),
        None => return Err("frontmatter has no closing `---`".to_owned()),
    };
    let mut template = parse_front(front)?;
    template.body = body.trim().to_owned();
    Ok(template)
}

fn parse_front(front: &str) -> Result<HerdrTemplate, String> {
    let lines: Vec<&str> = front.lines().collect();
    let mut template = HerdrTemplate::default();
    let mut idx = 0;
    while idx < lines.len() {
        let line = lines[idx];
        idx += 1;
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(format!(
                "frontmatter line `{}` is not `key: value`",
                line.trim()
            ));
        };
        let key = key.trim().to_owned();
        let block: Vec<&str> = lines[idx..]
            .iter()
            .take_while(|next| next.trim().is_empty() || next.starts_with([' ', '\t']))
            .copied()
            .collect();
        idx += block.len();
        let value = field_value(value.trim(), &block)?;
        assign(&mut template, &key, value);
    }
    Ok(template)
}

enum FieldValue {
    Text(String),
    List(Vec<String>),
}

fn field_value(value: &str, block: &[&str]) -> Result<FieldValue, String> {
    let indented = || block.iter().map(|line| line.trim()).collect::<Vec<_>>();
    match value {
        "|" | "|-" | "|+" => Ok(FieldValue::Text(indented().join("\n").trim().to_owned())),
        ">" | ">-" | ">+" => Ok(FieldValue::Text(
            indented()
                .into_iter()
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
        )),
        "" => {
            let items: Vec<String> = indented()
                .into_iter()
                .filter(|line| !line.is_empty())
                .map(|line| {
                    line.strip_prefix('-')
                        .map(|item| unquote(item.trim()))
                        .ok_or_else(|| format!("unsupported nested value `{line}`"))
                })
                .collect::<Result<_, _>>()?;
            Ok(FieldValue::List(items))
        }
        inline if inline.starts_with('[') => Ok(FieldValue::List(
            inline
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(|item| unquote(item.trim()))
                .filter(|item| !item.is_empty())
                .collect(),
        )),
        scalar => Ok(FieldValue::Text(unquote(scalar))),
    }
}

fn unquote(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 {
        if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            return inner.replace("\\\"", "\"").replace("\\\\", "\\");
        }
        if let Some(inner) = trimmed
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
        {
            return inner.replace("''", "'");
        }
    }
    trimmed.to_owned()
}

fn assign(template: &mut HerdrTemplate, key: &str, value: FieldValue) {
    match (key, value) {
        ("description", FieldValue::Text(text)) => template.description = Some(text),
        ("command", FieldValue::Text(text)) => template.command = Some(CommandSpec::Line(text)),
        ("command", FieldValue::List(items)) => template.command = Some(CommandSpec::List(items)),
        (known, _) if KNOWN_KEYS.contains(&known) => {}
        (other, _) => template.unknown.push(other.to_owned()),
    }
}
