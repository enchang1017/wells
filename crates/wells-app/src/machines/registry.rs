use std::net::IpAddr;
use std::path::Path;

use wells_core::{
    MachineConfig, MachineRegistry, MachineRenameResult, RuntimePaths, SshConfigHost,
    SshForwardSpec, default_local_socket_for_alias, derive_default_alias, discover_ssh_hosts,
    machines_registry_path, validate_machine_alias,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AddMachineForm {
    pub host: String,
    pub user: String,
    pub port: String,
    pub alias: String,
}

fn ip_alias(host: &str) -> Option<String> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.parse::<IpAddr>().ok()?;
    let dashed: String = bare
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    Some(format!("ip-{}", dashed.trim_matches('-')))
}

impl AddMachineForm {
    pub fn destination(&self) -> Result<String, String> {
        let host = self.host.trim();
        let user = self.user.trim();
        if host.is_empty() {
            return Err("Enter a host name or IP address.".to_owned());
        }
        match (host.contains('@'), user.is_empty()) {
            (true, false) => Err("Put the user in the User field or in Host, not both.".to_owned()),
            (_, true) => Ok(host.to_owned()),
            (false, false) => Ok(format!("{user}@{host}")),
        }
    }

    pub fn port(&self) -> Result<Option<u16>, String> {
        let raw = self.port.trim();
        if raw.is_empty() {
            return Ok(None);
        }
        match raw.parse::<u16>() {
            Ok(0) | Err(_) => Err(format!(
                "Port must be a number from 1 to 65535, not `{raw}`."
            )),
            Ok(port) => Ok(Some(port)),
        }
    }

    pub fn default_alias(&self) -> Option<String> {
        let destination = self.destination().ok()?;
        let host = destination
            .split_once('@')
            .map_or(destination.as_str(), |(_, h)| h);
        ip_alias(host)
            .and_then(|alias| validate_machine_alias(&alias).ok())
            .or_else(|| derive_default_alias(&destination).ok())
    }

    pub fn alias(&self) -> Result<String, String> {
        match self.alias.trim() {
            "" => self
                .default_alias()
                .ok_or_else(|| "Enter an alias for this machine.".to_owned()),
            explicit => validate_machine_alias(explicit).map_err(|err| err.to_string()),
        }
    }

    pub fn to_config(&self, paths: &RuntimePaths) -> Result<MachineConfig, String> {
        let destination = self.destination()?;
        let port = self.port()?;
        let alias = self.alias()?;
        let socket = default_local_socket_for_alias(paths, &alias).map_err(|e| e.to_string())?;
        MachineConfig::new(&destination, Some(&alias), port, None, socket)
            .map_err(|err| err.to_string())
    }
}

fn load(paths: &RuntimePaths) -> Result<MachineRegistry, String> {
    MachineRegistry::load(&machines_registry_path(paths))
        .map_err(|err| format!("Cannot read the machine list: {err}"))
}

fn save(paths: &RuntimePaths, registry: &MachineRegistry) -> Result<(), String> {
    registry
        .save_atomic(&machines_registry_path(paths))
        .map_err(|err| format!("Cannot save the machine list: {err}"))
}

pub fn load_registered(paths: &RuntimePaths) -> Result<Vec<MachineConfig>, String> {
    load(paths).map(|registry| registry.list())
}

pub fn register_machine(
    paths: &RuntimePaths,
    config: MachineConfig,
) -> Result<MachineConfig, String> {
    SshForwardSpec::from_machine(&config).map_err(|err| err.to_string())?;
    let mut registry = load(paths)?;
    registry
        .add_for_runtime(config.clone(), paths)
        .map_err(|err| err.to_string())?;
    save(paths, &registry)?;
    Ok(config)
}

pub fn add_from_form(paths: &RuntimePaths, form: &AddMachineForm) -> Result<MachineConfig, String> {
    register_machine(paths, form.to_config(paths)?)
}

pub fn import_ssh_host(
    paths: &RuntimePaths,
    host: &SshConfigHost,
) -> Result<MachineConfig, String> {
    let config = host
        .to_machine_config(paths, None, None, None, None)
        .map_err(|err| err.to_string())?;
    register_machine(paths, config)
}

pub fn rename_machine(
    paths: &RuntimePaths,
    old: &str,
    new: &str,
) -> Result<MachineRenameResult, String> {
    let mut registry = load(paths)?;
    let renamed = registry
        .rename(old, new, Some(paths))
        .map_err(|err| err.to_string())?;
    save(paths, &registry)?;
    Ok(renamed)
}

pub fn remove_machine(paths: &RuntimePaths, alias: &str) -> Result<MachineConfig, String> {
    let mut registry = load(paths)?;
    let removed = registry.remove(alias).map_err(|err| err.to_string())?;
    save(paths, &registry)?;
    Ok(removed)
}

pub fn discover_hosts(ssh_config: Option<&Path>) -> Result<Vec<SshConfigHost>, String> {
    match ssh_config {
        Some(path) => {
            discover_ssh_hosts(path).map_err(|err| format!("Cannot read {}: {err}", path.display()))
        }
        None => Ok(Vec::new()),
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
