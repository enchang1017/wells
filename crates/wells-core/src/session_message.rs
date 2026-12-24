use std::path::Path;
use std::time::Duration;

use wells_protocol::{MessageEnvelope, SessionDeliverParams};

use super::{SessionEntry, SessionManager, current_unix_ms};
use crate::message::{needs_offload, offload_summary, render_envelope};
use crate::message_config::{effective_hold_window, load_delivery_config};
use crate::message_store::write_message_file;

impl SessionManager {
    pub(super) fn state_dir(&self) -> Option<&Path> {
        self.sink.store.as_ref().map(|store| store.state_dir())
    }

    pub(super) fn delivery_hold_window(&self, quiet_ms: Option<u64>) -> Duration {
        if quiet_ms.is_some() {
            return effective_hold_window(quiet_ms, &Default::default());
        }
        effective_hold_window(None, &load_delivery_config(self.state_dir()))
    }

    pub(super) fn compose_delivery_text(
        &self,
        entry: &SessionEntry,
        params: &SessionDeliverParams,
    ) -> String {
        match &params.envelope {
            Some(envelope) => self.wrap_message(entry, envelope, &params.text),
            None => params.text.clone(),
        }
    }

    fn wrap_message(&self, entry: &SessionEntry, envelope: &MessageEnvelope, body: &str) -> String {
        if !needs_offload(body) {
            return render_envelope(envelope, body);
        }
        let Some(state_dir) = self.state_dir() else {
            return render_envelope(envelope, body);
        };
        let to = entry.address.as_deref().unwrap_or(entry.id.as_str());
        match write_message_file(state_dir, to, &envelope.from, current_unix_ms(), body) {
            Ok(path) => render_envelope(envelope, &offload_summary(body, &path.to_string_lossy())),
            Err(err) => {
                eprintln!(
                    "wells: cannot write long message for {to} to a file ({err}); delivering inline"
                );
                render_envelope(envelope, body)
            }
        }
    }
}
