use wells_core::{MachineConfig, SshConfigHost};

const DEFAULT_SSH_PORT: u16 = 22;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineChoice {
    Local,
    Registered {
        alias: String,
        host: String,
        port: Option<u16>,
    },
    Discovered(SshConfigHost),
    Add,
}

fn host_with_port(host: &str, port: Option<u16>) -> String {
    match port {
        Some(port) if port != DEFAULT_SSH_PORT => format!("{host}:{port}"),
        _ => host.to_owned(),
    }
}

impl MachineChoice {
    pub fn key(&self) -> String {
        match self {
            Self::Local => "local".to_owned(),
            Self::Registered { alias, .. } => format!("machine:{alias}"),
            Self::Discovered(host) => format!("ssh:{}", host.alias),
            Self::Add => "add".to_owned(),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Local => "This Mac".to_owned(),
            Self::Registered { alias, .. } => alias.clone(),
            Self::Discovered(host) => host.alias.clone(),
            Self::Add => "Add machine…".to_owned(),
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Self::Local => "Local folders".to_owned(),
            Self::Registered { host, port, .. } => host_with_port(host, *port),
            Self::Discovered(host) => {
                let target = host
                    .ssh_destination()
                    .unwrap_or_else(|_| host.alias.clone());
                format!("From SSH config · {}", host_with_port(&target, host.port))
            }
            Self::Add => "Enter a host name or IP address".to_owned(),
        }
    }

    pub fn alias(&self) -> Option<&str> {
        match self {
            Self::Registered { alias, .. } => Some(alias),
            _ => None,
        }
    }
}

fn same_endpoint(machine: &MachineConfig, host: &SshConfigHost) -> bool {
    let port = |p: Option<u16>| p.unwrap_or(DEFAULT_SSH_PORT);
    let alias_match = machine.alias.eq_ignore_ascii_case(&host.alias)
        || machine.host.eq_ignore_ascii_case(&host.alias);
    let destination_match = host
        .ssh_destination()
        .is_ok_and(|dest| dest.eq_ignore_ascii_case(&machine.host))
        && port(machine.port) == port(host.port);
    alias_match || destination_match
}

pub fn unregistered_hosts(
    registered: &[MachineConfig],
    discovered: &[SshConfigHost],
) -> Vec<SshConfigHost> {
    let mut seen: Vec<String> = Vec::new();
    discovered
        .iter()
        .filter(|host| !registered.iter().any(|m| same_endpoint(m, host)))
        .filter(|host| {
            let key = host.alias.to_ascii_lowercase();
            let fresh = !seen.contains(&key);
            seen.push(key);
            fresh
        })
        .cloned()
        .collect()
}

pub fn build_choices(
    registered: &[MachineConfig],
    discovered: &[SshConfigHost],
) -> Vec<MachineChoice> {
    let mut machines: Vec<&MachineConfig> = registered.iter().collect();
    machines.sort_by_key(|m| m.alias.to_ascii_lowercase());
    let mut choices = vec![MachineChoice::Local];
    choices.extend(machines.into_iter().map(|m| MachineChoice::Registered {
        alias: m.alias.clone(),
        host: m.host.clone(),
        port: m.port,
    }));
    choices.extend(
        unregistered_hosts(registered, discovered)
            .into_iter()
            .map(MachineChoice::Discovered),
    );
    choices.push(MachineChoice::Add);
    choices
}

pub fn index_of_alias(choices: &[MachineChoice], alias: &str) -> usize {
    if alias.trim().is_empty() {
        return 0;
    }
    choices
        .iter()
        .position(|choice| {
            choice
                .alias()
                .is_some_and(|a| a.eq_ignore_ascii_case(alias))
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use wells_core::parse_ssh_config;

    use super::*;

    fn machine(alias: &str, host: &str, port: Option<u16>) -> MachineConfig {
        MachineConfig::new(
            host,
            Some(alias),
            port,
            None,
            PathBuf::from(format!("/tmp/w-x/m-{alias}.sock")),
        )
        .expect("config")
    }

    fn ssh_hosts() -> Vec<SshConfigHost> {
        parse_ssh_config(
            "Host gpu\n  HostName gpu.lab\n  User dev\n\
             Host build\n  HostName 10.0.0.5\n  User ci\n  Port 2222\n\
             Host same-target\n  HostName box.lab\n  User me\n\
             Host fresh\n  HostName fresh.lab\n\
             Host *\n  ServerAliveInterval 30\n",
        )
    }

    #[test]
    fn lists_this_mac_registered_discovered_then_add() {
        let registered = vec![
            machine("zeta", "z.lab", None),
            machine("alpha", "a.lab", None),
        ];
        let keys: Vec<String> = build_choices(&registered, &ssh_hosts())
            .iter()
            .map(MachineChoice::key)
            .collect();
        assert_eq!(
            keys,
            [
                "local",
                "machine:alpha",
                "machine:zeta",
                "ssh:gpu",
                "ssh:build",
                "ssh:same-target",
                "ssh:fresh",
                "add"
            ]
        );
    }

    #[test]
    fn discovered_hosts_already_registered_are_hidden() {
        let registered = vec![
            machine("gpu", "elsewhere.lab", None),
            machine("ci-box", "ci@10.0.0.5", Some(2222)),
            machine("boxy", "me@box.lab", Some(22)),
            machine("fresh-alias", "fresh", None),
        ];
        assert!(unregistered_hosts(&registered, &ssh_hosts()).is_empty());
    }

    #[test]
    fn a_different_port_is_a_different_machine() {
        let registered = vec![machine("ci-box", "ci@10.0.0.5", Some(22))];
        let left: Vec<String> = unregistered_hosts(&registered, &ssh_hosts())
            .into_iter()
            .map(|h| h.alias)
            .collect();
        assert!(left.contains(&"build".to_owned()));
    }

    #[test]
    fn labels_show_host_and_non_default_ports() {
        let choices = build_choices(&[machine("gpu", "dev@gpu.lab", Some(2200))], &ssh_hosts());
        assert_eq!(choices[0].label(), "This Mac");
        assert_eq!(choices[1].detail(), "dev@gpu.lab:2200");
        let build = choices
            .iter()
            .find(|c| c.key() == "ssh:build")
            .expect("build");
        assert_eq!(build.detail(), "From SSH config · ci@10.0.0.5:2222");
        assert_eq!(
            choices.last().map(MachineChoice::label).as_deref(),
            Some("Add machine…")
        );
    }

    #[test]
    fn index_of_alias_finds_registered_machines_only() {
        let choices = build_choices(&[machine("gpu", "gpu.lab", None)], &[]);
        assert_eq!(index_of_alias(&choices, ""), 0);
        assert_eq!(index_of_alias(&choices, "GPU"), 1);
        assert_eq!(index_of_alias(&choices, "ghost"), 0);
    }
}
