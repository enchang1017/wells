use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::claude_capture_json;
use crate::error::CoreError;

pub const ENV_WELLS_QUOTA_STATUSLINE: &str = "WELLS_QUOTA_STATUSLINE";
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const SETTINGS_MAX_BYTES: u64 = 1024 * 1024;

#[must_use]
pub fn claude_capture_path(state_dir: &Path) -> PathBuf {
    state_dir.join("quota").join("claude.json")
}

#[derive(Debug, Clone, PartialEq)]
pub struct UserStatusLine {
    pub command: String,
    pub padding: Option<Value>,
}

fn statusline_in(path: &Path) -> Option<UserStatusLine> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > SETTINGS_MAX_BYTES {
        return None;
    }
    let value: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let line = value.get("statusLine")?;
    if line
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("command")
        != "command"
    {
        return None;
    }
    let command = line.get("command")?.as_str()?.trim();
    (!command.is_empty()).then(|| UserStatusLine {
        command: command.to_owned(),
        padding: line.get("padding").cloned(),
    })
}

#[must_use]
pub fn resolve_user_statusline(claude_dir: &Path, cwd: &Path) -> Option<UserStatusLine> {
    let project = cwd.join(".claude");
    [
        project.join("settings.local.json"),
        project.join("settings.json"),
        claude_dir.join("settings.json"),
    ]
    .iter()
    .find_map(|path| statusline_in(path))
}

#[must_use]
pub fn encode_chain(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..=chunk.len() {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

#[must_use]
pub fn decode_chain(raw: &str) -> Option<String> {
    let mut bits = 0_u32;
    let mut count = 0_u32;
    let mut out = Vec::with_capacity(raw.len() * 3 / 4);
    for c in raw.trim().bytes() {
        let value = ALPHABET.iter().position(|a| *a == c)?;
        bits = (bits << 6) | u32::try_from(value).ok()?;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push(((bits >> count) & 0xff) as u8);
        }
    }
    String::from_utf8(out).ok()
}

fn quote(raw: &str) -> Option<String> {
    shlex::try_quote(raw).ok().map(|q| q.into_owned())
}

#[must_use]
pub fn statusline_settings_json(
    wells_bin: &Path,
    capture: &Path,
    user: Option<&UserStatusLine>,
) -> Option<String> {
    let mut command = format!(
        "{} quota statusline --out {}",
        quote(&wells_bin.to_string_lossy())?,
        quote(&capture.to_string_lossy())?
    );
    if let Some(user) = user {
        command.push_str(" --chain ");
        command.push_str(&encode_chain(&user.command));
    }
    let mut line = json!({ "type": "command", "command": command });
    if let Some(padding) = user.and_then(|u| u.padding.clone()) {
        line["padding"] = padding;
    }
    Some(json!({ "statusLine": line }).to_string())
}

fn is_claude(program: &str) -> bool {
    Path::new(program).file_name().and_then(|n| n.to_str()) == Some("claude")
}

#[must_use]
pub fn inject_settings_arg(argv: &[String], settings: &str) -> Option<Vec<String>> {
    if !is_claude(argv.first()?) {
        return None;
    }
    let user_settings = argv
        .iter()
        .any(|a| a == "--settings" || a.starts_with("--settings="));
    if user_settings {
        return None;
    }
    let at = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
    let mut out = argv[..at].to_vec();
    out.push("--settings".to_owned());
    out.push(settings.to_owned());
    out.extend_from_slice(&argv[at..]);
    Some(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatuslineHook {
    pub wells_bin: PathBuf,
    pub state_dir: PathBuf,
}

impl StatuslineHook {
    #[must_use]
    pub fn from_env(wells_bin: PathBuf, state_dir: PathBuf) -> Option<Self> {
        let disabled = std::env::var(ENV_WELLS_QUOTA_STATUSLINE)
            .is_ok_and(|v| matches!(v.trim(), "0" | "off" | "false"));
        (!disabled).then_some(Self {
            wells_bin,
            state_dir,
        })
    }

    fn claude_dir(lookup: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
        let get = |key: &str| lookup(key).filter(|v| !v.trim().is_empty());
        get("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| get("HOME").map(|h| Path::new(&h).join(".claude")))
    }

    #[must_use]
    pub fn argv_for(
        &self,
        argv: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Option<Vec<String>> {
        self.argv_with(argv, cwd, &|key| {
            env.get(key).cloned().or_else(|| std::env::var(key).ok())
        })
    }

    #[must_use]
    pub fn argv_with(
        &self,
        argv: &[String],
        cwd: &Path,
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Option<Vec<String>> {
        if !is_claude(argv.first()?) {
            return None;
        }
        let user = Self::claude_dir(lookup).and_then(|dir| resolve_user_statusline(&dir, cwd));
        let capture = claude_capture_path(&self.state_dir);
        let settings = statusline_settings_json(&self.wells_bin, &capture, user.as_ref())?;
        inject_settings_arg(argv, &settings)
    }
}

pub fn capture_statusline(stdin: &[u8], out: &Path, now: i64) -> Result<bool, CoreError> {
    let Some(body) = claude_capture_json(&String::from_utf8_lossy(stdin), now) else {
        return Ok(false);
    };
    let value: Value = serde_json::from_str(&body).map_err(|err| CoreError::InvalidStateFile {
        path: out.to_path_buf(),
        detail: err.to_string(),
    })?;
    crate::statefile::write_json_atomic(out, &value)?;
    Ok(true)
}
