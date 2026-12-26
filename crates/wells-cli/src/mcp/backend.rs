use std::future::Future;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use wells_core::discover::{DiscoverReport, collect_discover_report};
use wells_core::{CoreError, DaemonClient, RuntimePaths};
use wells_protocol::collab::limits;
use wells_protocol::error_code;

const RPC_TIMEOUT: Duration = Duration::from_millis(limits::EVENTS_WAIT_MS_MAX + 10_000);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    Rpc { code: i32, message: String },
    Unavailable(String),
}

pub trait Backend: Send + Sync + 'static {
    fn discover(&self) -> impl Future<Output = DiscoverReport> + Send;

    fn call<P, R>(
        &self,
        method: &str,
        params: &P,
    ) -> impl Future<Output = Result<R, BackendError>> + Send
    where
        P: Serialize + Sync,
        R: DeserializeOwned + Send;
}

pub struct DaemonBackend {
    paths: RuntimePaths,
}

impl DaemonBackend {
    pub fn new(paths: RuntimePaths) -> Self {
        Self { paths }
    }
}

impl Backend for DaemonBackend {
    async fn discover(&self) -> DiscoverReport {
        collect_discover_report(&self.paths).await
    }

    async fn call<P, R>(&self, method: &str, params: &P) -> Result<R, BackendError>
    where
        P: Serialize + Sync,
        R: DeserializeOwned + Send,
    {
        let client = DaemonClient::connect(&self.paths.socket_path).await;
        client
            .map_err(to_backend_error)?
            .with_timeout(RPC_TIMEOUT)
            .call(method, params)
            .await
            .map_err(to_backend_error)
    }
}

fn to_backend_error(err: CoreError) -> BackendError {
    match err {
        CoreError::DaemonNotRunning { .. } => BackendError::Unavailable(err.to_string()),
        CoreError::RpcError(rpc) => BackendError::Rpc {
            code: rpc.code,
            message: rpc.message,
        },
        CoreError::RpcTimeout { .. } => BackendError::Rpc {
            code: error_code::TIMEOUT,
            message: err.to_string(),
        },
        _ => BackendError::Rpc {
            code: error_code::INTERNAL_ERROR,
            message: err.to_string(),
        },
    }
}
