//! Synthetic Claude Code and Codex transcripts in the on-disk layouts those CLIs use, for
//! provider history tests (F59). Never points at a real home directory.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct FixtureSession<'a> {
    pub id: &'a str,
    pub cwd: &'a str,
    pub prompt: &'a str,
    pub reply: &'a str,
    pub day: &'a str,
}

impl<'a> FixtureSession<'a> {
    #[must_use]
    pub fn new(id: &'a str, cwd: &'a str, prompt: &'a str) -> Self {
        Self {
            id,
            cwd,
            prompt,
            reply: "Done.",
            day: "2026-12-01",
        }
    }
}

fn write_lines(path: &Path, lines: &[Value]) -> Result<PathBuf> {
    let parent = path.parent().context("fixture path has no parent")?;
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    let mut body = String::new();
    for line in lines {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    fs::write(path, body).with_context(|| format!("write {}", path.display()))?;
    Ok(path.to_path_buf())
}

pub fn write_claude_session(root: &Path, s: &FixtureSession<'_>) -> Result<PathBuf> {
    let project = s.cwd.replace(['/', '.'], "-");
    let path = root.join(project).join(format!("{}.jsonl", s.id));
    let ts = |clock: &str| format!("{}T{clock}Z", s.day);
    write_lines(
        &path,
        &[
            json!({"type":"user","sessionId":s.id,"cwd":s.cwd,"version":"1.0.0","timestamp":ts("10:00:00.000"),
                   "message":{"role":"user","content":s.prompt}}),
            json!({"type":"assistant","sessionId":s.id,"cwd":s.cwd,"timestamp":ts("10:00:05.000"),
                   "message":{"role":"assistant","model":"claude-fixture-1",
                              "content":[{"type":"text","text":s.reply}]}}),
        ],
    )
}

pub fn write_codex_session(root: &Path, s: &FixtureSession<'_>) -> Result<PathBuf> {
    let parts: Vec<&str> = s.day.split('-').collect();
    let dir = parts.iter().fold(root.to_path_buf(), |dir, p| dir.join(p));
    let path = dir.join(format!("rollout-{}T10-00-00-{}.jsonl", s.day, s.id));
    let ts = |clock: &str| format!("{}T{clock}Z", s.day);
    let context = format!(
        "<environment_context>\n  <cwd>{}</cwd>\n</environment_context>",
        s.cwd
    );
    write_lines(
        &path,
        &[
            json!({"timestamp":ts("10:00:00.000"),"type":"session_meta",
                   "payload":{"id":s.id,"timestamp":ts("10:00:00.000"),"cwd":s.cwd,"originator":"codex_cli_rs","cli_version":"0.0.0"}}),
            json!({"timestamp":ts("10:00:01.000"),"type":"response_item",
                   "payload":{"type":"message","role":"user","content":[{"type":"input_text","text":context}]}}),
            json!({"timestamp":ts("10:00:02.000"),"type":"turn_context","payload":{"cwd":s.cwd,"model":"codex-fixture-1"}}),
            json!({"timestamp":ts("10:00:02.000"),"type":"response_item",
                   "payload":{"type":"message","role":"user","content":[{"type":"input_text","text":s.prompt}]}}),
            json!({"timestamp":ts("10:00:03.000"),"type":"event_msg","payload":{"type":"user_message","message":s.prompt}}),
            json!({"timestamp":ts("10:00:09.000"),"type":"response_item",
                   "payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":s.reply}]}}),
        ],
    )
}
