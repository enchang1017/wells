use std::path::PathBuf;

use wells_protocol::JsonRpcError;
use wells_protocol::collab::{
    CollabRegisterParams, CollabRegisterResult, validate_collaborator_id,
};

use super::auth::{canonical_roots, generate_token, token_digest};
use super::store::{BoundSession, CollaboratorRecord, SCHEMA_VERSION};
use super::{CollabService, PeerIdentity, now_ms, storage_error};

const DISPLAY_MAX_CHARS: usize = 80;

impl CollabService {
    pub(super) fn register(
        &self,
        params: CollabRegisterParams,
        peer: PeerIdentity,
    ) -> Result<CollabRegisterResult, JsonRpcError> {
        self.reject_managed_caller(peer, None)?;
        validate_collaborator_id(&params.id).map_err(JsonRpcError::invalid_params)?;
        let display = validate_display(params.display)?;
        let raw_roots: Vec<PathBuf> = params.roots.iter().map(PathBuf::from).collect();
        let roots = canonical_roots(&raw_roots).map_err(JsonRpcError::invalid_params)?;
        let bound = params
            .bind_session
            .as_deref()
            .map(|target| self.bind_target(target))
            .transpose()?;
        let token = generate_token().map_err(storage_error)?;
        let now = now_ms();

        let mut store = self.store();
        let existed = store.is_registered(&params.id);
        if existed && !params.replace {
            return Err(JsonRpcError::invalid_params(format!(
                "collaborator {:?} already exists; pass replace to issue a new token",
                params.id
            )));
        }
        let previous = store.get(&params.id).map(|found| found.record.clone());
        let record = CollaboratorRecord {
            schema_version: SCHEMA_VERSION,
            id: params.id.clone(),
            display,
            roots,
            token_sha256: token_digest(&token),
            bound,
            created_at_ms: previous.as_ref().map_or(now, |r| r.created_at_ms),
            acked_seq: previous.as_ref().map_or(0, |r| r.acked_seq),
        };
        let collaborator = store.register(record, &token, now).map_err(storage_error)?;
        Ok(CollabRegisterResult {
            collaborator,
            token_path: store.token_path(&params.id).to_string_lossy().into_owned(),
            created: !existed,
        })
    }

    fn bind_target(&self, target: &str) -> Result<BoundSession, JsonRpcError> {
        let info = self.sessions.get(target)?.session;
        let pgid = info
            .process
            .pid()
            .ok_or_else(|| JsonRpcError::session_already_exited(target))?;
        Ok(BoundSession {
            session_id: info.id,
            pgid,
        })
    }
}

fn validate_display(display: Option<String>) -> Result<Option<String>, JsonRpcError> {
    let Some(raw) = display else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.chars().count() > DISPLAY_MAX_CHARS || trimmed.chars().any(char::is_control) {
        return Err(JsonRpcError::invalid_params(format!(
            "display must be at most {DISPLAY_MAX_CHARS} printable characters"
        )));
    }
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}
