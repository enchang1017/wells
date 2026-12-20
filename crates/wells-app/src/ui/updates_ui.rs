//! Update policy state for the window (F50, ADR-0041): Settings actions and the background
//! check that runs only in notify or automatic mode.

use std::time::Duration;

use gpui::{Context, Task};
use wells_core::distribution::{Trigger, UpdateMode};
use wells_core::update::{
    InstallStatus, UpdateEnv, UpdateOutcome, UpdateRequest, UpdateSettings, install_status,
    load_update_settings, rollback, run_update, save_update_settings,
};

use super::WellsAppView;

const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UpdateAction {
    Check,
    Apply,
    Rollback,
}

#[derive(Default)]
pub(super) struct UpdatesUi {
    pub(super) env: Option<UpdateEnv>,
    pub(super) settings: UpdateSettings,
    pub(super) status: Option<InstallStatus>,
    pub(super) notice: Option<String>,
    pub(super) banner: Option<String>,
    pub(super) busy: bool,
    _auto: Option<Task<()>>,
}

impl WellsAppView {
    /// Loads `update.json`, reads the installed app, and starts the background policy loop.
    pub fn enable_updates(&mut self, env: UpdateEnv, cx: &mut Context<Self>) {
        match load_update_settings(&env.config_dir) {
            Ok(settings) => self.updates.settings = settings,
            Err(err) => self.updates.notice = Some(format!("{err}; using manual updates")),
        }
        self.updates.env = Some(env);
        self.refresh_update_status(cx);
        self.updates._auto = Some(Self::start_update_loop(cx));
    }

    pub(super) fn updates_unavailable(&mut self, reason: String) {
        self.updates.notice = Some(reason);
    }

    fn start_update_loop(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut delay = FIRST_CHECK_DELAY;
            loop {
                cx.background_executor().timer(delay).await;
                delay = CHECK_INTERVAL;
                let Ok(job) = this.update(cx, |view, _| view.background_update_job()) else {
                    break;
                };
                let Some((env, settings, request)) = job else {
                    continue;
                };
                let result = cx
                    .background_executor()
                    .spawn(async move { run_update(&env, &settings, &request) })
                    .await;
                if this
                    .update(cx, |view, cx| {
                        view.finish_update(UpdateAction::Check, result.map(Some), cx)
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    fn background_update_job(&self) -> Option<(UpdateEnv, UpdateSettings, UpdateRequest)> {
        let env = self.updates.env.clone()?;
        if self.updates.busy || self.updates.settings.mode == UpdateMode::Manual {
            return None;
        }
        let request = self.update_request(Trigger::Background, true);
        Some((env, self.updates.settings.clone(), request))
    }

    fn update_request(&self, trigger: Trigger, install: bool) -> UpdateRequest {
        UpdateRequest {
            trigger,
            package: None,
            install,
            allow_rebuild: false,
            sessions_live: self
                .state
                .sessions
                .iter()
                .any(|session| !session.process.is_exited()),
        }
    }

    pub(super) fn set_update_policy(
        &mut self,
        edit: impl FnOnce(&mut UpdateSettings),
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.updates.env.as_ref() else {
            return;
        };
        let mut next = self.updates.settings.clone();
        edit(&mut next);
        match save_update_settings(&env.config_dir, &next) {
            Ok(()) => {
                let mode_changed = next.mode != self.updates.settings.mode;
                self.updates.notice = Some(policy_notice(&next));
                self.updates.settings = next;
                if mode_changed {
                    self.updates._auto = Some(Self::start_update_loop(cx));
                }
            }
            Err(err) => {
                self.updates.notice = Some(format!("Could not save update settings: {err}"))
            }
        }
    }

    pub(super) fn run_update_action(&mut self, action: UpdateAction, cx: &mut Context<Self>) {
        let Some(env) = self.updates.env.clone() else {
            return;
        };
        if self.updates.busy {
            return;
        }
        self.updates.busy = true;
        self.updates.notice = Some("Working…".to_owned());
        let settings = self.updates.settings.clone();
        let request = self.update_request(Trigger::User, action == UpdateAction::Apply);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { perform(action, &env, &settings, &request) })
                .await;
            let _ = this.update(cx, |view, cx| view.finish_update(action, result, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish_update(
        &mut self,
        action: UpdateAction,
        result: Result<Option<UpdateOutcome>, String>,
        cx: &mut Context<Self>,
    ) {
        self.updates.busy = false;
        match result {
            Ok(Some(outcome)) => {
                self.updates.banner = banner_for(&outcome);
                self.updates.notice = Some(outcome.message);
            }
            Ok(None) if action == UpdateAction::Rollback => {
                self.updates.notice =
                    Some("Rolled back. Quit and reopen Wells to use the restored app.".to_owned());
                self.updates.banner = None;
            }
            Ok(None) => {}
            Err(err) => self.updates.notice = Some(err),
        }
        self.refresh_update_status(cx);
        cx.notify();
    }

    pub(super) fn refresh_update_status(&mut self, cx: &mut Context<Self>) {
        let Some(env) = self.updates.env.clone() else {
            return;
        };
        let settings = self.updates.settings.clone();
        cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async move { install_status(&env, &settings) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.updates.status = Some(status);
                cx.notify();
            });
        })
        .detach();
    }
}

fn perform(
    action: UpdateAction,
    env: &UpdateEnv,
    settings: &UpdateSettings,
    request: &UpdateRequest,
) -> Result<Option<UpdateOutcome>, String> {
    match action {
        UpdateAction::Check | UpdateAction::Apply => run_update(env, settings, request).map(Some),
        UpdateAction::Rollback => rollback(&env.tools, &env.target(settings)).map(|_| None),
    }
}

fn banner_for(outcome: &UpdateOutcome) -> Option<String> {
    let version = outcome.offered.as_deref().unwrap_or("a new version");
    match outcome.plan.as_str() {
        "notify_only" | "available" => Some(format!(
            "Wells {version} is available — install it from Settings › Updates."
        )),
        "apply" => Some(format!(
            "Wells {version} is installed. Quit and reopen Wells; restart the daemon with \
             `wells server stop` when no session needs it."
        )),
        _ => None,
    }
}

pub(super) fn policy_notice(settings: &UpdateSettings) -> String {
    let network = if settings.allow_network {
        "network checks allowed"
    } else {
        "no network checks"
    };
    let what = match settings.mode {
        UpdateMode::Manual => "Manual: Wells never checks on its own",
        UpdateMode::Notify => "Notify: Wells checks and tells you",
        UpdateMode::Automatic => "Automatic: Wells installs verified releases when no session runs",
    };
    format!("{what} ({network}).")
}
