use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use wells_core::{CoreError, DaemonClient, RuntimePaths};
use wells_protocol::error_code;

pub const CALL_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    Unreachable(String),
    Refused(String),
}

impl CallError {
    pub fn into_message(self) -> String {
        match self {
            Self::Unreachable(message) | Self::Refused(message) => message,
        }
    }
}

impl From<CoreError> for CallError {
    fn from(err: CoreError) -> Self {
        match err {
            CoreError::RpcError(rpc) if rpc.code == error_code::METHOD_NOT_FOUND => Self::Refused(
                "the running Wells daemon is too old for collaborator commands; restart the Wells daemon"
                    .to_owned(),
            ),
            CoreError::RpcError(rpc) => {
                Self::Refused(format!("{} (code {})", rpc.message, rpc.code))
            }
            CoreError::Protocol(err) => Self::Refused(err.to_string()),
            other => Self::Unreachable(other.to_string()),
        }
    }
}

pub async fn call_with_timeout<P, R>(
    socket: &Path,
    method: &str,
    params: &P,
    timeout: Duration,
) -> Result<R, CallError>
where
    P: Serialize,
    R: DeserializeOwned,
{
    let mut client = DaemonClient::connect(socket).await?.with_timeout(timeout);
    Ok(client.call(method, params).await?)
}

pub async fn call<P, R>(paths: &RuntimePaths, method: &str, params: &P) -> Result<R, String>
where
    P: Serialize,
    R: DeserializeOwned,
{
    call_with_timeout(&paths.socket_path, method, params, CALL_TIMEOUT)
        .await
        .map_err(CallError::into_message)
}

pub fn run_with_daemon<F, Fut>(
    socket: Option<PathBuf>,
    autostart: bool,
    label: &'static str,
    handler: F,
) -> ExitCode
where
    F: FnOnce(RuntimePaths) -> Fut,
    Fut: Future<Output = Result<ExitCode, String>>,
{
    crate::run_client_command(socket, autostart, move |paths| {
        let outcome = handler(paths);
        async move { finish(label, outcome.await) }
    })
}

pub fn finish(label: &str, outcome: Result<ExitCode, String>) -> ExitCode {
    outcome.unwrap_or_else(|message| {
        eprintln!("wells {label}: {message}");
        ExitCode::FAILURE
    })
}

pub fn absolute(path: &Path) -> Result<String, String> {
    let resolved = std::path::absolute(path)
        .map_err(|err| format!("cannot resolve {}: {err}", path.display()))?;
    resolved
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{} is not valid UTF-8", path.display()))
}
