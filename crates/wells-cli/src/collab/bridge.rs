use std::path::{Path, PathBuf};
use std::time::Duration;

use wells_core::RuntimePaths;
use wells_core::statefile::write_bytes_atomic;
use wells_protocol::collab::{CollabAuth, CollabEvent, CollabEventPayload, EventCursor, limits};

use super::client::CallError;
use super::feed::{acknowledge, fetch};
use super::output::{event_type, to_json, write_line};

const CURSOR_FILE: &str = "cursor";
const RETRY_MIN: Duration = Duration::from_millis(250);
const RETRY_MAX: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sink {
    Stdout,
    File(PathBuf),
}

pub fn parse_sink(raw: &str) -> Result<Sink, String> {
    match raw.split_once(':') {
        None if raw == "stdout" => Ok(Sink::Stdout),
        Some(("file", dir)) if !dir.is_empty() => Ok(Sink::File(PathBuf::from(dir))),
        _ => Err(format!("invalid sink {raw:?}: use stdout or file:<dir>")),
    }
}

pub fn event_file_name(event: &CollabEvent) -> String {
    let position = match event.payload {
        CollabEventPayload::Gap { to_seq, .. } => to_seq,
        _ => event.seq,
    };
    format!("{position:020}-{}.json", event_type(&event.payload))
}

pub fn next_delay(delay: Duration) -> Duration {
    (delay * 2).min(RETRY_MAX)
}

impl Sink {
    pub fn check(&self) -> Result<(), String> {
        match self {
            Self::File(dir) if !dir.is_dir() => Err(format!(
                "{} is not an existing directory; create it first",
                dir.display()
            )),
            _ => Ok(()),
        }
    }

    pub fn write(&self, events: &[CollabEvent], next_since: u64) -> Result<(), String> {
        self.check()?;
        for event in events {
            let line = to_json(event)?;
            match self {
                Self::Stdout => write_line(&line)?,
                Self::File(dir) => write_file(&dir.join(event_file_name(event)), &line)?,
            }
        }
        match self {
            Self::File(dir) => write_file(&dir.join(CURSOR_FILE), &next_since.to_string()),
            Self::Stdout => Ok(()),
        }
    }
}

fn write_file(path: &Path, line: &str) -> Result<(), String> {
    write_bytes_atomic(path, format!("{line}\n").as_bytes())
        .map_err(|err| format!("cannot write {}: {err}", path.display()))
}

pub async fn run_bridge(
    paths: &RuntimePaths,
    auth: &CollabAuth,
    sink: &Sink,
    since: EventCursor,
) -> Result<(), String> {
    sink.check()?;
    let mut cursor = since;
    let mut delay = RETRY_MIN;
    loop {
        match forward_batch(&paths.socket_path, auth, sink, cursor).await {
            Ok(next_since) => {
                cursor = EventCursor::Seq(next_since);
                delay = RETRY_MIN;
            }
            Err(CallError::Refused(message)) => return Err(message),
            Err(CallError::Unreachable(message)) => {
                eprintln!(
                    "wells collab bridge: {message}; retrying in {} ms",
                    delay.as_millis()
                );
                tokio::time::sleep(delay).await;
                delay = next_delay(delay);
            }
        }
    }
}

async fn forward_batch(
    socket: &Path,
    auth: &CollabAuth,
    sink: &Sink,
    since: EventCursor,
) -> Result<u64, CallError> {
    let batch = fetch(socket, auth, since, None, Some(limits::EVENTS_WAIT_MS_MAX)).await?;
    if !batch.events.is_empty() {
        sink.write(&batch.events, batch.next_since)
            .map_err(CallError::Refused)?;
    }
    if batch.next_since > batch.acked_seq {
        acknowledge(socket, auth, batch.next_since).await?;
    }
    Ok(batch.next_since)
}
