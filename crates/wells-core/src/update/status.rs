//! What is installed, what can be rolled back to, and the last check.

use serde::Serialize;

use super::bundle::{Signature, inspect_bundle};
use super::flow::{UpdateEnv, UpdateOutcome};
use super::install::PreviousRecord;
use super::settings::UpdateSettings;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallStatus {
    pub app_path: String,
    pub app_version: Option<String>,
    pub app_problem: Option<String>,
    pub signature: Option<Signature>,
    pub cli_version: String,
    pub app_matches_cli: bool,
    pub previous: Option<PreviousRecord>,
    pub last_check: Option<UpdateOutcome>,
}

#[must_use]
pub fn install_status(env: &UpdateEnv, settings: &UpdateSettings) -> InstallStatus {
    let (app_version, app_problem, signature) = match inspect_bundle(&env.tools, &env.app) {
        Ok(info) => (Some(info.cli_version), None, Some(info.signature)),
        Err(_) if !env.app.exists() => (None, Some("not installed".to_owned()), None),
        Err(err) => (None, Some(err), None),
    };
    InstallStatus {
        app_path: env.app.display().to_string(),
        app_matches_cli: app_version.as_deref() == Some(env.current_version.as_str()),
        app_version,
        app_problem,
        signature,
        cli_version: env.current_version.clone(),
        previous: env.target(settings).previous(),
        last_check: env.last_check(),
    }
}
