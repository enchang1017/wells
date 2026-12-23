use wells_core::remote_install::{INSTALL_DESTINATION, InstallMode};
use wells_core::{CompatibilityReport, CompatibilityStatus, LoginOutcome, MachineConfig};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WellsAction {
    Install,
    Update,
}

impl WellsAction {
    pub fn mode(self) -> InstallMode {
        match self {
            Self::Install => InstallMode::Start,
            Self::Update => InstallMode::Restart,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Install => "Install Wells",
            Self::Update => "Update Wells",
        }
    }

    pub fn confirm_text(self, alias: &str, version: &str) -> String {
        match self {
            Self::Install => format!(
                "Copy Wells {version} to {INSTALL_DESTINATION} on {alias} and start it there?"
            ),
            Self::Update => format!(
                "Replace Wells on {alias} with {version} at {INSTALL_DESTINATION} and restart it there? Sessions running there will end."
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Good,
    Busy,
    Warn,
    Bad,
    Idle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineState {
    Checking {
        ssh_ok: bool,
    },
    Ready {
        note: Option<String>,
    },
    Outdated {
        note: String,
    },
    NeedsWells {
        message: String,
        next_step: String,
        action: WellsAction,
    },
    Installing {
        step: String,
    },
    Offline {
        message: String,
    },
    AuthRequired {
        message: String,
        command: String,
    },
    UnknownHostKey {
        command: String,
    },
    HostKeyChanged {
        message: String,
        fingerprint: Option<String>,
    },
    Failed {
        message: String,
    },
}

pub fn ssh_command_hint(config: &MachineConfig) -> String {
    let mut parts = vec!["ssh".to_owned()];
    if let Some(port) = config.port {
        parts.push(format!("-p {port}"));
    }
    parts.extend(config.extra_ssh_args.iter().cloned());
    parts.push(config.host.clone());
    parts.join(" ")
}

impl MachineState {
    pub fn from_login(outcome: &LoginOutcome, config: &MachineConfig) -> Option<Self> {
        let command = ssh_command_hint(config);
        Some(match outcome {
            LoginOutcome::Connected { .. } => return None,
            LoginOutcome::Offline { message } | LoginOutcome::Timeout { message } => {
                Self::Offline {
                    message: message.clone(),
                }
            }
            LoginOutcome::AuthRequired { message } => Self::AuthRequired {
                message: message.clone(),
                command,
            },
            LoginOutcome::HostKeyChanged { message, .. }
                if message
                    .to_ascii_lowercase()
                    .contains("host key is known for") =>
            {
                Self::UnknownHostKey { command }
            }
            LoginOutcome::HostKeyChanged {
                message,
                fingerprint_hint,
            } => Self::HostKeyChanged {
                message: message.clone(),
                fingerprint: fingerprint_hint.clone(),
            },
            LoginOutcome::Cancelled { message } => Self::Failed {
                message: message.clone(),
            },
        })
    }

    pub fn from_compat(report: &CompatibilityReport) -> Self {
        let alias = &report.alias;
        let install = format!("Use Install Wells, or run `wells machine install {alias}`.");
        let update = format!("Use Update Wells, or run `wells machine upgrade {alias}`.");
        match report.status {
            CompatibilityStatus::Compatible => Self::Ready { note: None },
            CompatibilityStatus::UpgradeRecommended => Self::Outdated {
                note: format!("Wells there is a different version. {update}"),
            },
            CompatibilityStatus::IncompatibleProtocol => Self::NeedsWells {
                message: report.message.clone(),
                next_step: update,
                action: WellsAction::Update,
            },
            CompatibilityStatus::RemoteDaemonOffline if report.remote_cli_version.is_none() => {
                Self::NeedsWells {
                    message: format!("Wells is not installed on {}.", report.host),
                    next_step: install,
                    action: WellsAction::Install,
                }
            }
            CompatibilityStatus::RemoteDaemonOffline => Self::NeedsWells {
                message: format!("Wells is installed on {} but not running.", report.host),
                next_step: format!(
                    "Use Install Wells to start it, or run `wells machine install {alias}`."
                ),
                action: WellsAction::Install,
            },
            CompatibilityStatus::HostKeyChanged => Self::HostKeyChanged {
                message: report.message.clone(),
                fingerprint: report.fingerprint_hint.clone(),
            },
            CompatibilityStatus::Unreachable => Self::Offline {
                message: report.message.clone(),
            },
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Checking { .. } => "Checking…",
            Self::Ready { .. } => "Connected",
            Self::Outdated { .. } => "Update available",
            Self::NeedsWells { .. } => "Needs Wells",
            Self::Installing { .. } => "Installing…",
            Self::Offline { .. } => "Offline",
            Self::AuthRequired { .. } => "Sign-in needed",
            Self::UnknownHostKey { .. } => "New host key",
            Self::HostKeyChanged { .. } => "Host key changed",
            Self::Failed { .. } => "Check failed",
        }
    }

    pub fn tone(&self) -> Tone {
        match self {
            Self::Checking { .. } | Self::Installing { .. } => Tone::Busy,
            Self::Ready { note: None } => Tone::Good,
            Self::Ready { .. }
            | Self::Outdated { .. }
            | Self::NeedsWells { .. }
            | Self::UnknownHostKey { .. } => Tone::Warn,
            Self::AuthRequired { .. } => Tone::Warn,
            Self::Offline { .. } | Self::HostKeyChanged { .. } | Self::Failed { .. } => Tone::Bad,
        }
    }

    pub fn ssh_reachable(&self) -> bool {
        matches!(
            self,
            Self::Checking { ssh_ok: true }
                | Self::Ready { .. }
                | Self::Outdated { .. }
                | Self::NeedsWells { .. }
                | Self::Installing { .. }
        )
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. } | Self::Outdated { .. })
    }

    pub fn wells_action(&self) -> Option<WellsAction> {
        match self {
            Self::NeedsWells { action, .. } => Some(*action),
            Self::Outdated { .. } => Some(WellsAction::Update),
            _ => None,
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Self::Checking { ssh_ok: false } => "Connecting over SSH…".to_owned(),
            Self::Checking { ssh_ok: true } => {
                "SSH works. Checking Wells on the machine…".to_owned()
            }
            Self::Ready { note } => note
                .clone()
                .unwrap_or_else(|| "Wells is running there.".to_owned()),
            Self::Outdated { note } => note.clone(),
            Self::NeedsWells {
                message, next_step, ..
            } => format!("{message} {next_step}"),
            Self::Installing { step } => step.clone(),
            Self::Offline { message } => format!("Cannot reach the machine: {message}"),
            Self::AuthRequired { command, .. } => format!(
                "SSH needs you to sign in. Run `{command}` once in a terminal (or set up an SSH key), then test again."
            ),
            Self::UnknownHostKey { command } => format!(
                "Wells has not seen this machine's host key. Run `{command}` once in a terminal, check the fingerprint and accept it, then test again."
            ),
            Self::HostKeyChanged { fingerprint, .. } => format!(
                "The machine's host key changed. Verify it before updating ~/.ssh/known_hosts{}. Wells will not connect until then.",
                fingerprint
                    .as_deref()
                    .map(|f| format!(" (offered key {f})"))
                    .unwrap_or_default()
            ),
            Self::Failed { message } => message.clone(),
        }
    }

    pub fn create_blocker(&self, alias: &str) -> Option<String> {
        match self {
            Self::Ready { .. } | Self::Outdated { .. } => None,
            Self::Checking { .. } => {
                Some(format!("Still checking {alias}. Try again in a moment."))
            }
            Self::Installing { .. } => Some(format!(
                "Wells is being installed on {alias}. Try again when it finishes."
            )),
            Self::NeedsWells { next_step, .. } => {
                Some(format!("{alias} has no Wells running yet. {next_step}"))
            }
            other => Some(format!("{alias}: {}", other.detail())),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn config() -> MachineConfig {
        let mut config = MachineConfig::new(
            "dev@gpu.example.com",
            Some("gpu"),
            Some(2200),
            None,
            PathBuf::from("/tmp/w-x/m-gpu.sock"),
        )
        .expect("config");
        config.extra_ssh_args = vec!["-J".into(), "bastion".into()];
        config
    }

    fn compat(status: CompatibilityStatus, cli: Option<&str>) -> CompatibilityReport {
        CompatibilityReport {
            alias: "gpu".into(),
            host: "dev@gpu.example.com".into(),
            status,
            local_protocol_version: "1.0.0".into(),
            local_binary_version: "0.4.1".into(),
            remote_protocol_version: None,
            remote_server_version: None,
            remote_binary_version: None,
            remote_cli_version: cli.map(str::to_owned),
            fingerprint_hint: Some("SHA256:abc".into()),
            message: "detail".into(),
            recommended_action: None,
        }
    }

    #[test]
    fn ssh_hint_reuses_port_and_jump_options() {
        assert_eq!(
            ssh_command_hint(&config()),
            "ssh -p 2200 -J bastion dev@gpu.example.com"
        );
    }

    #[test]
    fn login_outcomes_map_to_states_with_next_steps() {
        let config = config();
        let connected = LoginOutcome::Connected {
            tunnel_ready: false,
            daemon_pid: None,
            message: String::new(),
        };
        assert_eq!(MachineState::from_login(&connected, &config), None);
        let auth = LoginOutcome::AuthRequired {
            message: "Permission denied".into(),
        };
        let state = MachineState::from_login(&auth, &config).expect("state");
        assert!(
            state
                .detail()
                .contains("ssh -p 2200 -J bastion dev@gpu.example.com")
        );
        assert_eq!(state.label(), "Sign-in needed");
        let offline = LoginOutcome::Timeout {
            message: "timed out".into(),
        };
        assert!(matches!(
            MachineState::from_login(&offline, &config),
            Some(MachineState::Offline { .. })
        ));
    }

    #[test]
    fn unknown_host_keys_are_not_reported_as_changed() {
        let config = config();
        let unknown = LoginOutcome::HostKeyChanged {
            fingerprint_hint: None,
            message: "No ED25519 host key is known for gpu and you have requested strict checking. | Host key verification failed.".into(),
        };
        let state = MachineState::from_login(&unknown, &config).expect("state");
        assert!(matches!(state, MachineState::UnknownHostKey { .. }));
        assert!(state.detail().contains("check the fingerprint"));
        let changed = LoginOutcome::HostKeyChanged {
            fingerprint_hint: Some("SHA256:zz".into()),
            message: "REMOTE HOST IDENTIFICATION HAS CHANGED".into(),
        };
        let state = MachineState::from_login(&changed, &config).expect("state");
        assert!(matches!(state, MachineState::HostKeyChanged { .. }));
        assert!(state.detail().contains("SHA256:zz"));
        assert_eq!(state.tone(), Tone::Bad);
    }

    #[test]
    fn compatibility_decides_whether_a_space_can_be_created() {
        let ready = MachineState::from_compat(&compat(CompatibilityStatus::Compatible, None));
        assert_eq!(ready.create_blocker("gpu"), None);
        let newer = MachineState::from_compat(&compat(
            CompatibilityStatus::UpgradeRecommended,
            Some("0.4.0"),
        ));
        assert_eq!(newer.create_blocker("gpu"), None);
        assert_eq!(newer.tone(), Tone::Warn);
        assert_eq!(newer.wells_action(), Some(WellsAction::Update));
        assert!(newer.is_ready());
        let missing =
            MachineState::from_compat(&compat(CompatibilityStatus::RemoteDaemonOffline, None));
        let blocker = missing.create_blocker("gpu").expect("blocked");
        assert!(blocker.contains("Install Wells"), "{blocker}");
        assert!(blocker.contains("`wells machine install gpu`"), "{blocker}");
        assert!(missing.ssh_reachable());
        assert_eq!(missing.wells_action(), Some(WellsAction::Install));
        assert_eq!(ready.wells_action(), None);
        let stopped = MachineState::from_compat(&compat(
            CompatibilityStatus::RemoteDaemonOffline,
            Some("0.4.1"),
        ));
        assert!(stopped.detail().contains("not running"));
        assert_eq!(stopped.wells_action(), Some(WellsAction::Install));
        let old =
            MachineState::from_compat(&compat(CompatibilityStatus::IncompatibleProtocol, None));
        assert!(old.create_blocker("gpu").is_some());
        assert_eq!(old.wells_action(), Some(WellsAction::Update));
        let installing = MachineState::Installing {
            step: "Copying".into(),
        };
        assert!(installing.create_blocker("gpu").is_some());
        assert_eq!(installing.tone(), Tone::Busy);
        let gone = MachineState::from_compat(&compat(CompatibilityStatus::Unreachable, None));
        assert!(!gone.ssh_reachable());
        assert!(
            MachineState::Checking { ssh_ok: true }
                .create_blocker("gpu")
                .is_some()
        );
    }

    #[test]
    fn install_confirmation_names_the_machine_destination_and_restart() {
        let install = WellsAction::Install.confirm_text("gpu", "0.4.1");
        assert!(install.contains("gpu") && install.contains("~/.local/bin/wells"));
        assert!(!install.contains("restart"));
        let update = WellsAction::Update.confirm_text("gpu", "0.4.1");
        assert!(update.contains("restart") && update.contains("Sessions running there will end"));
        assert_eq!(WellsAction::Update.mode(), InstallMode::Restart);
        assert_eq!(WellsAction::Install.mode(), InstallMode::Start);
    }
}
