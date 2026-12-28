use super::{DaemonRestartEvent, RestartReport, RestartRequest, RestartSelection};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RestartStage {
    #[default]
    Idle,
    Loading,
    Confirm(RestartSelection),
    Running(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DaemonRestartUi {
    pub stage: RestartStage,
    pub result: Option<String>,
}

impl DaemonRestartUi {
    pub fn busy(&self) -> bool {
        matches!(self.stage, RestartStage::Loading | RestartStage::Running(_))
    }

    pub fn selection(&self) -> Option<&RestartSelection> {
        match &self.stage {
            RestartStage::Confirm(selection) => Some(selection),
            _ => None,
        }
    }

    pub fn progress(&self) -> Option<&str> {
        match &self.stage {
            RestartStage::Loading => Some("Checking running sessions…"),
            RestartStage::Running(text) => Some(text),
            _ => None,
        }
    }

    pub fn begin(&mut self) -> bool {
        if self.stage != RestartStage::Idle {
            return false;
        }
        self.stage = RestartStage::Loading;
        self.result = None;
        true
    }

    pub fn toggle(&mut self, session_id: &str) {
        if let RestartStage::Confirm(selection) = &self.stage {
            self.stage = RestartStage::Confirm(selection.toggled(session_id));
        }
    }

    pub fn cancel(&mut self) {
        if matches!(self.stage, RestartStage::Confirm(_) | RestartStage::Loading) {
            self.stage = RestartStage::Idle;
        }
    }

    pub fn confirm(&mut self) -> Option<RestartRequest> {
        let request = self.selection()?.request();
        self.stage = RestartStage::Running(preserving_text(request.enable.len()));
        Some(request)
    }

    pub fn dismiss_result(&mut self) {
        self.result = None;
    }

    pub fn apply(&mut self, event: DaemonRestartEvent) -> Option<RestartReport> {
        match event {
            DaemonRestartEvent::Candidates(Ok(candidates))
                if self.stage == RestartStage::Loading =>
            {
                self.stage = RestartStage::Confirm(RestartSelection::new(candidates));
            }
            DaemonRestartEvent::Candidates(Ok(_)) => {}
            DaemonRestartEvent::Candidates(Err(message)) | DaemonRestartEvent::Failed(message) => {
                self.stage = RestartStage::Idle;
                self.result = Some(message);
            }
            DaemonRestartEvent::Progress(text) => {
                if self.busy() {
                    self.stage = RestartStage::Running(text);
                }
            }
            DaemonRestartEvent::Finished(report) => {
                self.stage = RestartStage::Idle;
                self.result = Some(report.summary());
                return Some(report);
            }
        }
        None
    }
}

pub(super) fn preserving_text(count: usize) -> String {
    match count {
        0 => "Stopping the daemon…".to_owned(),
        1 => "Preserving 1 session…".to_owned(),
        n => format!("Preserving {n} sessions…"),
    }
}
