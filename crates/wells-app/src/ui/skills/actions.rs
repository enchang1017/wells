use std::collections::BTreeMap;

use gpui::Context;

use crate::keymap::ShortcutAction;
use crate::ui::WellsAppView;
use crate::ui::settings::SettingsSection;

pub(in crate::ui) const fn is_skills_action(action: ShortcutAction) -> bool {
    matches!(
        action,
        ShortcutAction::SkillsOpen
            | ShortcutAction::SkillsSyncPreview
            | ShortcutAction::SkillsSync
            | ShortcutAction::WorkflowOpen
    )
}

impl WellsAppView {
    pub(in crate::ui) fn open_skills_settings(&mut self, cx: &mut Context<Self>) {
        self.open_settings_section(SettingsSection::Skills);
        self.refresh_skills(cx);
    }

    pub(in crate::ui) fn run_skills_action(
        &mut self,
        action: ShortcutAction,
        params: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Option<Result<(), String>> {
        if !is_skills_action(action) {
            return None;
        }
        if action == ShortcutAction::WorkflowOpen {
            return Some(self.run_workflow_open_action(params));
        }
        if self.skills.env.is_none() {
            return Some(Err("Skills are unavailable in this window".to_owned()));
        }
        self.open_skills_settings(cx);
        match action {
            ShortcutAction::SkillsSyncPreview => self.preview_skills_sync(cx),
            ShortcutAction::SkillsSync => {
                self.preview_skills_sync(cx);
                self.state.status_banner =
                    Some("Review the plan in Settings › Skills, then click Sync now.".to_owned());
            }
            _ => {}
        }
        Some(Ok(()))
    }

    pub(in crate::ui) fn dispatch_skills_palette_action(
        &mut self,
        action: ShortcutAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(Err(err)) = self.run_skills_action(action, &BTreeMap::new(), cx) {
            self.state.status_banner = Some(err);
        }
        true
    }
}
