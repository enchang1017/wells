use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use serde::{Deserialize, Serialize};

use super::inbox::{INBOX_CAP, Inbox, InboxEntry};

pub const INBOX_FILE_NAME: &str = "inbox.json";
pub const INBOX_FILE_VERSION: u32 = 1;
pub const INBOX_MAX_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
struct InboxFile {
    version: u32,
    #[serde(default)]
    next_id: u64,
    #[serde(default)]
    entries: Vec<InboxEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxLoad {
    pub inbox: Inbox,
    pub warning: Option<String>,
}

#[must_use]
pub fn inbox_path(state_dir: &Path) -> PathBuf {
    state_dir.join(INBOX_FILE_NAME)
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".corrupt");
    path.with_file_name(name)
}

fn parse(raw: &[u8]) -> Result<Inbox, String> {
    let file: InboxFile =
        serde_json::from_slice(raw).map_err(|err| format!("invalid inbox JSON: {err}"))?;
    if file.version == 0 || file.version > INBOX_FILE_VERSION {
        return Err(format!(
            "unsupported inbox version {} (expected {INBOX_FILE_VERSION})",
            file.version
        ));
    }
    Ok(Inbox::from_entries(file.entries, file.next_id, INBOX_CAP))
}

fn read_bounded(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    if meta.len() > INBOX_MAX_FILE_BYTES {
        return Err(format!(
            "{} is larger than {INBOX_MAX_FILE_BYTES} bytes",
            path.display()
        ));
    }
    fs::read(path)
        .map(Some)
        .map_err(|err| format!("cannot read {}: {err}", path.display()))
}

/// Loads the inbox; a corrupt file is moved aside to `<file>.corrupt` and an empty inbox returned.
#[must_use]
pub fn load_inbox(path: &Path) -> InboxLoad {
    let parsed = read_bounded(path).and_then(|raw| raw.map(|raw| parse(&raw)).transpose());
    match parsed {
        Ok(Some(inbox)) => InboxLoad {
            inbox,
            warning: None,
        },
        Ok(None) => InboxLoad {
            inbox: Inbox::default(),
            warning: None,
        },
        Err(err) => {
            let backup = backup_path(path);
            let moved = fs::rename(path, &backup).is_ok();
            let note = if moved {
                format!("; moved to {}", backup.display())
            } else {
                String::new()
            };
            InboxLoad {
                inbox: Inbox::default(),
                warning: Some(format!("Notification inbox reset: {err}{note}")),
            }
        }
    }
}

pub fn encode_inbox(inbox: &Inbox) -> Result<Vec<u8>, String> {
    let file = InboxFile {
        version: INBOX_FILE_VERSION,
        next_id: inbox.next_id(),
        entries: inbox.entries().to_vec(),
    };
    serde_json::to_vec_pretty(&file).map_err(|err| format!("cannot encode inbox: {err}"))
}

/// Writes `bytes` to `path` atomically (temporary file in the same folder, then rename).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("{} has no parent folder", path.display()))?;
    fs::create_dir_all(dir).map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    let result = fs::File::create(&tmp)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
        .and_then(|()| fs::rename(&tmp, path));
    if let Err(err) = result {
        let _ = fs::remove_file(&tmp);
        return Err(format!("cannot write {}: {err}", path.display()));
    }
    Ok(())
}

pub fn save_inbox(path: &Path, inbox: &Inbox) -> Result<(), String> {
    write_atomic(path, &encode_inbox(inbox)?)
}

enum WriterMsg {
    Save(Vec<u8>),
    Flush(mpsc::Sender<Result<(), String>>),
}

/// Background writer so inbox changes never block the UI thread; the newest snapshot wins.
pub struct InboxWriter {
    tx: mpsc::Sender<WriterMsg>,
}

impl InboxWriter {
    #[must_use]
    pub fn spawn(path: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel::<WriterMsg>();
        thread::spawn(move || writer_loop(&path, &rx));
        Self { tx }
    }

    pub fn save(&self, inbox: &Inbox) -> Result<(), String> {
        let bytes = encode_inbox(inbox)?;
        self.tx
            .send(WriterMsg::Save(bytes))
            .map_err(|_| "inbox writer stopped".to_owned())
    }

    /// Blocks until every queued snapshot is on disk.
    pub fn flush(&self) -> Result<(), String> {
        let (ack, done) = mpsc::channel();
        self.tx
            .send(WriterMsg::Flush(ack))
            .map_err(|_| "inbox writer stopped".to_owned())?;
        done.recv().map_err(|_| "inbox writer stopped".to_owned())?
    }
}

fn writer_loop(path: &Path, rx: &mpsc::Receiver<WriterMsg>) {
    let mut last_error: Option<String> = None;
    while let Ok(first) = rx.recv() {
        let mut pending = None;
        let mut acks = Vec::new();
        for msg in std::iter::once(first).chain(rx.try_iter()) {
            match msg {
                WriterMsg::Save(bytes) => pending = Some(bytes),
                WriterMsg::Flush(ack) => acks.push(ack),
            }
        }
        if let Some(bytes) = pending {
            last_error = write_atomic(path, &bytes).err();
            if let Some(err) = &last_error {
                eprintln!("wells-app: {err}");
            }
        }
        for ack in acks {
            let _ = ack.send(last_error.clone().map_or(Ok(()), Err));
        }
    }
}
