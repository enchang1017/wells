//! Keeps a local [`WorkspaceLayout`] in step with the daemon-hosted shared layout (ADR-0030).
//!
//! Only Spaces, tabs, and split trees are shared. Active Space, active tabs, focus, zoom, and
//! panel toggles stay local to each client.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::Value;
use wells_core::RuntimePaths;

use crate::layout::WorkspaceLayout;
use crate::layout_ids::random_client_tag;
use crate::layout_merge::merge_layouts;
use crate::layout_sync_worker::{SyncCommand, SyncEvent, SyncWorker};
use crate::shared_layout::{SharedLayout, apply_shared};

/// Default delay between reconnect attempts.
pub const DEFAULT_LAYOUT_SYNC_RECONNECT: Duration = Duration::from_millis(500);

/// Minimum spacing between change checks in [`LayoutSync::publish_if_due`].
pub const PUBLISH_CHECK_INTERVAL: Duration = Duration::from_millis(100);

/// What changed during [`LayoutSync::poll`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncPoll {
    /// The shared part of the local layout was replaced or merged.
    pub layout_changed: bool,
    /// New connection state, when it changed.
    pub connection: Option<bool>,
    /// Messages for the status banner.
    pub messages: Vec<String>,
    /// Sessions moved into new tabs so a merge would not drop them.
    pub rehomed_sessions: Vec<String>,
}

#[derive(Debug, Clone)]
struct SyncBase {
    revision: u64,
    document: Option<SharedLayout>,
}

/// Shared layout client: merges remote documents into the local layout and publishes edits.
pub struct LayoutSync {
    worker: SyncWorker,
    tag: u32,
    base: Option<SyncBase>,
    last_sent: Option<SharedLayout>,
    doc_extra: BTreeMap<String, Value>,
    connected: bool,
    read_only: Option<String>,
    last_check: Option<Instant>,
    last_message: Option<String>,
}

impl LayoutSync {
    /// Starts syncing against the daemon at `paths.socket_path`.
    pub fn start(paths: &RuntimePaths) -> std::io::Result<Self> {
        Self::start_with_interval(paths, DEFAULT_LAYOUT_SYNC_RECONNECT)
    }

    /// Starts syncing with an explicit reconnect interval (used by tests).
    pub fn start_with_interval(
        paths: &RuntimePaths,
        reconnect_interval: Duration,
    ) -> std::io::Result<Self> {
        let worker = SyncWorker::start(paths.socket_path.clone(), reconnect_interval)?;
        Ok(Self {
            worker,
            tag: random_client_tag(),
            base: None,
            last_sent: None,
            doc_extra: BTreeMap::new(),
            connected: false,
            read_only: None,
            last_check: None,
            last_message: None,
        })
    }

    /// Switches `layout` to this client's id namespace so new ids never collide.
    pub fn adopt(&self, layout: &mut WorkspaceLayout) {
        layout.set_id_tag(self.tag);
    }

    /// Client id tag used for new pane, tab, and Space ids.
    pub fn client_tag(&self) -> u32 {
        self.tag
    }

    /// Whether the worker is connected to the daemon.
    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// Whether the daemon document has been merged, found empty, or found unusable.
    pub fn has_synced(&self) -> bool {
        self.base.is_some() || self.read_only.is_some()
    }

    /// Revision of the last daemon document merged or stored.
    pub fn revision(&self) -> Option<u64> {
        self.base.as_ref().map(|base| base.revision)
    }

    /// Publishes the shared part of `layout` when it changed; returns whether it was sent.
    pub fn publish(&mut self, layout: &WorkspaceLayout) -> bool {
        if !self.connected || self.read_only.is_some() {
            return false;
        }
        let Some(base_revision) = self.base.as_ref().map(|base| base.revision) else {
            return false;
        };
        let shared = SharedLayout::from_layout(layout);
        if self.last_sent.as_ref() == Some(&shared) {
            return false;
        }
        self.send(base_revision, shared)
    }

    /// Like [`Self::publish`], but checks at most once per [`PUBLISH_CHECK_INTERVAL`].
    pub fn publish_if_due(&mut self, layout: &WorkspaceLayout) -> bool {
        let now = Instant::now();
        if self
            .last_check
            .is_some_and(|last| now.duration_since(last) < PUBLISH_CHECK_INTERVAL)
        {
            return false;
        }
        self.last_check = Some(now);
        self.publish(layout)
    }

    /// Drains worker events, merging remote changes into `layout`.
    pub fn poll(&mut self, layout: &mut WorkspaceLayout) -> SyncPoll {
        let mut out = SyncPoll::default();
        while let Some(event) = self.worker.try_recv() {
            self.handle(event, layout, &mut out);
        }
        out
    }

    fn handle(&mut self, event: SyncEvent, layout: &mut WorkspaceLayout, out: &mut SyncPoll) {
        match event {
            SyncEvent::Connected(connected) => {
                self.connected = connected;
                self.last_sent = None;
                out.connection = Some(connected);
            }
            SyncEvent::Remote { revision, document } => {
                self.on_remote(revision, document, layout, out);
            }
            SyncEvent::Stored { revision, document } => {
                self.on_stored(revision, &document, out);
            }
            SyncEvent::Failed(message) => self.report(message, out),
            SyncEvent::Unsupported(message) => {
                self.read_only = Some(message.clone());
                self.report(message, out);
            }
        }
    }

    fn report(&mut self, message: String, out: &mut SyncPoll) {
        if self.last_message.as_deref() == Some(message.as_str()) {
            return;
        }
        self.last_message = Some(message.clone());
        out.messages.push(message);
    }

    fn on_remote(
        &mut self,
        revision: u64,
        document: Option<Value>,
        layout: &mut WorkspaceLayout,
        out: &mut SyncPoll,
    ) {
        let Some(document) = document else {
            self.base = Some(SyncBase {
                revision,
                document: None,
            });
            self.read_only = None;
            self.last_sent = None;
            self.publish(layout);
            return;
        };
        let theirs = match SharedLayout::from_document(&document) {
            Ok(theirs) => theirs,
            Err(err) => {
                let message = err.to_string();
                self.read_only = Some(message.clone());
                self.report(message, out);
                return;
            }
        };
        self.read_only = None;
        self.last_message = None;
        self.merge_remote(revision, theirs, layout, out);
    }

    fn merge_remote(
        &mut self,
        revision: u64,
        theirs: SharedLayout,
        layout: &mut WorkspaceLayout,
        out: &mut SyncPoll,
    ) {
        let mine = SharedLayout::from_layout(layout);
        let base_doc = self.base.as_ref().and_then(|base| base.document.clone());
        let outcome = merge_layouts(base_doc.as_ref(), &mine, &theirs, layout);
        let mut merged = outcome.layout;
        if merged.spaces != mine.spaces {
            apply_shared(layout, &merged);
            out.layout_changed = true;
            merged = SharedLayout {
                extra: merged.extra,
                ..SharedLayout::from_layout(layout)
            };
        }
        out.rehomed_sessions.extend(outcome.rehomed_sessions);
        self.doc_extra = theirs.extra.clone();
        let differs = merged.spaces != theirs.spaces;
        self.base = Some(SyncBase {
            revision,
            document: Some(theirs.clone()),
        });
        self.last_sent = Some(SharedLayout {
            extra: BTreeMap::new(),
            ..theirs
        });
        if differs {
            self.send(revision, merged);
        }
    }

    fn on_stored(&mut self, revision: u64, document: &Value, out: &mut SyncPoll) {
        match SharedLayout::from_document(document) {
            Ok(stored) => {
                self.base = Some(SyncBase {
                    revision,
                    document: Some(stored),
                });
            }
            Err(err) => self.report(format!("stored layout unreadable: {err}"), out),
        }
    }

    fn send(&mut self, base_revision: u64, shared: SharedLayout) -> bool {
        let document = SharedLayout {
            spaces: shared.spaces.clone(),
            extra: self.doc_extra.clone(),
        }
        .to_document();
        let sent = self.worker.send(SyncCommand::Publish {
            base_revision,
            document,
        });
        if sent {
            self.last_sent = Some(SharedLayout {
                spaces: shared.spaces,
                extra: BTreeMap::new(),
            });
        }
        sent
    }
}
