use std::collections::BTreeSet;
use std::time::Duration;

use gpui::Context;
use wells_core::skills::{
    AUTO_SYNC_DEBOUNCE_MS, Action, PlanItem, SyncOutcome, auto_sync_request, now_ms,
    personal_fingerprints, run_sync,
};

use crate::panels::{InboxDraft, InboxKind, InboxTarget};
use crate::ui::WellsAppView;

const POLL: Duration = Duration::from_secs(1);

fn skipped(item: &PlanItem) -> bool {
    matches!(
        item.action,
        Action::Modified | Action::Unmanaged | Action::Keep
    )
}

impl WellsAppView {
    pub(super) fn start_skills_auto_poll(&mut self, cx: &mut Context<Self>) {
        if self.skills.auto.poller {
            return;
        }
        self.skills.auto.poller = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let alive = this.update(cx, |view, cx| view.skills_auto_tick(now_ms(), cx));
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(in crate::ui) fn skills_auto_tick(&mut self, now: u64, cx: &mut Context<Self>) {
        let Some(env) = self.skills.env.as_ref() else {
            return;
        };
        if !self.skills.auto_sync_on() {
            self.skills.auto.debouncer.reset();
            return;
        }
        let fingerprints = personal_fingerprints(&env.personal_dir);
        self.skills.auto.debouncer.observe(fingerprints, now);
        if self.skills.auto.running {
            return;
        }
        let due = self
            .skills
            .auto
            .debouncer
            .take_due(now, AUTO_SYNC_DEBOUNCE_MS);
        if !due.is_empty() {
            self.run_auto_sync(due, cx);
        }
    }

    fn run_auto_sync(&mut self, names: BTreeSet<String>, cx: &mut Context<Self>) {
        let Some(env) = self.skills.env.clone() else {
            return;
        };
        self.skills.auto.running = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { run_sync(&env, &auto_sync_request(names)) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.skills.auto.running = false;
                match result {
                    Ok(outcome) => view.finish_auto_sync(&outcome),
                    Err(err) => view.skills.notice = Some(format!("Auto-sync failed: {err}")),
                }
                view.refresh_skills(cx);
            });
        })
        .detach();
    }

    fn finish_auto_sync(&mut self, outcome: &SyncOutcome) {
        let skipped: Vec<&PlanItem> = outcome.plan.items.iter().filter(|i| skipped(i)).collect();
        self.skills.auto.last_sync_ms = Some(now_ms());
        self.skills.auto.last_skipped = skipped.len();
        for item in skipped {
            let tree = item
                .source
                .and_then(|i| outcome.loaded.catalog.skills.get(i))
                .map(|s| s.tree_sha256.clone())
                .unwrap_or_default();
            if self.skills.auto.dedupe.should_notify(item, &tree) {
                self.push_inbox(skip_draft(item));
            }
        }
        self.skills.notice = Some(format!("Auto-sync: {}", outcome.plan.summary()));
    }
}

fn skip_draft(item: &PlanItem) -> InboxDraft {
    let target = item.target.map_or("project", |t| t.label());
    InboxDraft {
        kind: InboxKind::Warning,
        source: "skills".to_owned(),
        title: format!("Skill {} was not auto-synced to {target}", item.name),
        body: format!(
            "{}: {}",
            item.dir.display(),
            item.reason.clone().unwrap_or_default()
        ),
        target: InboxTarget::None,
        dedupe_key: format!("skills:{}:{}", item.name, item.dir.display()),
    }
}
