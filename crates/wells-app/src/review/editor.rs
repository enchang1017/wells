use std::path::{Path, PathBuf};
use std::process::Stdio;

use super::run::ReviewOptions;

pub const EDITORS: [(&str, &str); 3] = [("code", "VS Code"), ("cursor", "Cursor"), ("zed", "Zed")];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPlan {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub label: String,
}

/// Picks `code`, `cursor` or `zed` from the search path, else Finder through `open`.
pub fn plan_open_in_editor(options: &ReviewOptions, target: &Path) -> Result<OpenPlan, String> {
    if !target.exists() {
        return Err(format!("{} does not exist", target.display()));
    }
    let shown = target.display().to_string();
    if let Some((program, label)) = EDITORS
        .iter()
        .find_map(|(cli, label)| options.find(cli).map(|path| (path, *label)))
    {
        return Ok(OpenPlan {
            program,
            args: vec![shown],
            label: label.to_owned(),
        });
    }
    let program = options
        .find("open")
        .ok_or("no editor found: install code, cursor or zed on your PATH")?;
    let args = if target.is_dir() {
        vec![shown]
    } else {
        vec!["-R".to_owned(), shown]
    };
    Ok(OpenPlan {
        program,
        args,
        label: "Finder".to_owned(),
    })
}

/// Opens an `https://` URL in the default browser through `open`.
pub fn plan_open_url(options: &ReviewOptions, url: &str) -> Result<OpenPlan, String> {
    let url = url.trim();
    let valid = url.starts_with("https://")
        && url.len() > "https://".len()
        && !url.chars().any(|c| c.is_control() || c.is_whitespace());
    if !valid {
        return Err(format!("refusing to open `{url}`: not an https URL"));
    }
    let program = options.find("open").ok_or("`open` is not on PATH")?;
    Ok(OpenPlan {
        program,
        args: vec![url.to_owned()],
        label: "browser".to_owned(),
    })
}

/// Starts the plan detached and reaps it on a helper thread.
pub fn launch(plan: &OpenPlan, options: &ReviewOptions) -> Result<(), String> {
    let mut command = options.tool_command(&plan.program);
    command
        .args(&plan.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|err| format!("cannot start {}: {err}", plan.program.display()))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
