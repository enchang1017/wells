//! Settings › Workspace › Import from Herdr (F51, ADR-0045): the same plan as
//! `wells migrate herdr`, applied or undone only after a Confirm click.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::Context;
use wells_core::migrate::{
    ApplyOptions, DaemonLayoutPort, Group, LayoutPort, MigrateEnv, Plan, apply_plan, build_plan,
    latest_active_journal, read_layout_view, rollback_last,
};

use super::{SettingsTab, WellsAppView};
use crate::keymap::{EffectiveKeymap, ShortcutAction};
use crate::preferences::AppPreferences;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ImportConfirm {
    Apply,
    Rollback,
}

pub(super) struct HerdrImportUi {
    pub(super) env: Option<MigrateEnv>,
    pub(super) socket: Option<PathBuf>,
    pub(super) open: bool,
    pub(super) plan: Option<Plan>,
    pub(super) groups: BTreeSet<Group>,
    pub(super) overwrite: bool,
    pub(super) confirm: Option<ImportConfirm>,
    pub(super) busy: bool,
    pub(super) undo_available: bool,
    pub(super) notice: Option<String>,
}

impl Default for HerdrImportUi {
    fn default() -> Self {
        Self {
            env: None,
            socket: None,
            open: false,
            plan: None,
            groups: Group::ALL.into_iter().collect(),
            overwrite: false,
            confirm: None,
            busy: false,
            undo_available: false,
            notice: None,
        }
    }
}

struct Loaded {
    plan: Plan,
    undo_available: bool,
}

pub(super) const fn is_migrate_action(action: ShortcutAction) -> bool {
    matches!(
        action,
        ShortcutAction::MigrateHerdrPreview
            | ShortcutAction::MigrateHerdrApply
            | ShortcutAction::MigrateRollback
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn connect(socket: Option<&PathBuf>) -> Option<DaemonLayoutPort> {
    socket.and_then(|socket| DaemonLayoutPort::connect(socket).ok())
}

fn load(env: &MigrateEnv, socket: Option<&PathBuf>) -> Loaded {
    let mut port = connect(socket);
    let view = read_layout_view(port.as_mut().map(|p| p as &mut dyn LayoutPort));
    let plan = build_plan(env, &view, now_ms() ^ u64::from(std::process::id()));
    let undo_available = matches!(latest_active_journal(&env.wells.state_dir), Ok(Some(_)));
    Loaded {
        plan,
        undo_available,
    }
}

fn perform(
    confirm: ImportConfirm,
    env: &MigrateEnv,
    socket: Option<&PathBuf>,
    plan: Option<&Plan>,
    options: &ApplyOptions,
) -> String {
    let mut port = connect(socket);
    let port_ref = port.as_mut().map(|p| p as &mut dyn LayoutPort);
    match (confirm, plan) {
        (ImportConfirm::Apply, Some(plan)) => {
            let report = apply_plan(plan, env, options, port_ref);
            let mut text = format!("Imported {} item(s).", report.applied.len());
            if let Some(first) = report.failed.first() {
                text.push_str(&format!(
                    " {} failed, e.g. {}: {}",
                    report.failed.len(),
                    first.key,
                    first.error
                ));
            }
            text
        }
        (ImportConfirm::Apply, None) => "Nothing to import yet.".to_owned(),
        (ImportConfirm::Rollback, _) => {
            match rollback_last(&env.wells.state_dir, false, port_ref, options.now_ms) {
                Ok(report) if report.complete => {
                    format!(
                        "Undid the last import ({} item(s) restored).",
                        report.restored.len()
                    )
                }
                Ok(report) => format!(
                    "Partly undone: {} kept (changed since the import or in use); see `wells migrate rollback`.",
                    report.kept.len()
                ),
                Err(err) => err,
            }
        }
    }
}

impl WellsAppView {
    pub fn enable_herdr_import(&mut self, env: MigrateEnv, socket: Option<PathBuf>) {
        self.herdr_import.env = Some(env);
        self.herdr_import.socket = socket;
    }

    pub(super) fn open_herdr_import(&mut self, cx: &mut Context<Self>) {
        if !self.settings_open {
            self.open_settings();
        }
        self.settings_tab = SettingsTab::Workspace;
        self.herdr_import.open = true;
        self.refresh_herdr_plan(cx);
    }

    pub(super) fn refresh_herdr_plan(&mut self, cx: &mut Context<Self>) {
        let Some(env) = self.herdr_import.env.clone() else {
            self.herdr_import.notice =
                Some("Herdr import is unavailable: HOME is not set.".to_owned());
            return;
        };
        if self.herdr_import.busy {
            return;
        }
        self.herdr_import.busy = true;
        let socket = self.herdr_import.socket.clone();
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { load(&env, socket.as_ref()) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.herdr_import.busy = false;
                view.herdr_import.undo_available = loaded.undo_available;
                view.herdr_import.plan = Some(loaded.plan);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn toggle_herdr_group(&mut self, group: Group) {
        let groups = &mut self.herdr_import.groups;
        if !groups.remove(&group) {
            groups.insert(group);
        }
        self.herdr_import.confirm = None;
    }

    pub(super) fn request_herdr_confirm(&mut self, confirm: ImportConfirm) {
        self.herdr_import.open = true;
        self.herdr_import.confirm = Some(confirm);
    }

    pub(super) fn confirm_herdr_import(&mut self, cx: &mut Context<Self>) {
        let (Some(confirm), Some(env)) = (
            self.herdr_import.confirm.take(),
            self.herdr_import.env.clone(),
        ) else {
            return;
        };
        if self.herdr_import.busy {
            return;
        }
        self.herdr_import.busy = true;
        self.herdr_import.notice = Some("Working…".to_owned());
        let socket = self.herdr_import.socket.clone();
        let plan = self.herdr_import.plan.clone();
        let options = ApplyOptions {
            groups: self.herdr_import.groups.clone(),
            overwrite: self.herdr_import.overwrite,
            now_ms: now_ms(),
        };
        cx.spawn(async move |this, cx| {
            let message = cx
                .background_executor()
                .spawn(
                    async move { perform(confirm, &env, socket.as_ref(), plan.as_ref(), &options) },
                )
                .await;
            let _ = this.update(cx, |view, cx| {
                view.herdr_import.busy = false;
                view.herdr_import.notice = Some(message);
                view.reload_imported_files();
                view.refresh_herdr_plan(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn reload_imported_files(&mut self) {
        if let Some(path) = self.keymap_path.as_deref() {
            let report = EffectiveKeymap::load_from_path(path);
            self.keymap = report.keymap;
            self.keymap_warning = report.warning;
        }
        if let Some(path) = self.preferences_path.as_deref() {
            let loaded = AppPreferences::load_from_path(path).preferences;
            self.prefs_session
                .update_saved(|prefs| *prefs = loaded.clone());
            self.preferences_metrics_dirty = true;
        }
    }

    pub(super) fn run_migrate_action(
        &mut self,
        action: ShortcutAction,
        _params: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Option<Result<(), String>> {
        let confirm = match action {
            ShortcutAction::MigrateHerdrPreview => None,
            ShortcutAction::MigrateHerdrApply => Some(ImportConfirm::Apply),
            ShortcutAction::MigrateRollback => Some(ImportConfirm::Rollback),
            _ => return None,
        };
        if self.herdr_import.env.is_none() {
            return Some(Err("Herdr import is unavailable in this window".to_owned()));
        }
        self.open_herdr_import(cx);
        if let Some(confirm) = confirm {
            self.request_herdr_confirm(confirm);
            self.state.status_banner = Some("Confirm in Wells › Settings to continue.".to_owned());
        }
        Some(Ok(()))
    }

    pub(super) fn dispatch_migrate_palette_action(
        &mut self,
        action: ShortcutAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_migrate_action(action) {
            return false;
        }
        if let Some(Err(err)) = self.run_migrate_action(action, &BTreeMap::new(), cx) {
            self.state.status_banner = Some(err);
        }
        true
    }
}
