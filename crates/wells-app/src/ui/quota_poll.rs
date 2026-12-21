use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::PathBuf;

use gpui::Context;
use wells_core::quota::fetch::{FetchEnv, FetchOutcome, FetchScheduler, FetchSettings, fetch_due};
use wells_core::quota::{LocalReader, QuotaProvider, QuotaSnapshot, installed_providers};

use super::WellsAppView;
use super::quota_ui::{QUOTA_POLL, QuotaEnv};

struct PollState {
    reader: LocalReader,
    scheduler: FetchScheduler,
}

struct PollInput {
    search_path: Option<OsString>,
    fetch: FetchSettings,
}

struct PollResult {
    state: PollState,
    local: BTreeMap<QuotaProvider, QuotaSnapshot>,
    installed: BTreeSet<QuotaProvider>,
    fetched: Vec<FetchOutcome>,
}

fn epoch_now() -> i64 {
    i64::try_from(wells_core::now_epoch_ms() / 1000).unwrap_or(0)
}

fn poll_once(mut state: PollState, input: PollInput) -> PollResult {
    let now = epoch_now();
    let local = state.reader.read_all(now);
    let sources = state.reader.sources();
    let installed = installed_providers(sources, input.search_path.as_deref());
    let fetched = if input.fetch.any() {
        let env = FetchEnv::new(&sources.home, input.search_path);
        fetch_due(&env, &input.fetch, &mut state.scheduler, &local, now)
    } else {
        Vec::new()
    };
    PollResult {
        state,
        local,
        installed,
        fetched,
    }
}

impl WellsAppView {
    pub(super) fn enable_quota(
        &mut self,
        env: QuotaEnv,
        settings_path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.quota.load(settings_path);
        self.quota.env = Some(env.clone());
        let mut state = Some(PollState {
            reader: LocalReader::new(env.sources),
            scheduler: FetchScheduler::default(),
        });
        let task = cx.spawn(async move |this, cx| {
            while let Some(current) = state.take() {
                let Ok(input) = this.update(cx, |view, _| view.quota_poll_input()) else {
                    break;
                };
                let result = cx
                    .background_executor()
                    .spawn(async move { poll_once(current, input) })
                    .await;
                let applied = this.update(cx, |view, cx| {
                    view.apply_quota_poll(result.local, result.installed, result.fetched);
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
                state = Some(result.state);
                cx.background_executor().timer(QUOTA_POLL).await;
            }
        });
        self.quota.task = Some(task);
    }

    fn quota_poll_input(&self) -> PollInput {
        let fixed = self.quota.env.as_ref().and_then(|e| e.search_path.clone());
        let search_path = fixed.or_else(|| {
            let path = self.restore_search_path();
            (!path.is_empty()).then(|| OsString::from(path))
        });
        PollInput {
            search_path,
            fetch: self.quota.settings.fetch.clone(),
        }
    }

    fn apply_quota_poll(
        &mut self,
        local: BTreeMap<QuotaProvider, QuotaSnapshot>,
        installed: BTreeSet<QuotaProvider>,
        fetched: Vec<FetchOutcome>,
    ) {
        self.quota.snapshots = local;
        self.quota.installed = installed;
        let now = epoch_now();
        for (provider, result) in fetched {
            self.quota.fetch_checked.insert(provider, now);
            match result {
                Ok(snapshot) => {
                    self.quota.fetch_errors.remove(&provider);
                    self.quota.api_snapshots.insert(provider, snapshot);
                }
                Err(err) => {
                    eprintln!(
                        "wells: usage check for {} failed: {}",
                        provider.id(),
                        err.summary()
                    );
                    self.quota.fetch_errors.insert(provider, err.summary());
                }
            }
        }
    }

    pub(super) fn set_usage_fetch(&mut self, provider: QuotaProvider, on: bool) {
        self.quota.settings.fetch.set(provider, on);
        if !on {
            self.quota.api_snapshots.remove(&provider);
            self.quota.fetch_errors.remove(&provider);
            self.quota.fetch_checked.remove(&provider);
        }
        self.quota.save();
    }
}
