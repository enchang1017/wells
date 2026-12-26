use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::watch;
use wells_protocol::collab::{
    COLLAB_EVENT_NOTIFICATION, CollabAckParams, CollabAckResult, CollabEvent, CollabEventsParams,
    CollabEventsResult, CollabEventsSubscribed, EventCursor, MessageState, limits,
};
use wells_protocol::{JsonRpcError, JsonRpcNotification, encode_ndjson_line};

use super::messages::Advance;
use super::store::{Collaborator, CollaboratorRecord, TaskRecord};
use super::{
    CollabReply, CollabService, PeerIdentity, now_ms, reply, storage_error, to_value,
    unknown_collaborator,
};

pub struct FollowSpec {
    service: Arc<CollabService>,
    collaborator: String,
    token_sha256: String,
    cursor: u64,
    latest: watch::Receiver<u64>,
}

struct Batch {
    events: Vec<CollabEvent>,
    next_since: u64,
}

impl CollabService {
    pub(super) async fn events(
        self: &Arc<Self>,
        params: CollabEventsParams,
        peer: PeerIdentity,
    ) -> Result<CollabReply, JsonRpcError> {
        let id = self.authorize(&params, peer)?;
        if params.follow {
            return self.follow(&id, params.since);
        }
        let limit = params
            .limit
            .unwrap_or(limits::EVENTS_LIMIT_DEFAULT)
            .clamp(1, limits::EVENTS_LIMIT_MAX) as usize;
        let since = self.start_cursor(&id, params.since)?;
        if let Some(wait_ms) = params.wait_ms.filter(|ms| *ms > 0) {
            let wait = Duration::from_millis(wait_ms.min(limits::EVENTS_WAIT_MS_MAX));
            self.wait_for_news(&id, since, wait).await?;
        }
        reply(&self.fetch(&id, since, limit)?)
    }

    fn start_cursor(&self, id: &str, cursor: EventCursor) -> Result<u64, JsonRpcError> {
        let store = self.store();
        let found = store.get(id).ok_or_else(|| unknown_collaborator(id))?;
        let requested = match cursor {
            EventCursor::Seq(seq) => seq,
            EventCursor::Acked => found.record.acked_seq,
        };
        Ok(requested.min(found.log.last_seq()))
    }

    async fn wait_for_news(
        &self,
        id: &str,
        since: u64,
        wait: Duration,
    ) -> Result<(), JsonRpcError> {
        let mut latest = {
            let store = self.store();
            let found = store.get(id).ok_or_else(|| unknown_collaborator(id))?;
            if !found.log.replay(since, 1).is_empty() {
                return Ok(());
            }
            found.subscribe()
        };
        let arrived = latest.wait_for(|seq| *seq > since);
        let _ = tokio::time::timeout(wait, arrived).await;
        Ok(())
    }

    fn fetch(
        &self,
        id: &str,
        since: u64,
        limit: usize,
    ) -> Result<CollabEventsResult, JsonRpcError> {
        let mut store = self.store();
        let found = store.get_mut(id).ok_or_else(|| unknown_collaborator(id))?;
        let batch = read_batch(found, since, limit);
        settle_messages(found, MessageState::Fetched, |seq| {
            seq > since && seq <= batch.next_since
        })?;
        Ok(CollabEventsResult {
            events: batch.events,
            next_since: batch.next_since,
            acked_seq: found.record.acked_seq,
            oldest_seq: found.log.oldest_seq(),
            latest_seq: found.log.last_seq(),
        })
    }

    fn follow(self: &Arc<Self>, id: &str, since: EventCursor) -> Result<CollabReply, JsonRpcError> {
        let cursor = self.start_cursor(id, since)?;
        let store = self.store();
        let found = store.get(id).ok_or_else(|| unknown_collaborator(id))?;
        let gap = usize::from(found.log.replay(cursor, 1).gap.is_some());
        let subscribed = to_value(&CollabEventsSubscribed {
            subscribed: true,
            replayed: found.log.count_after(cursor) + gap,
        })?;
        Ok(CollabReply::Follow(
            subscribed,
            FollowSpec {
                service: Arc::clone(self),
                collaborator: id.to_owned(),
                token_sha256: found.record.token_sha256.clone(),
                cursor,
                latest: found.subscribe(),
            },
        ))
    }

    pub(super) fn ack(
        &self,
        params: CollabAckParams,
        peer: PeerIdentity,
    ) -> Result<CollabAckResult, JsonRpcError> {
        let id = self.authorize(&params, peer)?;
        let mut store = self.store();
        let found = store
            .get_mut(&id)
            .ok_or_else(|| unknown_collaborator(&id))?;
        let latest = found.log.last_seq();
        if params.seq > latest {
            return Err(JsonRpcError::invalid_params(format!(
                "cannot acknowledge seq {}; the latest event is {latest}",
                params.seq
            )));
        }
        if params.seq > found.record.acked_seq {
            settle_messages(found, MessageState::Acked, |seq| seq <= params.seq)?;
            let record = CollaboratorRecord {
                acked_seq: params.seq,
                ..found.record.clone()
            };
            found.save_record(record).map_err(storage_error)?;
        }
        Ok(CollabAckResult {
            acked_seq: found.record.acked_seq,
        })
    }
}

impl FollowSpec {
    fn next_batch(&self) -> Option<Batch> {
        let store = self.service.store();
        let found = store.get(&self.collaborator)?;
        if found.record.token_sha256 != self.token_sha256 {
            return None;
        }
        Some(read_batch(
            found,
            self.cursor,
            limits::EVENTS_LIMIT_MAX as usize,
        ))
    }

    fn mark_fetched(&self, up_to: u64) {
        let mut store = self.service.store();
        let Some(found) = store.get_mut(&self.collaborator) else {
            return;
        };
        let since = self.cursor;
        if let Err(err) = settle_messages(found, MessageState::Fetched, |seq| {
            seq > since && seq <= up_to
        }) {
            eprintln!("wells: cannot mark messages as fetched: {}", err.message);
        }
    }
}

fn read_batch(found: &Collaborator, since: u64, limit: usize) -> Batch {
    let replay = found.log.replay(since, limit);
    Batch {
        next_since: replay.next_since(since),
        events: replay.into_events(&found.record.id, now_ms()),
    }
}

fn settle_messages(
    found: &mut Collaborator,
    state: MessageState,
    selected: impl Fn(u64) -> bool,
) -> Result<(), JsonRpcError> {
    let now = now_ms();
    let change = Advance::to(state);
    let changed: Vec<TaskRecord> = found
        .tasks
        .values()
        .filter_map(|task| settled_task(task, &change, &selected, now))
        .collect();
    for task in changed {
        found.save_task(task).map_err(storage_error)?;
    }
    Ok(())
}

fn settled_task(
    task: &TaskRecord,
    change: &Advance,
    selected: impl Fn(u64) -> bool,
    now: u64,
) -> Option<TaskRecord> {
    let updates: Vec<_> = task
        .messages
        .iter()
        .filter(|m| m.event_seq.is_some_and(&selected))
        .filter_map(|m| m.advanced(change, now))
        .collect();
    if updates.is_empty() {
        return None;
    }
    Some(updates.into_iter().fold(task.clone(), |acc, message| {
        acc.with_replaced_message(message)
    }))
}

pub async fn stream_collab_events(
    mut spec: FollowSpec,
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    shutdown: &mut watch::Receiver<bool>,
) {
    let mut ignored = String::new();
    loop {
        spec.latest.borrow_and_update();
        let Some(batch) = spec.next_batch() else {
            return;
        };
        if !batch.events.is_empty() {
            if !write_events(writer, &batch.events).await {
                return;
            }
            spec.mark_fetched(batch.next_since);
            spec.cursor = batch.next_since;
            continue;
        }
        ignored.clear();
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return;
                }
            }
            read = reader.read_line(&mut ignored) => {
                if !matches!(read, Ok(n) if n > 0) {
                    return;
                }
            }
            changed = spec.latest.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}

async fn write_events(writer: &mut OwnedWriteHalf, events: &[CollabEvent]) -> bool {
    for event in events {
        let Ok(line) = JsonRpcNotification::typed(COLLAB_EVENT_NOTIFICATION, event)
            .and_then(|notification| encode_ndjson_line(&notification))
        else {
            return false;
        };
        if writer.write_all(line.as_bytes()).await.is_err() {
            return false;
        }
    }
    writer.flush().await.is_ok()
}
