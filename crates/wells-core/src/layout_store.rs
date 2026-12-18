//! Daemon-hosted shared workspace layout document with optimistic revisions (ADR-0030).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;
use wells_protocol::{
    DEFAULT_LAYOUT_WATCH_TIMEOUT_MS, JsonRpcError, LayoutGetResult, LayoutUpdateParams,
    LayoutUpdateResult, LayoutWatchParams, LayoutWatchResult, MAX_LAYOUT_WATCH_TIMEOUT_MS,
};

use crate::error::CoreError;
use crate::statefile::{read_json, write_json_atomic};

/// File name of the persisted shared layout under `<state_dir>/layout/`.
pub const SHARED_LAYOUT_FILE: &str = "shared-layout.json";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct StoredLayout {
    revision: u64,
    #[serde(default)]
    document: Option<Value>,
}

/// Opaque, revisioned layout document shared by every client of one daemon.
#[derive(Debug)]
pub struct LayoutStore {
    path: Option<PathBuf>,
    state: Mutex<StoredLayout>,
    changed: watch::Sender<u64>,
}

impl LayoutStore {
    /// Creates a store that is not persisted to disk.
    pub fn in_memory() -> Self {
        Self::with_state(None, StoredLayout::default())
    }

    /// Opens the store persisted at `<state_dir>/layout/shared-layout.json`.
    ///
    /// An unreadable document is renamed aside (never deleted) and the store starts empty.
    pub fn open(state_dir: &Path) -> Result<Self, CoreError> {
        let path = state_dir.join("layout").join(SHARED_LAYOUT_FILE);
        let stored = match read_json::<StoredLayout>(&path) {
            Ok(found) => found.unwrap_or_default(),
            Err(CoreError::InvalidStateFile { detail, .. }) => {
                let aside = quarantine(&path)?;
                eprintln!(
                    "wells: shared layout {path:?} is invalid ({detail}); moved to {aside:?}"
                );
                StoredLayout::default()
            }
            Err(err) => return Err(err),
        };
        Ok(Self::with_state(Some(path), stored))
    }

    fn with_state(path: Option<PathBuf>, stored: StoredLayout) -> Self {
        let (changed, _) = watch::channel(stored.revision);
        Self {
            path,
            state: Mutex::new(stored),
            changed,
        }
    }

    /// Returns the persisted file path, if any.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Returns the current revision and document.
    pub fn get(&self) -> LayoutGetResult {
        let state = self.lock();
        LayoutGetResult {
            revision: state.revision,
            document: state.document.clone(),
        }
    }

    /// Stores `params.document` when `params.base_revision` is current.
    pub fn update(&self, params: LayoutUpdateParams) -> Result<LayoutUpdateResult, JsonRpcError> {
        if !params.document.is_object() {
            return Err(JsonRpcError::invalid_params(
                "layout document must be a JSON object",
            ));
        }
        let mut state = self.lock();
        if params.base_revision != state.revision {
            return Err(JsonRpcError::layout_conflict(
                state.revision,
                state.document.clone(),
            ));
        }
        let next = StoredLayout {
            revision: state.revision.saturating_add(1),
            document: Some(params.document),
        };
        if let Some(path) = &self.path {
            write_json_atomic(path, &next).map_err(|err| {
                JsonRpcError::internal_error(format!("failed to persist shared layout: {err}"))
            })?;
        }
        let revision = next.revision;
        *state = next;
        drop(state);
        self.changed.send_replace(revision);
        Ok(LayoutUpdateResult { revision })
    }

    /// Waits until the revision differs from `params.since_revision` or the timeout elapses.
    pub async fn watch(&self, params: LayoutWatchParams) -> LayoutWatchResult {
        let timeout_ms = params
            .timeout_ms
            .unwrap_or(DEFAULT_LAYOUT_WATCH_TIMEOUT_MS)
            .min(MAX_LAYOUT_WATCH_TIMEOUT_MS);
        let mut rx = self.changed.subscribe();
        let wait = async {
            loop {
                let current = *rx.borrow_and_update();
                if current != params.since_revision {
                    return current;
                }
                if rx.changed().await.is_err() {
                    return current;
                }
            }
        };
        match tokio::time::timeout(Duration::from_millis(timeout_ms), wait).await {
            Ok(revision) => LayoutWatchResult {
                revision,
                changed: revision != params.since_revision,
            },
            Err(_) => {
                let revision = *self.changed.borrow();
                LayoutWatchResult {
                    revision,
                    changed: revision != params.since_revision,
                }
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StoredLayout> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn quarantine(path: &Path) -> Result<PathBuf, CoreError> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let aside = path.with_extension(format!("json.corrupt-{stamp}"));
    fs::rename(path, &aside)?;
    Ok(aside)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;
    use wells_protocol::{LayoutConflictData, error_code};

    use super::*;

    fn update(store: &LayoutStore, base: u64, doc: Value) -> Result<u64, JsonRpcError> {
        store
            .update(LayoutUpdateParams {
                base_revision: base,
                document: doc,
            })
            .map(|r| r.revision)
    }

    #[test]
    fn empty_store_reports_revision_zero_without_document() {
        let store = LayoutStore::in_memory();
        assert_eq!(
            store.get(),
            LayoutGetResult {
                revision: 0,
                document: None
            }
        );
    }

    #[test]
    fn update_requires_current_base_revision_and_returns_conflict_snapshot() {
        let store = LayoutStore::in_memory();
        assert_eq!(update(&store, 0, json!({ "a": 1 })), Ok(1));
        let err = update(&store, 0, json!({ "a": 2 })).expect_err("stale base");
        assert_eq!(err.code, error_code::LAYOUT_CONFLICT);
        let data = LayoutConflictData::from_error(&err).expect("conflict data");
        assert_eq!(data.revision, 1);
        assert_eq!(data.document, Some(json!({ "a": 1 })));
        assert_eq!(update(&store, 1, json!({ "a": 3 })), Ok(2));
        assert_eq!(store.get().document, Some(json!({ "a": 3 })));
    }

    #[test]
    fn update_rejects_non_object_documents() {
        let store = LayoutStore::in_memory();
        let err = update(&store, 0, json!([1, 2])).expect_err("array rejected");
        assert_eq!(err.code, error_code::INVALID_PARAMS);
        assert_eq!(store.get().revision, 0);
    }

    #[test]
    fn persisted_document_survives_reopen() {
        let dir = std::env::temp_dir().join(format!("wells-layout-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = LayoutStore::open(&dir).expect("open");
        assert_eq!(update(&store, 0, json!({ "spaces": [] })), Ok(1));
        drop(store);
        let reopened = LayoutStore::open(&dir).expect("reopen");
        assert_eq!(reopened.get().revision, 1);
        assert_eq!(reopened.get().document, Some(json!({ "spaces": [] })));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn corrupt_file_is_moved_aside_and_store_starts_empty() {
        let dir = std::env::temp_dir().join(format!("wells-layout-corrupt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("layout").join(SHARED_LAYOUT_FILE);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, b"{not json").expect("write corrupt");
        let store = LayoutStore::open(&dir).expect("open despite corruption");
        assert_eq!(store.get().revision, 0);
        assert!(!path.exists());
        let kept = fs::read_dir(path.parent().expect("parent"))
            .expect("list")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains("corrupt"));
        assert!(kept, "corrupt bytes must be preserved aside");
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[tokio::test]
    async fn watch_returns_immediately_when_revision_already_differs() {
        let store = LayoutStore::in_memory();
        update(&store, 0, json!({})).expect("seed");
        let result = store
            .watch(LayoutWatchParams {
                since_revision: 0,
                timeout_ms: Some(5_000),
            })
            .await;
        assert_eq!(
            result,
            LayoutWatchResult {
                revision: 1,
                changed: true
            }
        );
    }

    #[tokio::test]
    async fn watch_wakes_on_update_and_times_out_without_change() {
        let store = Arc::new(LayoutStore::in_memory());
        let idle = store
            .watch(LayoutWatchParams {
                since_revision: 0,
                timeout_ms: Some(20),
            })
            .await;
        assert!(!idle.changed);

        let waiter = {
            let store = Arc::clone(&store);
            tokio::spawn(async move {
                store
                    .watch(LayoutWatchParams {
                        since_revision: 0,
                        timeout_ms: Some(5_000),
                    })
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        update(&store, 0, json!({ "x": 1 })).expect("update");
        let woke = waiter.await.expect("join");
        assert!(woke.changed);
        assert_eq!(woke.revision, 1);
    }
}
