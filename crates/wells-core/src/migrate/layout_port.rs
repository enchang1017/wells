use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use wells_protocol::error_code;
use wells_protocol::layout::{
    LayoutGetParams, LayoutGetResult, LayoutUpdateParams, LayoutUpdateResult,
};
use wells_protocol::methods::method;

use crate::client::DaemonClient;
use crate::error::CoreError;

const RPC_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq)]
pub enum LayoutView {
    Unavailable(String),
    Empty,
    Ready { revision: u64, document: Value },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutWrite {
    Stored(u64),
    Conflict,
}

pub trait LayoutPort {
    fn get(&mut self) -> Result<(u64, Option<Value>), String>;
    fn update(&mut self, base_revision: u64, document: Value) -> Result<LayoutWrite, String>;
}

pub fn read_layout_view(port: Option<&mut dyn LayoutPort>) -> LayoutView {
    let Some(port) = port else {
        return LayoutView::Unavailable("the Wells daemon is not running".to_owned());
    };
    match port.get() {
        Ok((_, None)) | Ok((0, _)) => LayoutView::Empty,
        Ok((revision, Some(document))) => LayoutView::Ready { revision, document },
        Err(err) => LayoutView::Unavailable(format!("cannot read the shared layout: {err}")),
    }
}

pub struct DaemonLayoutPort {
    socket: PathBuf,
    runtime: tokio::runtime::Runtime,
}

impl DaemonLayoutPort {
    pub fn connect(socket: &Path) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start the RPC runtime: {err}"))?;
        let mut port = Self {
            socket: socket.to_path_buf(),
            runtime,
        };
        port.get()?;
        Ok(port)
    }

    fn call<P: serde::Serialize, R: serde::de::DeserializeOwned>(
        &mut self,
        rpc: &str,
        params: &P,
    ) -> Result<R, CoreError> {
        let socket = self.socket.clone();
        self.runtime.block_on(async move {
            let mut client = DaemonClient::connect(&socket)
                .await?
                .with_timeout(RPC_TIMEOUT);
            client.call(rpc, params).await
        })
    }
}

impl LayoutPort for DaemonLayoutPort {
    fn get(&mut self) -> Result<(u64, Option<Value>), String> {
        let result: LayoutGetResult = self
            .call(method::LAYOUT_GET, &LayoutGetParams::default())
            .map_err(|err| err.to_string())?;
        Ok((result.revision, result.document))
    }

    fn update(&mut self, base_revision: u64, document: Value) -> Result<LayoutWrite, String> {
        let params = LayoutUpdateParams {
            base_revision,
            document,
        };
        match self.call::<_, LayoutUpdateResult>(method::LAYOUT_UPDATE, &params) {
            Ok(result) => Ok(LayoutWrite::Stored(result.revision)),
            Err(CoreError::RpcError(err)) if err.code == error_code::LAYOUT_CONFLICT => {
                Ok(LayoutWrite::Conflict)
            }
            Err(err) => Err(err.to_string()),
        }
    }
}
