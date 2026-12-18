use super::inbox::InboxTarget;
use crate::layout_profiles::PanelRegistry;
use crate::remote::SessionKey;
use crate::state::AppState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Located {
    Session(SessionKey),
    Space(usize),
    Panel(String),
    Nothing,
    Gone(String),
}

/// Decides where clicking an inbox entry goes, or why its target no longer exists.
#[must_use]
pub fn locate_target(target: &InboxTarget, state: &AppState, panels: &PanelRegistry) -> Located {
    match target {
        InboxTarget::None => Located::Nothing,
        InboxTarget::Session { id, machine } => {
            let key = match machine.as_deref() {
                Some(alias) => SessionKey::remote(alias, id.as_str()),
                None => SessionKey::local(id.as_str()),
            };
            if state.session_by_key(&key).is_some() {
                Located::Session(key)
            } else {
                Located::Gone(format!(
                    "Session {} is no longer available",
                    key.qualified()
                ))
            }
        }
        InboxTarget::Space { id } => state
            .layout
            .spaces
            .iter()
            .position(|space| space.id.as_str() == id)
            .map_or_else(
                || Located::Gone("That Space is no longer available".to_owned()),
                Located::Space,
            ),
        InboxTarget::Panel { id } => {
            if panels.get(id).is_some() {
                Located::Panel(id.clone())
            } else {
                Located::Gone(format!("Panel `{id}` is no longer available"))
            }
        }
    }
}
