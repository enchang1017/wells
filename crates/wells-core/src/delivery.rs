//! Draft protection and managed FIFO message delivery engine (F37, ADR-0021).
//!
//! Tracks interactive user typing and bracketed paste streams (`\x1b[200~` ... `\x1b[201~`)
//! arriving through `session.attach` / `write_raw_input`, defers automated `session.deliver`
//! payloads until the user finishes or submits their draft, refuses to auto-confirm `Blocked`
//! (`Needs You`) sessions by default, serializes concurrent injections in FIFO order, and
//! deduplicates repeated deliveries via bounded `idempotency_key` tracking.

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, oneshot};
use wells_protocol::DeliveryStatus;

/// Default draft inactivity window (milliseconds) before flushing deferred automated messages.
pub const DEFAULT_DELIVERY_QUIET_MS: u64 = 1_500;

/// Default maximum wait duration (milliseconds) when `SessionDeliverParams.timeout_ms` is omitted.
pub const DEFAULT_DELIVERY_TIMEOUT_MS: u64 = 30_000;

/// Bounded number of completed `idempotency_key`s retained per session for deduplication.
pub const MAX_DELIVERY_IDEMPOTENCY_KEYS: usize = 256;

/// Reason reported when `session.deliver` refuses to write to a `Blocked` (`Needs You`) session.
pub const BLOCKED_REFUSED_REASON: &str =
    "session is blocked (Needs You); refusing to auto-confirm without explicit reply";

/// Reason reported when `session.deliver` ignores a duplicate `idempotency_key`.
pub const DUPLICATE_IGNORED_REASON: &str = "duplicate idempotency_key ignored";

const BRACKETED_PASTE_START: &[u8] = b"\x1b[200~";
const BRACKETED_PASTE_END: &[u8] = b"\x1b[201~";
const FOCUS_IN: &[u8] = b"\x1b[I";
const FOCUS_OUT: &[u8] = b"\x1b[O";

static DELIVERY_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Allocates a unique monotonic delivery identifier (`"dlv-1"`, `"dlv-2"`, ...).
pub fn next_delivery_id() -> String {
    let n = DELIVERY_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("dlv-{n}")
}

/// Summary of how an interactive input chunk affected [`DraftActivity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DraftObservation {
    /// `true` if a draft submit/abort key (`\r`, `\n`, `Ctrl-C`, `Ctrl-D`, `Ctrl-U`) cleared an active draft.
    pub draft_cleared: bool,
    /// `true` if bracketed paste mode ended during this chunk.
    pub paste_ended: bool,
}

/// Per-session interactive user draft and bracketed-paste activity state.
///
/// Fed exclusively by interactive raw PTY input (`write_raw_input`), never by automated
/// `session.deliver` writes.
#[derive(Debug, Clone, Default)]
pub struct DraftActivity {
    /// `true` between `\x1b[200~` and `\x1b[201~` (cleared on last attached client disconnect).
    pub in_bracketed_paste: bool,
    /// `true` when interactive typing/editing/pasting occurred without a subsequent submit/abort byte.
    pub has_unsubmitted_draft: bool,
    /// Timestamp of the most recent interactive typing/editing/paste byte.
    pub last_user_input_at: Option<Instant>,
    /// Bounded partial escape-sequence matcher (<= 6 bytes) handling split chunk boundaries.
    esc_buf: Vec<u8>,
}

impl DraftActivity {
    /// Creates an idle [`DraftActivity`] with no active draft or paste.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds raw interactive user input bytes into the draft detector at timestamp `now`.
    ///
    /// Handles bracketed paste start (`\x1b[200~`) and end (`\x1b[201~`) across arbitrary
    /// 1-byte chunk splits, ignores terminal focus events (`\x1b[I` / `\x1b[O`), keeps drafts
    /// active through newlines *inside* bracketed paste, and clears `has_unsubmitted_draft` on
    /// `\r`, `\n`, `Ctrl-C` (`0x03`), `Ctrl-D` (`0x04`), or `Ctrl-U` (`0x15`) outside paste.
    pub fn observe_input(&mut self, bytes: &[u8], now: Instant) -> DraftObservation {
        let mut obs = DraftObservation::default();
        for &b in bytes {
            self.feed_byte(b, now, &mut obs);
        }
        obs
    }

    /// Clears `in_bracketed_paste` and any partial escape buffer (called when the last attached
    /// interactive client disconnects so a mid-paste disconnect can never wedge delivery forever).
    ///
    /// Returns `true` if `in_bracketed_paste` was previously active.
    pub fn clear_bracketed_paste(&mut self) -> bool {
        self.esc_buf.clear();
        let was_pasting = self.in_bracketed_paste;
        self.in_bracketed_paste = false;
        was_pasting
    }

    fn feed_byte(&mut self, b: u8, now: Instant, obs: &mut DraftObservation) {
        if self.esc_buf.is_empty() {
            if b == 0x1b {
                self.esc_buf.push(0x1b);
            } else {
                self.apply_plain_byte(b, now, obs);
            }
            return;
        }

        self.esc_buf.push(b);

        if self.esc_buf.as_slice() == BRACKETED_PASTE_START {
            self.esc_buf.clear();
            self.in_bracketed_paste = true;
            self.has_unsubmitted_draft = true;
            self.last_user_input_at = Some(now);
            return;
        }
        if self.esc_buf.as_slice() == BRACKETED_PASTE_END {
            self.esc_buf.clear();
            if self.in_bracketed_paste {
                self.in_bracketed_paste = false;
                obs.paste_ended = true;
            }
            self.has_unsubmitted_draft = true;
            self.last_user_input_at = Some(now);
            return;
        }
        if self.esc_buf.as_slice() == FOCUS_IN || self.esc_buf.as_slice() == FOCUS_OUT {
            self.esc_buf.clear();
            return;
        }
        if is_tracked_escape_prefix(&self.esc_buf) {
            return;
        }

        // Not a tracked escape sequence: flush the leading ESC as a plain byte, then replay
        // remaining buffered bytes so a nested ESC (e.g. `\x1b\x1b[200~`) is never missed.
        let buffered = std::mem::take(&mut self.esc_buf);
        self.apply_plain_byte(buffered[0], now, obs);
        for &rest in &buffered[1..] {
            self.feed_byte(rest, now, obs);
        }
    }

    fn apply_plain_byte(&mut self, b: u8, now: Instant, obs: &mut DraftObservation) {
        if self.in_bracketed_paste {
            self.has_unsubmitted_draft = true;
            self.last_user_input_at = Some(now);
            return;
        }

        match b {
            // Enter (CR/LF), Ctrl-C, Ctrl-D, Ctrl-U submit or clear the current line draft.
            b'\r' | b'\n' | 0x03 | 0x04 | 0x15 => {
                if self.has_unsubmitted_draft {
                    obs.draft_cleared = true;
                }
                self.has_unsubmitted_draft = false;
            }
            // Printable ASCII, UTF-8 multibyte bytes, Tab, Backspace/DEL, and common line-editing
            // control keys (Ctrl-A, Ctrl-E, Ctrl-K, Ctrl-W).
            0x20..=0x7e | 0x80..=0xff | b'\t' | 0x08 | 0x7f | 0x01 | 0x05 | 0x0b | 0x17 => {
                self.has_unsubmitted_draft = true;
                self.last_user_input_at = Some(now);
            }
            // Standalone ESC or other non-editing control bytes do not create or clear a draft.
            _ => {}
        }
    }
}

fn is_tracked_escape_prefix(buf: &[u8]) -> bool {
    BRACKETED_PASTE_START.starts_with(buf)
        || BRACKETED_PASTE_END.starts_with(buf)
        || FOCUS_IN.starts_with(buf)
        || FOCUS_OUT.starts_with(buf)
}

/// Decision computed from [`DraftActivity`] for whether an automated delivery may write now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftWait {
    /// No active user draft or quiet window has elapsed; safe to write immediately.
    Ready,
    /// User is mid-bracketed-paste; wait until paste ends or client disconnects.
    InBracketedPaste,
    /// User has an active unsubmitted draft; wait up to this remaining duration unless cleared.
    QuietRemaining(Duration),
}

/// Pure predicate returning `true` while an interactive user draft or bracketed paste is active.
pub fn is_user_typing_draft(
    activity: &DraftActivity,
    now: Instant,
    quiet_window: Duration,
) -> bool {
    !matches!(
        draft_remaining_wait(activity, now, quiet_window),
        DraftWait::Ready
    )
}

/// Computes whether a delivery is ready immediately or how long it must wait behind a user draft.
pub fn draft_remaining_wait(
    activity: &DraftActivity,
    now: Instant,
    quiet_window: Duration,
) -> DraftWait {
    if activity.in_bracketed_paste {
        return DraftWait::InBracketedPaste;
    }
    if !activity.has_unsubmitted_draft {
        return DraftWait::Ready;
    }
    let Some(last) = activity.last_user_input_at else {
        return DraftWait::Ready;
    };
    let elapsed = now.saturating_duration_since(last);
    if elapsed < quiet_window {
        DraftWait::QuietRemaining(quiet_window - elapsed)
    } else {
        DraftWait::Ready
    }
}

/// Bounded FIFO deduplication cache for completed `idempotency_key`s.
#[derive(Debug, Clone)]
pub struct IdempotencyCache {
    capacity: usize,
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl Default for IdempotencyCache {
    fn default() -> Self {
        Self::new(MAX_DELIVERY_IDEMPOTENCY_KEYS)
    }
}

impl IdempotencyCache {
    /// Creates a bounded deduplication cache retaining up to `capacity` unique keys.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            order: VecDeque::with_capacity(cap),
            set: HashSet::with_capacity(cap),
        }
    }

    /// Returns `true` if `key` is present in the cache.
    pub fn contains(&self, key: &str) -> bool {
        self.set.contains(key)
    }

    /// Inserts `key`, evicting the oldest entry if capacity is reached.
    pub fn insert(&mut self, key: String) {
        if self.set.contains(&key) {
            return;
        }
        if self.order.len() >= self.capacity
            && let Some(oldest) = self.order.pop_front()
        {
            self.set.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.set.insert(key);
    }

    /// Number of keys currently stored in the cache.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Returns `true` when the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}

/// Resolution sent back to a waiting `session.deliver` caller once its queued entry finishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeliveryResolution {
    pub status: DeliveryStatus,
    pub bytes_written: usize,
    pub waited_ms: u64,
    pub queued_depth: usize,
    pub reason: Option<String>,
}

/// Pending FIFO delivery item waiting behind an active user draft or earlier queued deliveries.
pub(crate) struct QueuedDelivery {
    pub delivery_id: String,
    pub text: String,
    pub submit: bool,
    pub idempotency_key: Option<String>,
    pub quiet_window: Duration,
    pub allow_while_blocked: bool,
    pub enqueued_at: Instant,
    pub responder: Option<oneshot::Sender<DeliveryResolution>>,
}

/// Mutex-protected per-session delivery queue and draft activity state.
pub(crate) struct DeliveryQueueInner {
    pub draft: DraftActivity,
    pub queue: VecDeque<QueuedDelivery>,
    pub delivered_keys: IdempotencyCache,
    pub flusher_running: bool,
}

impl Default for DeliveryQueueInner {
    fn default() -> Self {
        Self {
            draft: DraftActivity::new(),
            queue: VecDeque::new(),
            delivered_keys: IdempotencyCache::default(),
            flusher_running: false,
        }
    }
}

impl DeliveryQueueInner {
    /// Returns `true` if `key` is already in the completed cache or currently queued.
    pub fn is_duplicate_key(&self, key: &str) -> bool {
        self.delivered_keys.contains(key)
            || self
                .queue
                .iter()
                .any(|item| item.idempotency_key.as_deref() == Some(key))
    }

    /// Removes a specific queued delivery by `delivery_id`, returning it if found.
    pub fn remove_by_id(&mut self, delivery_id: &str) -> Option<QueuedDelivery> {
        let idx = self
            .queue
            .iter()
            .position(|item| item.delivery_id == delivery_id)?;
        self.queue.remove(idx)
    }

    /// Removes either one matching `delivery_id` or all queued items when `delivery_id` is `None`.
    pub fn cancel_matching(&mut self, delivery_id: Option<&str>) -> Vec<QueuedDelivery> {
        match delivery_id {
            Some(id) => self.remove_by_id(id).into_iter().collect(),
            None => self.queue.drain(..).collect(),
        }
    }
}

/// Shared per-session delivery coordination handle embedded in `SessionEntry`.
///
/// Lock ordering invariant (strictly enforced across `session.rs` to prevent deadlocks):
/// `DeliveryState::inner` -> `SessionEntry::state` -> `SessionEntry::pty`.
/// Never held across `.await`.
#[derive(Default)]
pub(crate) struct DeliveryState {
    pub inner: Mutex<DeliveryQueueInner>,
    pub wake: Notify,
    pub submit_lock: tokio::sync::Mutex<()>,
}

impl DeliveryState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Wakes the per-session delivery flusher task if one is sleeping.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Returns the number of currently queued deliveries.
    pub fn queued_len(&self) -> usize {
        self.inner
            .lock()
            .expect("delivery state mutex poisoned")
            .queue
            .len()
    }

    /// Called when the last interactive attached client disconnects (`attached_clients` hits `0`).
    /// Clears any wedged bracketed-paste flag and wakes the flusher.
    pub fn on_all_clients_disconnected(&self) {
        let should_wake = {
            let mut inner = self.inner.lock().expect("delivery state mutex poisoned");
            let was_pasting = inner.draft.clear_bracketed_paste();
            was_pasting || !inner.queue.is_empty()
        };
        if should_wake {
            self.wake.notify_one();
        }
    }

    /// Cancels all queued deliveries (e.g. when the session exits or is killed) and notifies waiters.
    pub fn cancel_all(&self, reason: &str) -> usize {
        let drained = {
            let mut inner = self.inner.lock().expect("delivery state mutex poisoned");
            inner.queue.drain(..).collect::<Vec<_>>()
        };
        let count = drained.len();
        if count > 0 {
            self.wake.notify_one();
        }
        for item in drained {
            if let Some(tx) = item.responder {
                let _ = tx.send(DeliveryResolution {
                    status: DeliveryStatus::Cancelled,
                    bytes_written: 0,
                    waited_ms: item.enqueued_at.elapsed().as_millis() as u64,
                    queued_depth: 0,
                    reason: Some(reason.to_owned()),
                });
            }
        }
        count
    }

    /// Cancels one specific queued delivery (`Some(id)`) or all queued deliveries (`None`).
    pub fn cancel_matching(&self, delivery_id: Option<&str>, reason: &str) -> usize {
        let (removed, remaining_depth) = {
            let mut inner = self.inner.lock().expect("delivery state mutex poisoned");
            let removed = inner.cancel_matching(delivery_id);
            let remaining = inner.queue.len();
            (removed, remaining)
        };
        let count = removed.len();
        if count > 0 {
            self.wake.notify_one();
        }
        for item in removed {
            if let Some(tx) = item.responder {
                let _ = tx.send(DeliveryResolution {
                    status: DeliveryStatus::Cancelled,
                    bytes_written: 0,
                    waited_ms: item.enqueued_at.elapsed().as_millis() as u64,
                    queued_depth: remaining_depth,
                    reason: Some(reason.to_owned()),
                });
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_activity_tracks_typing_quiet_window_and_submit_clear_keys() {
        let mut draft = DraftActivity::new();
        let t0 = Instant::now();
        let quiet = Duration::from_millis(1_500);

        assert!(!is_user_typing_draft(&draft, t0, quiet));
        assert_eq!(draft_remaining_wait(&draft, t0, quiet), DraftWait::Ready);

        // Typing printable chars activates draft.
        let obs = draft.observe_input(b"git sta", t0);
        assert!(!obs.draft_cleared);
        assert!(draft.has_unsubmitted_draft);
        assert!(!draft.in_bracketed_paste);
        assert!(is_user_typing_draft(&draft, t0, quiet));
        assert_eq!(
            draft_remaining_wait(&draft, t0 + Duration::from_millis(500), quiet),
            DraftWait::QuietRemaining(Duration::from_millis(1_000))
        );

        // Once quiet window elapses with no further input, draft no longer blocks delivery.
        assert!(!is_user_typing_draft(
            &draft,
            t0 + Duration::from_millis(1_500),
            quiet
        ));
        assert_eq!(
            draft_remaining_wait(&draft, t0 + Duration::from_millis(2_000), quiet),
            DraftWait::Ready
        );

        // Each submit/abort key immediately clears an active draft.
        for clear_byte in [b'\r', b'\n', 0x03, 0x04, 0x15] {
            let t1 = t0 + Duration::from_millis(10);
            draft.observe_input(b"draft text", t1);
            assert!(is_user_typing_draft(&draft, t1, quiet));

            let clear_obs = draft.observe_input(&[clear_byte], t1 + Duration::from_millis(5));
            assert!(
                clear_obs.draft_cleared,
                "byte 0x{clear_byte:02x} must clear active draft"
            );
            assert!(!draft.has_unsubmitted_draft);
            assert!(!is_user_typing_draft(
                &draft,
                t1 + Duration::from_millis(5),
                quiet
            ));
        }
    }

    #[test]
    fn draft_activity_handles_utf8_and_editing_keys_and_ignores_focus_events() {
        let mut draft = DraftActivity::new();
        let t0 = Instant::now();
        let quiet = Duration::from_millis(1_000);

        // Focus-in / focus-out sequences must NOT falsely activate draft mode.
        draft.observe_input(b"\x1b[I\x1b[O", t0);
        assert!(!draft.has_unsubmitted_draft);
        assert!(!is_user_typing_draft(&draft, t0, quiet));

        // UTF-8 multibyte text activates draft.
        draft.observe_input("你好".as_bytes(), t0);
        assert!(draft.has_unsubmitted_draft);
        assert!(is_user_typing_draft(&draft, t0, quiet));

        // Focus-out while typing does NOT clear an active draft.
        draft.observe_input(b"\x1b[O", t0 + Duration::from_millis(100));
        assert!(draft.has_unsubmitted_draft);

        // Backspace / arrow key extends the draft timestamp.
        let t_edit = t0 + Duration::from_millis(900);
        draft.observe_input(b"\x7f\x1b[D", t_edit);
        assert!(is_user_typing_draft(
            &draft,
            t_edit + Duration::from_millis(500),
            quiet
        ));
    }

    #[test]
    fn bracketed_paste_works_across_one_byte_chunks_and_holds_past_quiet_window() {
        let mut draft = DraftActivity::new();
        let t0 = Instant::now();
        let quiet = Duration::from_millis(500);

        // Feed `\x1b[200~line1\nline2\r\x15` 1 byte at a time.
        let payload = b"\x1b[200~line1\nline2\r\x15";
        for &byte in payload {
            let obs = draft.observe_input(&[byte], t0);
            assert!(
                !obs.draft_cleared,
                "newlines or Ctrl-U inside bracketed paste must not clear draft"
            );
        }
        assert!(draft.in_bracketed_paste);
        assert!(draft.has_unsubmitted_draft);

        // Even long after quiet_window, open bracketed paste keeps delivery deferred.
        let way_later = t0 + Duration::from_secs(60);
        assert!(is_user_typing_draft(&draft, way_later, quiet));
        assert_eq!(
            draft_remaining_wait(&draft, way_later, quiet),
            DraftWait::InBracketedPaste
        );

        // Feed paste end `\x1b[201~` split 1 byte at a time (after a nested false-start `\x1b[20`).
        let mut saw_paste_end = false;
        for &byte in b"\x1b[20\x1b[201~" {
            let obs = draft.observe_input(&[byte], way_later);
            saw_paste_end |= obs.paste_ended;
        }
        assert!(saw_paste_end);
        assert!(!draft.in_bracketed_paste);
        assert!(draft.has_unsubmitted_draft);
        assert_eq!(
            draft_remaining_wait(&draft, way_later + Duration::from_millis(100), quiet),
            DraftWait::QuietRemaining(Duration::from_millis(400))
        );
        // Submitting with Enter clears the pasted draft immediately.
        let submit_obs = draft.observe_input(b"\r", way_later + Duration::from_millis(120));
        assert!(submit_obs.draft_cleared);
        assert!(!is_user_typing_draft(
            &draft,
            way_later + Duration::from_millis(120),
            quiet
        ));
    }

    #[test]
    fn disconnect_clears_wedged_bracketed_paste() {
        let mut draft = DraftActivity::new();
        let t0 = Instant::now();
        let quiet = Duration::from_millis(500);

        draft.observe_input(b"\x1b[200~partial paste", t0);
        assert!(draft.in_bracketed_paste);
        assert!(is_user_typing_draft(
            &draft,
            t0 + Duration::from_secs(10),
            quiet
        ));

        // Last attached client disconnects mid-paste.
        assert!(draft.clear_bracketed_paste());
        assert!(!draft.in_bracketed_paste);
        // Because more than `quiet` has elapsed since `t0`, delivery is unblocked immediately.
        assert!(!is_user_typing_draft(
            &draft,
            t0 + Duration::from_secs(10),
            quiet
        ));
    }

    #[test]
    fn idempotency_cache_deduplicates_and_evicts_oldest_at_capacity() {
        let mut cache = IdempotencyCache::new(3);
        assert!(cache.is_empty());

        cache.insert("k1".into());
        cache.insert("k2".into());
        cache.insert("k3".into());
        assert_eq!(cache.len(), 3);
        assert!(cache.contains("k1"));
        assert!(cache.contains("k2"));
        assert!(cache.contains("k3"));

        // Re-inserting an existing key must not evict anything.
        cache.insert("k2".into());
        assert_eq!(cache.len(), 3);
        assert!(cache.contains("k1"));

        // Inserting a 4th unique key evicts oldest ("k1").
        cache.insert("k4".into());
        assert_eq!(cache.len(), 3);
        assert!(!cache.contains("k1"));
        assert!(cache.contains("k2"));
        assert!(cache.contains("k3"));
        assert!(cache.contains("k4"));
    }

    #[test]
    fn delivery_queue_inner_tracks_in_flight_duplicates_and_selective_cancel() {
        let mut inner = DeliveryQueueInner::default();
        let now = Instant::now();

        let (tx1, mut rx1) = oneshot::channel();
        let (tx2, mut rx2) = oneshot::channel();
        inner.queue.push_back(QueuedDelivery {
            delivery_id: "dlv-1".into(),
            text: "first".to_owned(),
            submit: true,
            idempotency_key: Some("k1".into()),
            quiet_window: Duration::from_millis(500),
            allow_while_blocked: false,
            enqueued_at: now,
            responder: Some(tx1),
        });
        inner.queue.push_back(QueuedDelivery {
            delivery_id: "dlv-2".into(),
            text: "second".to_owned(),
            submit: true,
            idempotency_key: Some("k2".into()),
            quiet_window: Duration::from_millis(500),
            allow_while_blocked: false,
            enqueued_at: now,
            responder: Some(tx2),
        });

        assert!(inner.is_duplicate_key("k1"));
        assert!(inner.is_duplicate_key("k2"));
        assert!(!inner.is_duplicate_key("k3"));

        // Selective cancel removes only `dlv-1` and frees `k1` for future retry.
        let removed = inner.cancel_matching(Some("dlv-1"));
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].delivery_id, "dlv-1");
        assert!(!inner.is_duplicate_key("k1"));
        assert!(inner.is_duplicate_key("k2"));
        assert_eq!(inner.queue.len(), 1);

        // Remaining item stays in FIFO order; drop removed responder so rx1 observes closed.
        drop(removed);
        assert!(rx1.try_recv().is_err());
        assert!(matches!(
            rx2.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));

        // Cancel-all clears remaining items.
        let rest = inner.cancel_matching(None);
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].delivery_id, "dlv-2");
        assert!(inner.queue.is_empty());
    }
}
