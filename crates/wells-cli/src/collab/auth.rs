use std::path::Path;

use wells_core::RuntimePaths;
use wells_protocol::collab::{CollabAuth, validate_collaborator_id};

pub fn load_auth(id: &str) -> Result<CollabAuth, String> {
    let paths = RuntimePaths::resolve(None).map_err(|err| err.to_string())?;
    load_auth_from(&paths.state_dir, id)
}

pub(super) fn load_auth_from(state_dir: &Path, id: &str) -> Result<CollabAuth, String> {
    validate_collaborator_id(id)?;
    let path = state_dir.join("collab").join(id).join("token");
    let token = std::fs::read_to_string(&path).map_err(|err| {
        format!(
            "cannot read the token of collaborator {id:?} at {}: {err}; register it first with `wells collab register {id} --root <dir>`",
            path.display()
        )
    })?;
    let token = token.trim().to_owned();
    if token.is_empty() {
        return Err(format!("the token file {} is empty", path.display()));
    }
    Ok(CollabAuth {
        as_id: id.to_owned(),
        token,
    })
}
