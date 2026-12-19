use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use super::config::{ENV_WELLS_KEYCHAIN_COMMAND, KEYCHAIN_SERVICE};
use super::run::{ToolError, run_tool};

const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_TOKEN_BYTES: usize = 8 * 1024;
const ITEM_NOT_FOUND: i32 = 44;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keychain {
    pub program: PathBuf,
    pub service: String,
}

impl Default for Keychain {
    fn default() -> Self {
        let program = std::env::var_os(ENV_WELLS_KEYCHAIN_COMMAND)
            .filter(|p| !p.is_empty())
            .map_or_else(|| PathBuf::from("security"), PathBuf::from);
        Self::with_program(program)
    }
}

pub fn validate_token(token: &str) -> Result<(), String> {
    if token.is_empty() {
        return Err("the API token is empty".to_owned());
    }
    if token.len() > MAX_TOKEN_BYTES {
        return Err("the API token is too long".to_owned());
    }
    if token
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '"' || c == '\\')
    {
        return Err("the API token contains spaces, quotes or control characters".to_owned());
    }
    Ok(())
}

fn tool_error(err: ToolError) -> String {
    match err {
        ToolError::NotFound => "the macOS `security` tool is not available".to_owned(),
        ToolError::TimedOut(after) => {
            format!("Keychain did not answer within {}s", after.as_secs())
        }
        ToolError::Failed(message) => message,
    }
}

impl Keychain {
    #[must_use]
    pub fn with_program(program: PathBuf) -> Self {
        Self {
            program,
            service: KEYCHAIN_SERVICE.to_owned(),
        }
    }

    pub fn store(&self, account: &str, token: &str) -> Result<(), String> {
        validate_token(token)?;
        if account
            .chars()
            .any(|c| c == '"' || c == '\\' || c.is_control())
        {
            return Err(format!("{account:?} cannot be used as a Keychain account"));
        }
        let line = format!(
            "add-generic-password -U -s \"{}\" -a \"{account}\" -l \"Wells Jira\" -w \"{token}\"\n",
            self.service
        );
        let mut command = Command::new(&self.program);
        command.arg("-i");
        let out = run_tool(command, Some(line.into_bytes()), KEYCHAIN_TIMEOUT, 4096)
            .map_err(tool_error)?;
        if !out.status.success() {
            return Err(format!(
                "Keychain refused the token: {}",
                out.first_error_line()
            ));
        }
        match self.read(account)? {
            Some(saved) if saved == token => Ok(()),
            _ => Err("the token was not saved in the Keychain".to_owned()),
        }
    }

    pub fn read(&self, account: &str) -> Result<Option<String>, String> {
        let mut command = Command::new(&self.program);
        command.args([
            "find-generic-password",
            "-s",
            &self.service,
            "-a",
            account,
            "-w",
        ]);
        let out = run_tool(command, None, KEYCHAIN_TIMEOUT, MAX_TOKEN_BYTES).map_err(tool_error)?;
        if out.status.code() == Some(ITEM_NOT_FOUND) {
            return Ok(None);
        }
        if !out.status.success() {
            return Err(format!(
                "Keychain lookup failed: {}",
                out.first_error_line()
            ));
        }
        let token = out.stdout_text().trim().to_owned();
        Ok((!token.is_empty()).then_some(token))
    }

    pub fn delete(&self, account: &str) -> Result<bool, String> {
        let mut command = Command::new(&self.program);
        command.args([
            "delete-generic-password",
            "-s",
            &self.service,
            "-a",
            account,
        ]);
        let out = run_tool(command, None, KEYCHAIN_TIMEOUT, 4096).map_err(tool_error)?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(ITEM_NOT_FOUND) => Ok(false),
            _ => Err(format!(
                "Keychain delete failed: {}",
                out.first_error_line()
            )),
        }
    }
}
