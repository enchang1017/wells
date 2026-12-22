//! Jira issue picker state (F58, ADR-0038): background search and detail loads, previewed
//! writes that only run after a click on Confirm, issue starts, and team issue links.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::Context;
use wells_core::jira::{
    Issue, JiraEnv, JiraError, JiraSession, Transition, WriteIntent, WriteLedger, WriteOutcome,
    branch_name, execute_write, extract_issue_key,
};

use super::WellsAppView;
use crate::keymap::ShortcutAction;

const LINK_REFRESH: Duration = Duration::from_secs(60);
const LINK_MAX_KEYS: usize = 24;

pub(super) struct PendingWrite {
    pub(super) intent: WriteIntent,
    pub(super) nonce: String,
    pub(super) sending: bool,
}

pub(super) struct IssuesUi {
    pub(super) open: bool,
    pub(super) env: JiraEnv,
    pub(super) personal_templates: Option<PathBuf>,
    pub(super) ledger: Arc<Mutex<WriteLedger>>,
    pub(super) session: Option<JiraSession>,
    pub(super) query: String,
    pub(super) list: Option<Result<Vec<Issue>, String>>,
    pub(super) loading: bool,
    pub(super) selected: Option<usize>,
    pub(super) transitions: Option<Result<Vec<Transition>, String>>,
    pub(super) comment: Option<String>,
    pub(super) pending: Option<PendingWrite>,
    pub(super) notice: Option<(String, bool)>,
    pub(super) starting: Option<String>,
    pub(super) last_start: Option<crate::backend::FolderLaunch>,
    pub(super) linked: HashMap<String, (Result<Issue, String>, Instant)>,
    linked_loading: bool,
    generation: u64,
    nonce_seq: u64,
}

impl Default for IssuesUi {
    fn default() -> Self {
        Self::new(JiraEnv::default(), None)
    }
}

impl IssuesUi {
    pub(super) fn new(env: JiraEnv, ledger_path: Option<PathBuf>) -> Self {
        Self {
            open: false,
            env,
            personal_templates: wells_core::templates::default_personal_templates_dir(),
            ledger: Arc::new(Mutex::new(WriteLedger::open(ledger_path.as_deref()))),
            session: None,
            query: String::new(),
            list: None,
            loading: false,
            selected: None,
            transitions: None,
            comment: None,
            pending: None,
            notice: None,
            starting: None,
            last_start: None,
            linked: HashMap::new(),
            linked_loading: false,
            generation: 0,
            nonce_seq: 0,
        }
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.comment = None;
        self.pending = None;
    }

    pub(super) fn selected_issue(&self) -> Option<&Issue> {
        let list = self.list.as_ref()?.as_ref().ok()?;
        list.get(self.selected?)
    }

    fn site_for(&self, key: &str) -> Option<String> {
        let from_config = self
            .session
            .as_ref()
            .and_then(|s| s.config.as_ref())
            .map(|c| c.base_url.clone());
        let from_issue = || {
            let in_list = self
                .list
                .as_ref()
                .and_then(|l| l.as_ref().ok())
                .and_then(|l| l.iter().find(|i| i.key == key));
            let linked = self.linked.get(key).and_then(|(r, _)| r.as_ref().ok());
            in_list.or(linked).and_then(|i| i.site.clone())
        };
        from_config.or_else(from_issue)
    }
}

#[cfg(test)]
pub(super) fn ui_test_env(state_dir: &Path) -> JiraEnv {
    let bin = state_dir.join("review-bin");
    JiraEnv {
        config_dir: Some(state_dir.join("jira-config")),
        keychain: wells_core::jira::Keychain::with_program(bin.join("security")),
        search_path: format!("{}:/usr/bin:/bin", bin.display()),
        timeout: Duration::from_secs(2),
        use_acli: true,
    }
}

#[must_use]
pub(super) const fn is_issue_action(action: ShortcutAction) -> bool {
    matches!(
        action,
        ShortcutAction::IssuesOpen
            | ShortcutAction::IssuesStart
            | ShortcutAction::IssuesOpenInBrowser
    )
}

fn connect(env: &JiraEnv, cached: Option<JiraSession>) -> Result<JiraSession, JiraError> {
    match cached {
        Some(session) => Ok(session),
        None => JiraSession::connect(env),
    }
}

impl WellsAppView {
    pub(super) fn open_issues(&mut self, query: Option<&str>, cx: &mut Context<Self>) {
        self.close_overlays();
        let issues = &mut self.panels.issues;
        issues.open = true;
        issues.session = None;
        issues.notice = None;
        if let Some(query) = query {
            query.clone_into(&mut issues.query);
        }
        self.search_issues(cx);
    }

    pub(super) fn search_issues(&mut self, cx: &mut Context<Self>) {
        let issues = &mut self.panels.issues;
        issues.generation += 1;
        issues.loading = true;
        issues.pending = None;
        issues.comment = None;
        issues.transitions = None;
        let (generation, env, query) =
            (issues.generation, issues.env.clone(), issues.query.clone());
        let cached = issues.session.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let session = connect(&env, cached)?;
                    let list = session.search(&query)?;
                    Ok::<_, JiraError>((session, list))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.apply_issue_search(generation, result);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_issue_search(
        &mut self,
        generation: u64,
        result: Result<(JiraSession, Vec<Issue>), JiraError>,
    ) {
        let issues = &mut self.panels.issues;
        if issues.generation != generation {
            return;
        }
        issues.loading = false;
        match result {
            Ok((session, list)) => {
                issues.selected = (!list.is_empty()).then_some(0);
                issues.session = Some(session);
                issues.list = Some(Ok(list));
            }
            Err(err) => {
                issues.selected = None;
                issues.list = Some(Err(err.summary()));
            }
        }
    }

    pub(super) fn select_issue(&mut self, index: usize) {
        let issues = &mut self.panels.issues;
        let len = issues
            .list
            .as_ref()
            .and_then(|l| l.as_ref().ok())
            .map_or(0, Vec::len);
        if index < len {
            issues.selected = Some(index);
            issues.transitions = None;
            issues.comment = None;
            issues.pending = None;
        }
    }

    pub(super) fn move_issue_selection(&mut self, delta: isize) {
        let len = self
            .panels
            .issues
            .list
            .as_ref()
            .and_then(|l| l.as_ref().ok())
            .map_or(0, Vec::len);
        let Some(current) = self.panels.issues.selected.filter(|_| len > 0) else {
            return;
        };
        let next = current.saturating_add_signed(delta).min(len - 1);
        self.select_issue(next);
    }

    pub(super) fn load_issue_transitions(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.panels.issues.selected_issue().map(|i| i.key.clone()) else {
            return;
        };
        let issues = &mut self.panels.issues;
        issues.transitions = None;
        let (env, cached) = (issues.env.clone(), issues.session.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { connect(&env, cached)?.transitions(&key) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.panels.issues.transitions = Some(result.map_err(|err| err.summary()));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn preview_issue_write(&mut self, intent: WriteIntent) {
        let issues = &mut self.panels.issues;
        if issues.pending.as_ref().is_some_and(|p| p.sending) {
            return;
        }
        if !issues.session.as_ref().is_some_and(JiraSession::can_write) {
            issues.notice = Some((
                "Changes need a REST login: run `wells jira login` (acli is used for reading only)"
                    .to_owned(),
                true,
            ));
            return;
        }
        issues.nonce_seq += 1;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let nonce = format!("{nanos}-{}", issues.nonce_seq);
        issues.comment = None;
        issues.notice = None;
        issues.pending = Some(PendingWrite {
            intent,
            nonce,
            sending: false,
        });
    }

    pub(super) fn preview_issue_comment(&mut self) {
        let (Some(key), Some(body)) = (
            self.panels.issues.selected_issue().map(|i| i.key.clone()),
            self.panels.issues.comment.clone(),
        ) else {
            return;
        };
        match WriteIntent::comment(&key, &body) {
            Ok(intent) => self.preview_issue_write(intent),
            Err(err) => self.panels.issues.notice = Some((err, true)),
        }
    }

    pub(super) fn cancel_issue_write(&mut self) {
        let issues = &mut self.panels.issues;
        if issues.pending.as_ref().is_some_and(|p| !p.sending) {
            issues.pending = None;
        }
    }

    pub(super) fn confirm_issue_write(&mut self, cx: &mut Context<Self>) {
        let issues = &mut self.panels.issues;
        let Some(pending) = issues.pending.as_mut() else {
            return;
        };
        if pending.sending {
            issues.notice = Some(("Already sending this change…".to_owned(), false));
            return;
        }
        pending.sending = true;
        let intent = pending.intent.clone();
        let id = intent.dedup_id(&pending.nonce);
        let (env, cached, ledger) = (
            issues.env.clone(),
            issues.session.clone(),
            Arc::clone(&issues.ledger),
        );
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let session = connect(&env, cached)?;
                    let mut ledger = ledger
                        .lock()
                        .map_err(|_| JiraError::Failed("write log is unavailable".to_owned()))?;
                    let outcome = execute_write(&session, &mut ledger, &intent, &id)?;
                    let fresh = session.issue(intent.key()).ok();
                    Ok::<_, JiraError>((outcome, fresh))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.apply_issue_write(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_issue_write(&mut self, result: Result<(WriteOutcome, Option<Issue>), JiraError>) {
        let issues = &mut self.panels.issues;
        let Some(pending) = issues.pending.as_mut() else {
            return;
        };
        pending.sending = false;
        let done = pending.intent.preview(None);
        match result {
            Ok((outcome, fresh)) => {
                let text = match outcome {
                    WriteOutcome::Sent => {
                        format!("Sent: {}", done.lines().next().unwrap_or_default())
                    }
                    WriteOutcome::AlreadyDone => {
                        "Already applied in Jira — not sent again".to_owned()
                    }
                };
                issues.notice = Some((text, false));
                issues.pending = None;
                issues.transitions = None;
                if let Some(fresh) = fresh {
                    replace_issue(issues, fresh);
                }
            }
            Err(err) if err.is_uncertain() => {
                let text = format!(
                    "{} — Confirm again to retry; Wells checks Jira first so it is not sent twice",
                    err.summary()
                );
                issues.notice = Some((text, true));
            }
            Err(err) => {
                issues.notice = Some((err.summary(), true));
                issues.pending = None;
            }
        }
    }
}

type Prepared = (
    Issue,
    crate::issues::IssueWorktree,
    crate::issues::IssueStartPlan,
);

struct StartJob {
    known: Option<Issue>,
    key: String,
    site: Option<String>,
    env: JiraEnv,
    cached: Option<JiraSession>,
    dir: String,
    options: crate::review::ReviewOptions,
    agent: wells_protocol::AgentKind,
    registry: wells_core::AgentRegistry,
    personal: Option<PathBuf>,
}

impl StartJob {
    fn prepare(self) -> Result<Prepared, String> {
        let issue = match self.known {
            Some(issue) => issue,
            None => connect(&self.env, self.cached)
                .and_then(|s| s.issue(&self.key))
                .map_err(|e| e.summary())?,
        };
        let branch = branch_name(&issue.key, &issue.summary);
        let repo = Path::new(&self.dir);
        let tree = crate::issues::ensure_issue_worktree(repo, &branch, &self.options)?;
        let url = self
            .site
            .or_else(|| issue.site.clone())
            .map(|s| format!("{s}/browse/{}", issue.key));
        let plan = crate::issues::plan_issue_start(
            &issue,
            url.as_deref(),
            repo,
            self.personal.as_deref(),
            self.agent,
            &self.registry,
        )?;
        Ok((issue, tree, plan))
    }
}

fn replace_issue(issues: &mut IssuesUi, fresh: Issue) {
    if let Some(Ok(list)) = issues.list.as_mut()
        && let Some(slot) = list.iter_mut().find(|i| i.key == fresh.key)
    {
        *slot = fresh.clone();
    }
    issues
        .linked
        .insert(fresh.key.clone(), (Ok(fresh), Instant::now()));
}

impl WellsAppView {
    pub(super) fn issue_repo_dir(&self) -> Result<String, String> {
        let space = self.state.layout.active_space();
        if let Some(alias) = space.scope().alias() {
            return Err(format!(
                "{alias} is a remote Space; start issues from a local Space"
            ));
        }
        space
            .default_cwd
            .clone()
            .or_else(|| self.state.focused_session_cwd())
            .ok_or_else(|| "Give the Space a folder (a git repository) to start issues".to_owned())
    }

    fn issue_start_job(&self, key: Option<&str>) -> Result<StartJob, String> {
        if !self.state.daemon_connected {
            return Err("Waiting for the Wells daemon to connect".to_owned());
        }
        let dir = self.issue_repo_dir()?;
        let issues = &self.panels.issues;
        if let Some(busy) = &issues.starting {
            return Err(format!("Already starting {busy}"));
        }
        let known = match key {
            Some(key) => issues.selected_issue().filter(|i| i.key == key).cloned(),
            None => Some(
                issues
                    .selected_issue()
                    .cloned()
                    .ok_or("Pick an issue first")?,
            ),
        };
        let key = key.map_or_else(
            || known.as_ref().map(|i| i.key.clone()).unwrap_or_default(),
            str::to_owned,
        );
        Ok(StartJob {
            known,
            site: issues.site_for(&key),
            key,
            env: issues.env.clone(),
            cached: issues.session.clone(),
            dir,
            options: self.panels.review.options.clone(),
            agent: self
                .launcher
                .agent
                .clone()
                .unwrap_or(wells_protocol::AgentKind::Claude),
            registry: self.state.registry.clone(),
            personal: issues.personal_templates.clone(),
        })
    }

    pub(super) fn start_issue(
        &mut self,
        key: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let job = self.issue_start_job(key)?;
        let key = job.key.clone();
        let issues = &mut self.panels.issues;
        issues.starting = Some(key.clone());
        issues.notice = Some((format!("Starting {key}…"), false));
        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move { job.prepare() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.launch_issue(prepared);
                cx.notify();
            });
        })
        .detach();
        Ok(format!("Starting {key}"))
    }

    fn launch_issue(&mut self, prepared: Result<Prepared, String>) {
        self.panels.issues.starting = None;
        let (issue, tree, plan) = match prepared {
            Ok(prepared) => prepared,
            Err(err) => {
                self.panels.issues.notice = Some((err.clone(), true));
                self.state.status_banner = Some(err);
                return;
            }
        };
        let cwd = tree.path.display().to_string();
        let destination = self
            .state
            .history
            .teams
            .iter()
            .find(|t| {
                t.archived_at_ms.is_none()
                    && t.cwd.trim_end_matches('/') == cwd.trim_end_matches('/')
            })
            .map_or_else(
                || crate::backend::LaunchDestination::NewTeam(issue.key.clone()),
                |t| crate::backend::LaunchDestination::ExistingTeam(t.team_id.clone()),
            );
        let request = crate::backend::FolderLaunch {
            cwd,
            destination,
            name: None,
            command: plan.command,
            agent_kind: Some(plan.agent_kind),
            extras: None,
        };
        self.panels.issues.last_start = Some(request.clone());
        let verb = if tree.created { "created" } else { "reused" };
        let message = format!("Started {} on {} (worktree {verb})", issue.key, tree.branch);
        if self.launch_folder_in_new_tab(request) {
            self.panels.issues.close();
            self.panels.issues.notice = Some((message.clone(), false));
            self.state.status_banner = Some(message);
        }
    }
}

impl WellsAppView {
    pub(super) fn branch_issue_key(&self, cwd: Option<&str>) -> Option<String> {
        extract_issue_key(self.team_branch(cwd)?.head.as_deref()?)
    }

    pub(super) fn linked_issue(&self, key: &str) -> Option<&Result<Issue, String>> {
        self.panels.issues.linked.get(key).map(|(result, _)| result)
    }

    pub(super) fn refresh_linked_issues(&mut self, cx: &mut Context<Self>) {
        if self.panels.issues.linked_loading {
            return;
        }
        let mut keys: Vec<String> = self
            .sidebar_teams()
            .iter()
            .filter_map(|team| self.branch_issue_key(team.cwd))
            .filter(|key| {
                self.panels
                    .issues
                    .linked
                    .get(key)
                    .is_none_or(|(_, at)| at.elapsed() >= LINK_REFRESH)
            })
            .collect();
        keys.sort();
        keys.dedup();
        keys.truncate(LINK_MAX_KEYS);
        if keys.is_empty() {
            return;
        }
        let issues = &mut self.panels.issues;
        issues.linked_loading = true;
        let (env, cached) = (issues.env.clone(), issues.session.clone());
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { load_linked(&env, cached, keys) })
                .await;
            let _ = this.update(cx, |view, cx| {
                let issues = &mut view.panels.issues;
                issues.linked_loading = false;
                let now = Instant::now();
                for (key, result) in loaded {
                    issues.linked.insert(key, (result, now));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn focused_issue_key(&self) -> Option<String> {
        let cwd = self.state.focused_session_cwd();
        self.branch_issue_key(cwd.as_deref()).or_else(|| {
            self.review_branch()?
                .head
                .as_deref()
                .and_then(extract_issue_key)
        })
    }

    pub(super) fn open_issue_in_browser(&mut self, key: Option<&str>) -> Result<String, String> {
        let key = match key {
            Some(key) => key.trim().to_ascii_uppercase(),
            None => self
                .focused_issue_key()
                .or_else(|| self.panels.issues.selected_issue().map(|i| i.key.clone()))
                .ok_or("No issue: the focused folder's branch has no issue key")?,
        };
        let site = self
            .panels
            .issues
            .site_for(&key)
            .or_else(|| self.jira_config_site())
            .ok_or("Jira is not set up: run `wells jira login --url <site>`")?;
        let options = &self.panels.review.options;
        let plan = crate::issues::plan_open_issue(options, &site, &key)?;
        crate::review::launch(&plan, options)?;
        let message = format!("Opened {key} in the browser");
        self.state.status_banner = Some(message.clone());
        Ok(message)
    }

    pub(super) fn jira_config_site(&self) -> Option<String> {
        let dir = self.panels.issues.env.config_dir.as_ref()?;
        Some(wells_core::jira::load_config(dir).ok()??.base_url)
    }

    pub(super) fn run_issue_action(
        &mut self,
        action: ShortcutAction,
        params: &BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Option<Result<(), String>> {
        let result = match action {
            ShortcutAction::IssuesOpen => {
                self.open_issues(params.get("query").map(String::as_str), cx);
                Ok(())
            }
            ShortcutAction::IssuesStart => {
                let key = params.get("key").map(|k| k.trim().to_ascii_uppercase());
                match key.filter(|k| wells_core::jira::is_issue_key(k)) {
                    Some(key) => self.start_issue(Some(&key), cx).map(|_| ()),
                    None => Err("key must be a Jira issue key such as AB-12".to_owned()),
                }
            }
            ShortcutAction::IssuesOpenInBrowser => self
                .open_issue_in_browser(params.get("key").map(String::as_str))
                .map(|_| ()),
            _ => return None,
        };
        let id = crate::keymap::ActionRegistry::by_action(action).map_or("issues", |s| s.id);
        Some(result.map_err(|err| format!("{id}: {err}")))
    }

    pub(super) fn dispatch_issue_palette_action(
        &mut self,
        action: ShortcutAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_issue_action(action) {
            return false;
        }
        let result = match action {
            ShortcutAction::IssuesStart => self.start_issue(None, cx).map(|_| ()),
            _ => self
                .run_issue_action(action, &BTreeMap::new(), cx)
                .unwrap_or(Ok(())),
        };
        if let Err(err) = result {
            self.state.status_banner = Some(err);
        }
        true
    }

    pub(super) fn issue_selection(&self) -> Option<String> {
        let key = self.focused_issue_key()?;
        Some(match self.linked_issue(&key) {
            Some(Ok(issue)) => issue.label(),
            _ => key,
        })
    }
}

fn load_linked(
    env: &JiraEnv,
    cached: Option<JiraSession>,
    keys: Vec<String>,
) -> Vec<(String, Result<Issue, String>)> {
    let session = match connect(env, cached) {
        Ok(session) => session,
        Err(err) => {
            let summary = err.summary();
            return keys
                .into_iter()
                .map(|k| (k, Err(summary.clone())))
                .collect();
        }
    };
    keys.into_iter()
        .map(|key| {
            let result = session.issue(&key).map_err(|err| err.summary());
            (key, result)
        })
        .collect()
}
