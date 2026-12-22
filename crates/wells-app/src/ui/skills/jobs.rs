use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use gpui::Context;
use wells_core::skills::{
    PlacementFilter, Scope, SkillsEnv, SyncPlan, SyncRequest, TargetId, TrustRecord, compute_plan,
    copy_skill_folder, load_config, load_state, now_ms, resolve_project_root, run_sync,
    save_config, scan_dir_source, validate_custom_name,
};

use super::SkillsSnapshot;
use crate::ui::WellsAppView;

pub(super) type Job = Box<dyn FnOnce(&SkillsEnv, Option<&Path>) -> Result<String, String> + Send>;

fn load_snapshot(env: &SkillsEnv, space_dir: Option<&Path>) -> Result<SkillsSnapshot, String> {
    let project_root = space_dir.filter(|d| d.is_dir()).map(resolve_project_root);
    let loaded = load_state(env, project_root.as_deref())?;
    let plan = compute_plan(env, &loaded, &PlacementFilter::default(), false);
    let target_exists = TargetId::ALL
        .into_iter()
        .map(|t| (t, env.global_root(t).is_dir()))
        .collect::<BTreeMap<_, _>>();
    Ok(SkillsSnapshot {
        loaded,
        plan,
        target_exists,
    })
}

pub(super) fn sync_request(project_root: Option<&Path>, dry_run: bool) -> SyncRequest {
    SyncRequest {
        project_root: project_root.map(Path::to_path_buf),
        filter: PlacementFilter::default(),
        force: false,
        dry_run,
    }
}

pub(super) fn sync_message(plan: &SyncPlan, failures: usize) -> String {
    let mut text = format!("Synced: {}", plan.summary());
    if failures > 0 {
        text.push_str(&format!("; {failures} failed"));
    }
    text
}

impl WellsAppView {
    pub fn enable_skills(&mut self, env: SkillsEnv, cx: &mut Context<Self>) {
        self.skills.env = Some(env);
        self.refresh_skills(cx);
        self.start_skills_auto_poll(cx);
    }

    pub(super) fn skills_space_dir(&self) -> Option<PathBuf> {
        let space = self.state.layout.active_space();
        if space.machine.is_some() {
            return None;
        }
        let raw = space.default_cwd.as_deref()?;
        Some(PathBuf::from(crate::ui::desktop_control::expand_home(raw)))
    }

    pub(in crate::ui) fn refresh_skills(&mut self, cx: &mut Context<Self>) {
        let Some(env) = self.skills.env.clone() else {
            self.skills.error = Some("Skills are unavailable: HOME is not set.".to_owned());
            return;
        };
        self.skills.generation += 1;
        let generation = self.skills.generation;
        self.skills.loading = true;
        let space_dir = self.skills_space_dir();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { load_snapshot(&env, space_dir.as_deref()) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.skills.generation != generation {
                    return;
                }
                view.skills.loading = false;
                match result {
                    Ok(snapshot) => {
                        view.skills.snapshot = Some(snapshot);
                        view.skills.error = None;
                    }
                    Err(err) => view.skills.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn run_skills_job(&mut self, job: Job, cx: &mut Context<Self>) {
        let Some(env) = self.skills.env.clone() else {
            return;
        };
        if self.skills.busy {
            return;
        }
        self.skills.busy = true;
        self.skills.notice = Some("Working…".to_owned());
        let project_root = self.skills.project_root();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { job(&env, project_root.as_deref()) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.skills.busy = false;
                view.skills.notice = Some(result.unwrap_or_else(|err| format!("Error: {err}")));
                view.refresh_skills(cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::ui) fn preview_skills_sync(&mut self, cx: &mut Context<Self>) {
        let Some(env) = self.skills.env.clone() else {
            return;
        };
        let project_root = self.skills.project_root();
        self.skills.preview = None;
        self.skills.notice = Some("Computing the sync plan…".to_owned());
        cx.spawn(async move |this, cx| {
            let request = sync_request(project_root.as_deref(), true);
            let result = cx
                .background_executor()
                .spawn(async move { run_sync(&env, &request).map(|o| o.plan) })
                .await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(plan) => {
                        view.skills.notice = Some(format!("Preview: {}", plan.summary()));
                        view.skills.preview = Some(plan);
                    }
                    Err(err) => view.skills.notice = Some(format!("Error: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn confirm_skills_sync(&mut self, cx: &mut Context<Self>) {
        if self.skills.preview.take().is_none() {
            return;
        }
        self.run_skills_job(
            Box::new(|env, project_root| {
                let outcome = run_sync(env, &sync_request(project_root, false))?;
                let failures = outcome.report.map_or(0, |r| r.failures().count());
                Ok(sync_message(&outcome.plan, failures))
            }),
            cx,
        );
    }

    pub(super) fn edit_skills_config(
        &mut self,
        edit: fn(&wells_core::skills::SkillsConfig, &str) -> wells_core::skills::SkillsConfig,
        arg: String,
        message: String,
        cx: &mut Context<Self>,
    ) {
        self.run_skills_job(
            Box::new(move |env, _| {
                let (config, _) = load_config(&env.config_path);
                save_config(&env.config_path, &edit(&config, &arg))?;
                Ok(message)
            }),
            cx,
        );
    }

    pub(super) fn trust_selected_skill(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.skills.selected_source().cloned() else {
            return;
        };
        let Some(repo) = self.skills.project_root() else {
            return;
        };
        self.skills.trust_review = false;
        self.run_skills_job(
            Box::new(move |env, _| {
                let store = wells_core::skills::TrustStore::load(&env.trust_path())?;
                store
                    .trusted(TrustRecord {
                        repo_root: repo,
                        name: source.name.clone(),
                        tree_sha256: source.tree_sha256.clone(),
                        trusted_at_ms: now_ms(),
                    })
                    .save(&env.trust_path())?;
                Ok(format!(
                    "Trusted {}. Sync now copies it into this project.",
                    source.name
                ))
            }),
            cx,
        );
    }

    pub(super) fn untrust_selected_skill(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.skills.selected_source().cloned() else {
            return;
        };
        let Some(repo) = self.skills.project_root() else {
            return;
        };
        self.run_skills_job(
            Box::new(move |env, _| {
                let store = wells_core::skills::TrustStore::load(&env.trust_path())?;
                store
                    .untrusted(&repo, &source.name)
                    .save(&env.trust_path())?;
                Ok(format!("{} is no longer trusted", source.name))
            }),
            cx,
        );
    }

    pub(super) fn remove_selected_skill(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.skills.selected_source().cloned() else {
            return;
        };
        if source.scope == Scope::Builtin {
            return;
        }
        self.skills.confirm_remove = false;
        self.skills.selected = None;
        self.run_skills_job(
            Box::new(move |env, project_root| {
                fs::remove_dir_all(&source.origin)
                    .map_err(|err| format!("cannot remove {}: {err}", source.origin.display()))?;
                let mut request = sync_request(project_root, false);
                request.filter.only = BTreeSet::from([source.name.clone()]);
                request.filter.scopes = BTreeSet::from([source.scope]);
                let outcome = run_sync(env, &request)?;
                Ok(format!(
                    "Removed {}. {}",
                    source.name,
                    sync_message(&outcome.plan, 0)
                ))
            }),
            cx,
        );
    }

    pub(in crate::ui) fn add_skill_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.run_skills_job(
            Box::new(move |env, project_root| {
                let name = folder
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .ok_or("the folder has no name")?;
                validate_custom_name(&name)?;
                let source = scan_dir_source(&folder, &name, Scope::Personal);
                if let Some(reason) = source.invalid {
                    return Err(format!("{name} cannot be added: {reason}"));
                }
                copy_skill_folder(&source, &env.personal_dir.join(&name))?;
                let mut request = sync_request(project_root, false);
                request.filter.only = BTreeSet::from([name.clone()]);
                request.filter.scopes = BTreeSet::from([Scope::Personal]);
                let outcome = run_sync(env, &request)?;
                Ok(format!("Added {name}. {}", sync_message(&outcome.plan, 0)))
            }),
            cx,
        );
    }
}
