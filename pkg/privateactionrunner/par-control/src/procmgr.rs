// Unless explicitly stated otherwise all files in this repository are licensed
// under the Apache License Version 2.0.
// This product includes software developed at Datadog (https://www.datadoghq.com/).
// Copyright 2026-present Datadog, Inc.

use crate::proto::procmgr;
use crate::proto::procmgr::process_manager_client::ProcessManagerClient;
use crate::transport;
use anyhow::{Context, Result, bail};
use std::path::Path;
use std::time::Duration;
use tonic::transport::Channel;

// dd-procmgrd serializes RPCs, so bound every call.
const PROCMGR_RPC_TIMEOUT: Duration = Duration::from_secs(10);

pub trait ExecutorLifecycle: Send + Sync + 'static {
    fn ensure_started(&self) -> impl std::future::Future<Output = Result<()>> + Send;
    fn is_running(&self) -> impl std::future::Future<Output = Result<bool>> + Send;
    fn has_exited(&self) -> impl std::future::Future<Output = Result<bool>> + Send;
    fn stop(&self) -> impl std::future::Future<Output = Result<()>> + Send;
}

#[derive(Clone)]
pub struct ProcmgrLifecycle {
    client: ProcessManagerClient<Channel>,
    process_name: String,
    rpc_timeout: Duration,
}

impl ProcmgrLifecycle {
    pub fn new(socket: &Path, process_name: String) -> Self {
        Self {
            client: ProcessManagerClient::new(transport::connect_lazy(socket)),
            process_name,
            rpc_timeout: PROCMGR_RPC_TIMEOUT,
        }
    }

    #[cfg(all(test, unix))]
    fn with_rpc_timeout(mut self, timeout: Duration) -> Self {
        self.rpc_timeout = timeout;
        self
    }

    pub async fn ensure_started(&self) -> Result<()> {
        if self.is_running().await? {
            return Ok(());
        }
        log::info!(
            "starting executor {:?} through dd-procmgrd",
            self.process_name
        );
        let result = self
            .rpc("Start", |mut client, request| async move {
                client
                    .start(procmgr::StartRequest {
                        name_or_uuid: request,
                    })
                    .await
            })
            .await;
        match result {
            Ok(_) => Ok(()),
            // Another par-control may have started it after the liveness check.
            Err(RpcError::Status(status)) if status.code() == tonic::Code::FailedPrecondition => {
                Ok(())
            }
            Err(error) => Err(error).with_context(|| {
                format!("process-manager Start failed for {:?}", self.process_name)
            }),
        }
    }

    /// Whether the executor is starting, running, or stopping.
    pub async fn is_running(&self) -> Result<bool> {
        Ok(matches!(
            self.describe_state().await?,
            Some(
                procmgr::ProcessState::Starting
                    | procmgr::ProcessState::Running
                    | procmgr::ProcessState::Stopping
            )
        ))
    }

    /// Whether the executor exited or failed. A missing definition is also gone.
    pub async fn has_exited(&self) -> Result<bool> {
        match self.describe_state().await? {
            None | Some(procmgr::ProcessState::Exited) | Some(procmgr::ProcessState::Failed) => {
                Ok(true)
            }
            Some(procmgr::ProcessState::Unknown) => bail!(
                "process-manager reports an unknown state for {:?}",
                self.process_name
            ),
            Some(_) => Ok(false),
        }
    }

    /// Do not call during par-control shutdown: dd-procmgrd may be waiting for it to exit.
    pub async fn stop(&self) -> Result<()> {
        let result = self
            .rpc("Stop", |mut client, request| async move {
                client
                    .stop(procmgr::StopRequest {
                        name_or_uuid: request,
                    })
                    .await
            })
            .await;
        match result {
            Ok(_) => Ok(()),
            Err(RpcError::Status(status)) if status.code() == tonic::Code::FailedPrecondition => {
                Ok(())
            }
            Err(error) => Err(error).with_context(|| {
                format!("process-manager Stop failed for {:?}", self.process_name)
            }),
        }
    }

    async fn describe_state(&self) -> Result<Option<procmgr::ProcessState>> {
        let response = self
            .rpc("Describe", |mut client, request| async move {
                client
                    .describe(procmgr::DescribeRequest {
                        name_or_uuid: request,
                    })
                    .await
            })
            .await
            .with_context(|| {
                format!(
                    "process-manager Describe failed for {:?}",
                    self.process_name
                )
            })?
            .into_inner();
        response
            .detail
            .map(|detail| {
                procmgr::ProcessState::try_from(detail.state)
                    .context("process-manager returned an unknown process state")
            })
            .transpose()
    }

    async fn rpc<F, Fut, T>(&self, name: &str, call: F) -> std::result::Result<T, RpcError>
    where
        F: FnOnce(ProcessManagerClient<Channel>, String) -> Fut,
        Fut: std::future::Future<Output = std::result::Result<T, tonic::Status>>,
    {
        match tokio::time::timeout(
            self.rpc_timeout,
            call(self.client.clone(), self.process_name.clone()),
        )
        .await
        {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(status)) => Err(RpcError::Status(status)),
            Err(_) => Err(RpcError::Timeout {
                rpc: name.to_string(),
                after: self.rpc_timeout,
            }),
        }
    }
}

impl ExecutorLifecycle for ProcmgrLifecycle {
    async fn ensure_started(&self) -> Result<()> {
        ProcmgrLifecycle::ensure_started(self).await
    }

    async fn is_running(&self) -> Result<bool> {
        ProcmgrLifecycle::is_running(self).await
    }

    async fn has_exited(&self) -> Result<bool> {
        ProcmgrLifecycle::has_exited(self).await
    }

    async fn stop(&self) -> Result<()> {
        ProcmgrLifecycle::stop(self).await
    }
}

#[derive(Debug)]
enum RpcError {
    Status(tonic::Status),
    Timeout { rpc: String, after: Duration },
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RpcError::Status(status) => write!(f, "{status}"),
            RpcError::Timeout { rpc, after } => {
                write!(f, "process-manager {rpc} did not respond within {after:?}")
            }
        }
    }
}

impl std::error::Error for RpcError {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::{FakeProcmgr, serve_procmgr};
    use std::sync::Arc;
    use tonic::Status;

    const TEST_PROCESS_NAME: &str = "datadog-agent-action-executor";

    async fn lifecycle_for(fake: Arc<FakeProcmgr>) -> (ProcmgrLifecycle, tempfile::TempDir) {
        let (socket, dir) = serve_procmgr(fake).await;
        (
            ProcmgrLifecycle::new(&socket, TEST_PROCESS_NAME.to_string()),
            dir,
        )
    }

    #[tokio::test]
    async fn ensure_started_starts_the_executor_by_name() {
        let fake = FakeProcmgr::in_state(procmgr::ProcessState::Created);
        let (lifecycle, _dir) = lifecycle_for(Arc::clone(&fake)).await;

        lifecycle.ensure_started().await.unwrap();

        assert_eq!(fake.started(), vec![TEST_PROCESS_NAME.to_string()]);
    }

    #[tokio::test]
    async fn ensure_started_adopts_an_alive_executor() {
        for state in [
            procmgr::ProcessState::Starting,
            procmgr::ProcessState::Running,
            procmgr::ProcessState::Stopping,
        ] {
            let fake = FakeProcmgr::in_state(state);
            let (lifecycle, _dir) = lifecycle_for(Arc::clone(&fake)).await;

            lifecycle.ensure_started().await.unwrap();

            assert!(fake.started().is_empty(), "state {state:?}");
        }
    }

    #[tokio::test]
    async fn ensure_started_tolerates_a_start_race() {
        let fake = FakeProcmgr::failing_start(
            procmgr::ProcessState::Exited,
            Status::failed_precondition("process is already running"),
        );
        let (lifecycle, _dir) = lifecycle_for(Arc::clone(&fake)).await;

        lifecycle.ensure_started().await.unwrap();

        assert_eq!(fake.started(), vec![TEST_PROCESS_NAME.to_string()]);
    }

    #[tokio::test]
    async fn ensure_started_propagates_other_failures() {
        let fake = FakeProcmgr::failing_start(
            procmgr::ProcessState::Created,
            Status::not_found("process not found"),
        );
        let (lifecycle, _dir) = lifecycle_for(fake).await;

        let rendered = format!("{:#}", lifecycle.ensure_started().await.unwrap_err());
        assert!(rendered.contains("Start failed"), "{rendered}");
        assert!(rendered.contains("not found"), "{rendered}");
    }

    #[tokio::test]
    async fn has_exited_handles_terminal_and_missing_processes() {
        for (fake, expected) in [
            (FakeProcmgr::in_state(procmgr::ProcessState::Running), false),
            (FakeProcmgr::in_state(procmgr::ProcessState::Stopped), false),
            (FakeProcmgr::in_state(procmgr::ProcessState::Exited), true),
            (FakeProcmgr::in_state(procmgr::ProcessState::Failed), true),
            (FakeProcmgr::vanished(), true),
        ] {
            let (lifecycle, _dir) = lifecycle_for(fake).await;
            assert_eq!(lifecycle.has_exited().await.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn rpcs_time_out_against_an_unresponsive_daemon() {
        let (lifecycle, _dir) = lifecycle_for(FakeProcmgr::unresponsive()).await;
        let lifecycle = lifecycle.with_rpc_timeout(Duration::from_millis(50));

        let rendered = format!("{:#}", lifecycle.is_running().await.unwrap_err());
        assert!(rendered.contains("did not respond within"), "{rendered}");
    }
}
