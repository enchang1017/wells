//! `history.*` desktop and palette actions (F59, ADR-0043).

use std::collections::BTreeMap;

use gpui::Context;
use wells_core::provider_history::{Provider, RowKey, SourceFilter};

use super::WellsAppView;
use super::provider_history_ui::is_history_action;
use crate::keymap::ShortcutAction;

fn parse_bool(raw: Option<&String>) -> Result<bool, String> {
    match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        None | Some("true" | "1" | "yes" | "on") => Ok(true),
        Some("false" | "0" | "no" | "off") => Ok(false),
        Some(other) => Err(format!("enabled must be true or false, not `{other}`")),
    }
}

fn provider_param(params: &BTreeMap<String, String>) -> Result<Provider, String> {
    let raw = params
        .get("provider")
        .ok_or_else(|| "provider is required (claude or codex)".to_owned())?;
    Provider::parse(raw)
}

impl WellsAppView {
    fn resume_from_action(&mut self, params: &BTreeMap<String, String>) -> Result<(), String> {
        let provider = provider_param(params)?;
        let id = params
            .get("id")
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
            .ok_or_else(|| "id is required".to_owned())?;
        self.open_history_all(None);
        let ui = &mut self.panels.provider_history;
        ui.source = SourceFilter::All;
        ui.provider = None;
        ui.all_folders = true;
        let key = RowKey {
            kind: provider.agent_kind().to_string(),
            id: id.clone(),
        };
        if !self.merged_history_rows().iter().any(|row| row.key == key) {
            return Err(format!("no {} session {id} in History", provider.label()));
        }
        self.request_history_resume(key);
        self.state.status_banner = Some("Confirm in Wells to resume this session.".to_owned());
        Ok(())
    }

    pub(super) fn run_history_action(
        &mut self,
        action: ShortcutAction,
        params: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Option<Result<(), String>> {
        let result = match action {
            ShortcutAction::HistoryOpen => {
                self.open_history_all(params.get("query").map(String::as_str));
                Ok(())
            }
            ShortcutAction::HistoryImportEnable => provider_param(params).and_then(|provider| {
                let enabled = parse_bool(params.get("enabled"))?;
                self.open_history_all(None);
                self.set_history_source(provider, enabled, cx)
            }),
            ShortcutAction::HistoryForget => self.forget_imported_history(),
            ShortcutAction::HistoryResume => self.resume_from_action(params),
            _ => return None,
        };
        let id = crate::keymap::ActionRegistry::by_action(action).map_or("history", |s| s.id);
        Some(result.map_err(|err| format!("{id}: {err}")))
    }

    pub(super) fn dispatch_history_palette_action(
        &mut self,
        action: ShortcutAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_history_action(action) {
            return false;
        }
        let result = match action {
            ShortcutAction::HistoryImportEnable | ShortcutAction::HistoryResume => {
                self.open_history_all(None);
                self.panels.provider_history.notice =
                    Some(if action == ShortcutAction::HistoryResume {
                        "Select a session, then click Resume.".to_owned()
                    } else {
                        "Choose a provider to import below or in Settings › Workspace.".to_owned()
                    });
                self.panels.provider_history.index.prompt_dismissed = false;
                Ok(())
            }
            _ => self
                .run_history_action(action, &BTreeMap::new(), cx)
                .unwrap_or(Ok(())),
        };
        if let Err(err) = result {
            self.state.status_banner = Some(err);
        }
        true
    }
}
