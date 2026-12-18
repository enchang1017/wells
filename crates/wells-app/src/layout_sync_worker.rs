//! Background transport for the daemon-hosted shared layout (`layout.get/update/watch`).

use std::path::{Path, PathBuf};
use std::sync::mpsc as std_mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{mpsc, watch};
use wells_core::{CoreError, DaemonClient};
use wells_protocol::{
    JsonRpcError, LayoutConflictData, LayoutGetParams, LayoutGetResult, LayoutUpdateParams,
    LayoutUpdateResult, LayoutWatchParams, LayoutWatchResult, error_code, method,
};

const WATCH_TIMEOUT_MS: u64 = 20_000;
const WATCH_RPC_TIMEOUT: Duration = Duration::from_secs(30);
const UNSUPPORTED_RETRY: Duration = Duration::from_secs(30);

/// Command sent from the UI thread to the sync worker.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncCommand {
    /// Store `document`, derived from `base_revision`.
    Publish {
        /// Revision the document was derived from.
        base_revision: u64,
        /// Complete shared layout document.
        document: Value,
    },
}

/// Event reported by the sync worker.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncEvent {
    /// Connection state changed.
    Connected(bool),
    /// The daemon holds `document` at `revision` (initial read, remote change, or conflict).
    Remote {
        /// Current revision.
        revision: u64,
        /// Current document (`None` when nothing has been stored yet).
        document: Option<Value>,
    },
    /// Our own publish was stored as `revision`.
    Stored {
        /// Revision assigned by the daemon.
        revision: u64,
        /// The stored document.
        document: Value,
    },
    /// A non-fatal error worth showing to the user.
    Failed(String),
    /// The daemon predates shared layouts; the worker retries slowly.
    Unsupported(String),
}

/// Handle to the worker thread; dropping it stops the worker.
pub struct SyncWorker {
    cmd_tx: mpsc::UnboundedSender<SyncCommand>,
    event_rx: std_mpsc::Receiver<SyncEvent>,
    shutdown_tx: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl SyncWorker {
    /// Starts a worker targeting `socket_path`, retrying every `reconnect_interval`.
    pub fn start(socket_path: PathBuf, reconnect_interval: Duration) -> std::io::Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = std_mpsc::channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let thread = thread::Builder::new()
            .name("wells-layout-sync".to_owned())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(err) => {
                        let _ = event_tx.send(SyncEvent::Failed(format!(
                            "layout sync runtime failed to start: {err}"
                        )));
                        return;
                    }
                };
                let link = Link {
                    socket_path,
                    reconnect_interval,
                    cmd_rx,
                    event_tx,
                    shutdown_rx,
                };
                runtime.block_on(link.run());
            })?;
        Ok(Self {
            cmd_tx,
            event_rx,
            shutdown_tx,
            thread: Some(thread),
        })
    }

    /// Enqueues a command; returns `false` once the worker has stopped.
    pub fn send(&self, cmd: SyncCommand) -> bool {
        self.cmd_tx.send(cmd).is_ok()
    }

    /// Returns the next pending event without blocking.
    pub fn try_recv(&self) -> Option<SyncEvent> {
        self.event_rx.try_recv().ok()
    }
}

impl Drop for SyncWorker {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("wells-app: layout sync worker panicked");
        }
    }
}

enum Exit {
    Shutdown,
    Disconnected,
    Unsupported,
}

struct OwnWrite {
    chain_start: u64,
    stored: u64,
}

#[derive(Default)]
struct Cursor {
    known: u64,
    own: Option<OwnWrite>,
}

struct Link {
    socket_path: PathBuf,
    reconnect_interval: Duration,
    cmd_rx: mpsc::UnboundedReceiver<SyncCommand>,
    event_tx: std_mpsc::Sender<SyncEvent>,
    shutdown_rx: watch::Receiver<bool>,
}

impl Link {
    async fn run(mut self) {
        loop {
            if *self.shutdown_rx.borrow() {
                return;
            }
            match DaemonClient::connect(&self.socket_path).await {
                Ok(client) => {
                    self.emit(SyncEvent::Connected(true));
                    let exit = self.serve(client).await;
                    self.emit(SyncEvent::Connected(false));
                    match exit {
                        Exit::Shutdown => return,
                        Exit::Unsupported => {
                            if self.idle(UNSUPPORTED_RETRY).await {
                                return;
                            }
                            continue;
                        }
                        Exit::Disconnected => {}
                    }
                }
                Err(CoreError::DaemonNotRunning { .. }) => {}
                Err(err) => self.emit(SyncEvent::Failed(format!("layout sync: {err}"))),
            }
            if self.idle(self.reconnect_interval).await {
                return;
            }
        }
    }

    async fn idle(&mut self, duration: Duration) -> bool {
        let sleep = tokio::time::sleep(duration);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => return *self.shutdown_rx.borrow(),
                changed = self.shutdown_rx.changed() => {
                    if changed.is_err() || *self.shutdown_rx.borrow() {
                        return true;
                    }
                }
                cmd = self.cmd_rx.recv() => {
                    if cmd.is_none() {
                        return true;
                    }
                }
            }
        }
    }

    async fn serve(&mut self, mut client: DaemonClient) -> Exit {
        let mut cursor = Cursor::default();
        if let Err(exit) = self.initial_snapshot(&mut client, &mut cursor).await {
            return exit;
        }
        let (rev_tx, mut rev_rx) = mpsc::unbounded_channel();
        let watcher = tokio::spawn(watch_revisions(
            self.socket_path.clone(),
            cursor.known,
            rev_tx,
        ));
        let exit = loop {
            tokio::select! {
                changed = self.shutdown_rx.changed() => {
                    if changed.is_err() || *self.shutdown_rx.borrow() {
                        break Exit::Shutdown;
                    }
                }
                cmd = self.cmd_rx.recv() => {
                    let Some(SyncCommand::Publish { base_revision, document }) = cmd else {
                        break Exit::Shutdown;
                    };
                    if !self.publish(&mut client, &mut cursor, base_revision, document).await {
                        break Exit::Disconnected;
                    }
                }
                revision = rev_rx.recv() => {
                    let Some(revision) = revision else {
                        break Exit::Disconnected;
                    };
                    if revision > cursor.known && !self.refresh(&mut client, &mut cursor.known).await {
                        break Exit::Disconnected;
                    }
                }
            }
        };
        watcher.abort();
        exit
    }

    async fn initial_snapshot(
        &mut self,
        client: &mut DaemonClient,
        cursor: &mut Cursor,
    ) -> Result<(), Exit> {
        match client
            .call::<_, LayoutGetResult>(method::LAYOUT_GET, &LayoutGetParams {})
            .await
        {
            Ok(snapshot) => {
                cursor.known = snapshot.revision;
                self.emit(SyncEvent::Remote {
                    revision: snapshot.revision,
                    document: snapshot.document,
                });
            }
            Err(CoreError::RpcError(err)) if err.code == error_code::METHOD_NOT_FOUND => {
                self.emit(SyncEvent::Unsupported(
                    "daemon does not support shared layouts; restart it to sync windows".into(),
                ));
                return Err(Exit::Unsupported);
            }
            Err(err) => {
                self.emit(SyncEvent::Failed(format!("layout.get failed: {err}")));
                return Err(Exit::Disconnected);
            }
        }
        Ok(())
    }

    async fn publish(
        &mut self,
        client: &mut DaemonClient,
        cursor: &mut Cursor,
        requested: u64,
        document: Value,
    ) -> bool {
        let base_revision = rebase(requested, cursor.known, cursor.own.as_ref());
        let chain_start = match &cursor.own {
            Some(prev) if base_revision != requested => prev.chain_start,
            _ => requested,
        };
        let params = LayoutUpdateParams {
            base_revision,
            document: document.clone(),
        };
        let outcome = client
            .call::<_, LayoutUpdateResult>(method::LAYOUT_UPDATE, &params)
            .await;
        cursor.own = None;
        match outcome {
            Ok(result) => {
                cursor.known = cursor.known.max(result.revision);
                cursor.own = Some(OwnWrite {
                    chain_start,
                    stored: result.revision,
                });
                self.emit(SyncEvent::Stored {
                    revision: result.revision,
                    document,
                });
                true
            }
            Err(CoreError::RpcError(err)) => {
                self.on_rejected(cursor, &err);
                true
            }
            Err(err) => {
                self.emit(SyncEvent::Failed(format!("layout.update failed: {err}")));
                false
            }
        }
    }

    fn on_rejected(&mut self, cursor: &mut Cursor, err: &JsonRpcError) {
        match LayoutConflictData::from_error(err) {
            Some(conflict) => {
                cursor.known = cursor.known.max(conflict.revision);
                self.emit(SyncEvent::Remote {
                    revision: conflict.revision,
                    document: conflict.document,
                });
            }
            None => self.emit(SyncEvent::Failed(format!(
                "layout.update rejected: {}",
                err.message
            ))),
        }
    }

    async fn refresh(&mut self, client: &mut DaemonClient, known: &mut u64) -> bool {
        match client
            .call::<_, LayoutGetResult>(method::LAYOUT_GET, &LayoutGetParams {})
            .await
        {
            Ok(snapshot) => {
                *known = snapshot.revision;
                self.emit(SyncEvent::Remote {
                    revision: snapshot.revision,
                    document: snapshot.document,
                });
                true
            }
            Err(err) => {
                self.emit(SyncEvent::Failed(format!("layout.get failed: {err}")));
                false
            }
        }
    }

    fn emit(&self, event: SyncEvent) {
        if self.event_tx.send(event).is_err() {
            eprintln!("wells-app: layout sync event dropped; UI receiver is gone");
        }
    }
}

fn rebase(requested: u64, known: u64, own: Option<&OwnWrite>) -> u64 {
    match own {
        Some(own) if own.stored == known && (own.chain_start..=own.stored).contains(&requested) => {
            known
        }
        _ => requested,
    }
}

async fn watch_revisions(socket_path: PathBuf, mut since: u64, tx: mpsc::UnboundedSender<u64>) {
    let Ok(client) = connect(&socket_path).await else {
        return;
    };
    let mut client = client.with_timeout(WATCH_RPC_TIMEOUT);
    loop {
        let params = LayoutWatchParams {
            since_revision: since,
            timeout_ms: Some(WATCH_TIMEOUT_MS),
        };
        match client
            .call::<_, LayoutWatchResult>(method::LAYOUT_WATCH, &params)
            .await
        {
            Ok(result) if result.changed => {
                since = result.revision;
                if tx.send(result.revision).is_err() {
                    return;
                }
            }
            Ok(_) => {}
            Err(_) => return,
        }
    }
}

async fn connect(socket_path: &Path) -> Result<DaemonClient, CoreError> {
    DaemonClient::connect(socket_path).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebase_only_chains_onto_our_own_latest_write() {
        let own = OwnWrite {
            chain_start: 4,
            stored: 6,
        };
        assert_eq!(rebase(4, 6, Some(&own)), 6);
        assert_eq!(rebase(5, 6, Some(&own)), 6);
        assert_eq!(rebase(6, 6, Some(&own)), 6);
        assert_eq!(rebase(4, 7, Some(&own)), 4);
        assert_eq!(rebase(3, 6, Some(&own)), 3);
        assert_eq!(rebase(4, 6, None), 4);
    }
}
