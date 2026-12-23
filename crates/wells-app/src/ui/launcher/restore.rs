use crate::relaunch::{LauncherDestination, LauncherSnapshot};

use super::{Destination, Launcher, WellsAppView};

impl Launcher {
    pub(in crate::ui) fn snapshot(&self) -> Option<LauncherSnapshot> {
        if !self.open || self.adopt_session_id.is_some() {
            return None;
        }
        Some(LauncherSnapshot {
            folder: self.folder.clone(),
            team_name: self.team_name.clone(),
            name: self.name.clone(),
            command: self.command.clone(),
            agent: self.agent.clone(),
            destination: match &self.destination {
                Destination::Select => LauncherDestination::Select,
                Destination::Standalone => LauncherDestination::Standalone,
                Destination::NewTeam => LauncherDestination::NewTeam,
                Destination::Existing(id) => LauncherDestination::Existing(id.clone()),
            },
        })
    }

    pub(in crate::ui) fn workflow_open(&self) -> bool {
        self.open && self.workflow.is_some()
    }

    pub(in crate::ui) fn adopting(&self) -> bool {
        self.open && self.adopt_session_id.is_some()
    }
}

impl WellsAppView {
    pub(in crate::ui) fn restore_launcher(&mut self, snapshot: &LauncherSnapshot) {
        self.open_launcher(None);
        if !self.launcher.open {
            return;
        }
        let launcher = &mut self.launcher;
        launcher.folder.clone_from(&snapshot.folder);
        launcher.team_name.clone_from(&snapshot.team_name);
        launcher.name.clone_from(&snapshot.name);
        launcher.command.clone_from(&snapshot.command);
        launcher.agent.clone_from(&snapshot.agent);
        launcher.select_all = false;
        launcher.destination = match &snapshot.destination {
            LauncherDestination::Select => Destination::Select,
            LauncherDestination::Standalone => Destination::Standalone,
            LauncherDestination::NewTeam => Destination::NewTeam,
            LauncherDestination::Existing(id) => Destination::Existing(id.clone()),
        };
        if let LauncherDestination::Existing(id) = &snapshot.destination {
            launcher.preferred_team = Some(id.clone());
            launcher.require_preferred_team = true;
        }
        self.inspect_launcher_folder(false);
    }
}
