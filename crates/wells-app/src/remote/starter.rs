use std::sync::{Arc, Mutex};

use crate::backend::{AppBackend, AppBackendConfig};

use super::tunnel::RemoteLinkConfig;

pub const TEST_LINKS_OFF: &str = "Remote links never dial out in tests.";

pub trait LinkStarter: Send + Sync {
    fn start(&self, remote: RemoteLinkConfig) -> Result<AppBackend, String>;
}

pub struct SystemLinkStarter;

impl LinkStarter for SystemLinkStarter {
    fn start(&self, remote: RemoteLinkConfig) -> Result<AppBackend, String> {
        Ok(AppBackend::start_with_config(AppBackendConfig::for_remote(
            remote,
        )))
    }
}

#[derive(Default)]
pub struct InertLinkStarter {
    requests: Mutex<Vec<String>>,
}

impl InertLinkStarter {
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }
}

impl LinkStarter for InertLinkStarter {
    fn start(&self, remote: RemoteLinkConfig) -> Result<AppBackend, String> {
        if let Ok(mut requests) = self.requests.lock() {
            requests.push(remote.alias().to_owned());
        }
        Err(TEST_LINKS_OFF.to_owned())
    }
}

pub fn default_starter() -> Arc<dyn LinkStarter> {
    if cfg!(test) {
        Arc::new(InertLinkStarter::default())
    } else {
        Arc::new(SystemLinkStarter)
    }
}
