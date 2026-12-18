use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::approvals::{
    ApprovalFile, ApprovalRecord, ApprovalState, ApprovalStore, new_record, now_ms,
};
use super::catalog::Catalog;
use super::launch::{LaunchContext, prepare_launch};
use super::messages::{Outbound, encode_outbound};
use super::paths::ExtensionPaths;
use super::permissions::PermissionKind;
use super::sandbox::SANDBOX_EXEC;
use super::supervisor::{Supervisor, SupervisorConfig, SupervisorSpec};
use super::view::{ExtensionView, approval_for, build_view};

#[derive(Debug, Clone, PartialEq)]
pub struct HostConfig {
    pub paths: ExtensionPaths,
    pub sandbox_exec: PathBuf,
    pub supervisor: SupervisorConfig,
    pub home: Option<PathBuf>,
}

impl HostConfig {
    #[must_use]
    pub fn new(paths: ExtensionPaths) -> Self {
        Self {
            paths,
            sandbox_exec: PathBuf::from(SANDBOX_EXEC),
            supervisor: SupervisorConfig::default(),
            home: std::env::var_os("HOME").map(PathBuf::from),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RunKey {
    hash: String,
    approved_at_ms: u64,
}

struct Running {
    supervisor: Supervisor,
    key: RunKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusFile {
    pub app_pid: u32,
    pub updated_at_ms: u64,
    pub view: ExtensionView,
}

pub struct ExtensionHost {
    config: HostConfig,
    catalog: Catalog,
    approvals: Result<ApprovalFile, String>,
    running: BTreeMap<String, Running>,
    stopping: Vec<Supervisor>,
    scan_error: Option<String>,
    written: BTreeMap<String, ExtensionView>,
}

impl ExtensionHost {
    #[must_use]
    pub fn new(config: HostConfig) -> Self {
        Self {
            config,
            catalog: Catalog::default(),
            approvals: Ok(ApprovalFile::default()),
            running: BTreeMap::new(),
            stopping: Vec::new(),
            scan_error: None,
            written: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn paths(&self) -> &ExtensionPaths {
        &self.config.paths
    }

    #[must_use]
    pub fn scan_error(&self) -> Option<&str> {
        self.scan_error.as_deref()
    }

    fn store(&self) -> ApprovalStore {
        ApprovalStore::new(self.config.paths.approvals_file())
    }

    pub fn reconcile(&mut self) {
        let dir = self.config.paths.extensions_dir.clone();
        self.scan_error = self.catalog.refresh(dir.as_deref()).err();
        self.approvals = self.store().load();
        let desired = self.desired_runs();
        let stale: Vec<String> = self
            .running
            .iter()
            .filter(|(name, running)| desired.get(*name) != Some(&running.key))
            .map(|(name, _)| name.clone())
            .collect();
        for name in stale {
            self.stop(&name);
        }
        for (name, key) in desired {
            if !self.running.contains_key(&name) {
                self.start(&name, key);
            }
        }
        self.stopping.retain(|supervisor| !supervisor.is_finished());
        self.write_status_files();
    }

    fn desired_runs(&self) -> BTreeMap<String, RunKey> {
        self.catalog
            .entries()
            .filter_map(|entry| match approval_for(entry, &self.approvals) {
                Ok(ApprovalState::Approved(record)) => Some((
                    entry.name.clone(),
                    RunKey {
                        hash: record.hash,
                        approved_at_ms: record.approved_at_ms,
                    },
                )),
                _ => None,
            })
            .collect()
    }

    fn start(&mut self, name: &str, key: RunKey) {
        let Some(entry) = self.catalog.get(name) else {
            return;
        };
        let (Some(manifest), Ok(ApprovalState::Approved(record))) =
            (entry.manifest(), approval_for(entry, &self.approvals))
        else {
            return;
        };
        let granted = record.granted;
        let spec = SupervisorSpec {
            name: name.to_owned(),
            panels: manifest.panels.iter().map(|p| p.id.clone()).collect(),
            hello: Outbound::Hello {
                extension: name.to_owned(),
                granted,
            },
            config: self.config.supervisor.clone(),
            log_path: self.config.paths.log_file(name),
        };
        let context = LaunchContext {
            name: name.to_owned(),
            paths: self.config.paths.clone(),
            sandbox_exec: self.config.sandbox_exec.clone(),
            home: self.config.home.clone(),
        };
        let supervisor = Supervisor::start(spec, Box::new(move || prepare_launch(&context)));
        self.running
            .insert(name.to_owned(), Running { supervisor, key });
    }

    fn stop(&mut self, name: &str) {
        if let Some(running) = self.running.remove(name) {
            running.supervisor.request_stop();
            self.stopping.push(running.supervisor);
        }
    }

    pub fn restart(&mut self, name: &str) {
        self.stop(name);
        self.reconcile();
    }

    pub fn approve(
        &mut self,
        name: &str,
        withheld: &BTreeSet<PermissionKind>,
    ) -> Result<ApprovalRecord, String> {
        self.reconcile();
        let entry = self
            .catalog
            .get(name)
            .ok_or_else(|| format!("extension `{name}` was not found"))?;
        let loaded = entry
            .load
            .as_ref()
            .map_err(|err| format!("{name}: {err}"))?;
        let record = new_record(&loaded.manifest, &loaded.digest.hash, withheld);
        self.store().approve(name, record.clone())?;
        self.stop(name);
        self.reconcile();
        Ok(record)
    }

    pub fn revoke(&mut self, name: &str) -> Result<bool, String> {
        self.stop(name);
        let removed = self.store().revoke(name)?;
        self.reconcile();
        Ok(removed)
    }

    #[must_use]
    pub fn views(&self) -> Vec<ExtensionView> {
        self.catalog
            .entries()
            .map(|entry| {
                let runtime = self
                    .running
                    .get(&entry.name)
                    .map(|running| running.supervisor.snapshot());
                build_view(entry, &self.approvals, runtime)
            })
            .collect()
    }

    pub fn invoke(
        &self,
        name: &str,
        action: &str,
        panel: Option<&str>,
        item: Option<&str>,
    ) -> Result<(), String> {
        let manifest = self
            .catalog
            .get(name)
            .and_then(|entry| entry.manifest())
            .ok_or_else(|| format!("extension `{name}` was not found"))?;
        if !manifest.has_action(action) {
            return Err(format!("extension `{name}` has no action `{action}`"));
        }
        let running = self
            .running
            .get(name)
            .ok_or_else(|| format!("extension `{name}` is not running"))?;
        running.supervisor.send(&Outbound::Invoke {
            action: action.to_owned(),
            panel: panel.map(str::to_owned),
            item: item.map(str::to_owned),
        })
    }

    pub fn publish_state(&self, scope: &str, data: &Value) {
        let line = encode_outbound(&Outbound::State {
            scope: scope.to_owned(),
            data: data.clone(),
        });
        for (name, running) in &self.running {
            let granted = self
                .catalog
                .get(name)
                .map(|entry| approval_for(entry, &self.approvals));
            if let Some(Ok(ApprovalState::Approved(record))) = granted
                && record.granted.grants_scope(scope)
            {
                running.supervisor.publish_state(scope, line.clone());
            }
        }
    }

    fn write_status_files(&mut self) {
        for view in self.views() {
            if self.written.get(&view.name) == Some(&view) {
                continue;
            }
            let status = StatusFile {
                app_pid: std::process::id(),
                updated_at_ms: now_ms(),
                view: view.clone(),
            };
            let path = self.config.paths.status_file(&view.name);
            if crate::statefile::write_json_atomic(&path, &status).is_ok() {
                self.written.insert(view.name.clone(), view);
            }
        }
    }

    pub fn shutdown(&mut self) {
        let names: Vec<String> = self.running.keys().cloned().collect();
        for name in names {
            self.stop(&name);
        }
        for supervisor in &mut self.stopping {
            supervisor.join();
        }
        self.stopping.clear();
        self.write_status_files();
    }
}

impl Drop for ExtensionHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}
