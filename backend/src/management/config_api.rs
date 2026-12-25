//! 配置写接口：`/config/save`、`/config/reload`、`/config/persist`。
//!
//! 写操作在独立 tokio 任务中执行并等待结果：HTTP 断开不会中断已经开始的 Runtime 切换与写盘，
//! 前端重新读取 `config/state` 即可得知结果，因此不需要 operation ID 与幂等去重。

use std::future::Future;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, Extension, Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};

use super::config_query::document_state;
use super::contract::{
    ErrorCode, HostsFileContentRead, HostsFileContentWriteRequest, HostsFileContentWriteResult,
    MAX_HOSTS_FILE_EDIT_BYTES, MAX_MUTATION_BYTES, PersistResult, ReloadResult, SaveResult,
    decode_save,
};
use super::errors::{ManagementError, control_diagnostic};
use super::router::{
    AuthServices, RequestId, v2_error_response, v2_error_response_detailed,
    v2_error_response_with_fields, validate_v2_mutating_request,
};
use crate::config::hash::deterministic_hash;
use crate::config::model::HostsFormat;
use crate::config::resolve::{ConfigId, ResolvedConfig, ResolvedHostsResource};
use crate::config::store::{ApplyOutcome, ConfigStore, RuntimeHost, SaveInput, StoreError};
use crate::diagnostics::Diagnostic;
use crate::dns::{Cancellation, Deadline, RuntimeRevision};
use crate::resource::{HostsIndex, HostsLimits, ResourceLoadError, ResourceSourceKind};
use crate::runtime::{
    PreparedRuntime, RefreshConditionSnapshot, RefreshHistoryModule, RefreshHistoryStatus,
    RefreshHistoryTrigger, RefreshedResourceSnapshot, RuntimeCoordinator,
};
use crate::service::{ControlError, ServiceControl};

static HOSTS_FILE_WRITE_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
static HOSTS_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn hosts_file_write_lock() -> &'static tokio::sync::Mutex<()> {
    HOSTS_FILE_WRITE_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// 资源准备与 Runtime 切换共用的时间预算（兼顾慢速镜像下的大体积远程规则集下载）。
const APPLY_TIMEOUT: Duration = Duration::from_secs(120);

/// 生产 Runtime 宿主：prepare 候选并通过 service 控制队列切换。
pub(crate) struct ServiceHost {
    control: ServiceControl,
    coordinator: Arc<RuntimeCoordinator>,
}

impl ServiceHost {
    pub(crate) fn new(control: ServiceControl, coordinator: Arc<RuntimeCoordinator>) -> Self {
        Self {
            control,
            coordinator,
        }
    }

    pub(crate) fn coordinator(&self) -> Arc<RuntimeCoordinator> {
        Arc::clone(&self.coordinator)
    }
}

impl RuntimeHost for ServiceHost {
    fn current(&self) -> (u64, Arc<ResolvedConfig>) {
        let runtime = self.coordinator.load();
        (runtime.revision().0, runtime.snapshot().config_arc())
    }

    fn apply(
        &self,
        expected: u64,
        config: Arc<ResolvedConfig>,
    ) -> impl Future<Output = ApplyOutcome> + Send {
        let control = self.control.clone();
        async move {
            let Some(next) = expected.checked_add(1) else {
                return ApplyOutcome::Failed(Diagnostic::new(
                    "runtime_prepare",
                    "REVISION_EXHAUSTED",
                    "运行配置版本号已达到上限，无法继续应用。",
                ));
            };
            let deadline = Deadline::new(Instant::now() + APPLY_TIMEOUT);
            let prepared = match PreparedRuntime::prepare_with_policy_core_and_remote_resources(
                config,
                RuntimeRevision(next),
                deadline,
                Cancellation::new(),
            )
            .await
            {
                Ok(prepared) => prepared,
                Err(error) => return ApplyOutcome::Failed(error.diagnostic()),
            };
            let receipt = match control.try_apply(RuntimeRevision(expected), prepared, deadline) {
                Ok(receipt) => receipt,
                Err(error) => return ApplyOutcome::Failed(control_diagnostic(&error)),
            };
            match receipt.owner_outcome().await {
                Ok(revision) => ApplyOutcome::Applied(revision.0),
                Err(ControlError::OutcomeUnknown) => ApplyOutcome::Unknown,
                Err(error) => ApplyOutcome::Failed(control_diagnostic(&error)),
            }
        }
    }
}

pub(super) fn routes() -> Router<Arc<AuthServices>> {
    Router::new()
        .route("/api/v2/config/save", post(post_save))
        .route("/api/v2/config/reload", post(post_reload))
        .route("/api/v2/config/persist", post(post_persist))
        .route(
            "/api/v2/hosts/{name}/content",
            get(get_hosts_file_content).post(post_hosts_file_content),
        )
        .layer(DefaultBodyLimit::max(MAX_MUTATION_BYTES))
}

async fn post_save(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    if let Some(response) =
        validate_v2_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    let Some(host) = services.config_host.clone() else {
        return v2_error_response(ErrorCode::ServiceUnavailable, &request_id);
    };
    let body = match body_bytes(body) {
        Ok(body) => body,
        Err(error) => return v2_error_response(error, &request_id),
    };
    let request = match decode_save(&body) {
        Ok(request) => request,
        Err(error) => {
            return v2_error_response_with_fields(error.code, error.field_errors, &request_id);
        }
    };
    let input = SaveInput {
        changes: request.changes,
        overwrite_disk: request.overwrite_disk,
        confirm_retention_shortening: request.confirm_retention_shortening,
    };
    let result = detached(&services.config_store, move |store| async move {
        let outcome = store.save(&*host, input).await?;
        tracing::info!(
            event = "configuration_saved",
            component = "management",
            persisted = outcome.persisted,
            runtime_revision = outcome.document.runtime_revision,
            "configuration_saved"
        );
        Ok(SaveResult {
            state: document_state(&store, &outcome.document)?,
            persisted: outcome.persisted,
            diagnostic: outcome.diagnostic,
        })
    })
    .await;
    respond(result, &request_id)
}

async fn post_reload(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
) -> Response {
    if let Some(response) =
        validate_v2_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    let Some(host) = services.config_host.clone() else {
        return v2_error_response(ErrorCode::ServiceUnavailable, &request_id);
    };
    let result = detached(&services.config_store, move |store| async move {
        let document = store.reload(&*host).await?;
        tracing::info!(
            event = "configuration_reloaded",
            component = "management",
            runtime_revision = document.runtime_revision,
            "configuration_reloaded"
        );
        Ok(ReloadResult {
            state: document_state(&store, &document)?,
        })
    })
    .await;
    respond(result, &request_id)
}

async fn post_persist(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
) -> Response {
    if let Some(response) =
        validate_v2_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    let result = detached(&services.config_store, |store| async move {
        let document = store.persist().await?;
        tracing::info!(
            event = "configuration_persisted",
            component = "management",
            "configuration_persisted"
        );
        Ok(PersistResult {
            state: document_state(&store, &document)?,
        })
    })
    .await;
    respond(result, &request_id)
}

/// 在独立任务中执行写操作并等待结果；请求被取消时任务继续运行到结束。
async fn detached<T, F, Fut>(store: &Arc<ConfigStore>, work: F) -> Result<T, ManagementError>
where
    T: Send + 'static,
    F: FnOnce(Arc<ConfigStore>) -> Fut,
    Fut: Future<Output = Result<T, ManagementError>> + Send + 'static,
{
    tokio::spawn(work(Arc::clone(store)))
        .await
        .map_err(|_| ManagementError::from(StoreError::Internal))?
}

fn respond<T: serde::Serialize>(
    result: Result<T, ManagementError>,
    request_id: &RequestId,
) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => v2_error_response_detailed(error, request_id),
    }
}

fn body_bytes(body: Result<Bytes, BytesRejection>) -> Result<Bytes, ErrorCode> {
    body.map_err(|error| {
        if error.into_response().status() == StatusCode::PAYLOAD_TOO_LARGE {
            ErrorCode::PayloadTooLarge
        } else {
            ErrorCode::InvalidArgument
        }
    })
}

fn find_file_hosts(
    config: &ResolvedConfig,
    name: &str,
) -> Option<(ConfigId, HostsFormat, std::path::PathBuf)> {
    config.hosts.iter().find_map(|item| match item {
        ResolvedHostsResource::File {
            id, format, path, ..
        } if id.as_str() == name => Some((id.clone(), *format, path.clone())),
        _ => None,
    })
}

async fn get_hosts_file_content(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let Some(coordinator) = services
        .queries
        .as_ref()
        .map(|queries| queries.coordinator())
        .or_else(|| services.config_host.as_ref().map(|host| host.coordinator()))
    else {
        return v2_error_response(ErrorCode::ServiceUnavailable, &request_id);
    };
    let runtime = coordinator.load();
    let Some((_, format, path)) = find_file_hosts(runtime.snapshot().config(), &name) else {
        return v2_error_response(ErrorCode::NotFound, &request_id);
    };

    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Json(HostsFileContentRead {
                name,
                format,
                exists: false,
                editable: true,
                content: String::new(),
                content_hash: None,
                byte_len: 0,
            })
            .into_response();
        }
        Err(error) => {
            let diag = ResourceLoadError::Metadata {
                resource: name,
                kind: error.kind(),
            }
            .diagnostic();
            return v2_error_response_detailed(
                ManagementError::with_diagnostic(ErrorCode::ValidationFailed, diag),
                &request_id,
            );
        }
    };

    if metadata.file_type().is_symlink() {
        let diag = ResourceLoadError::Symlink { resource: name }.diagnostic();
        return v2_error_response_detailed(
            ManagementError::with_diagnostic(ErrorCode::ValidationFailed, diag),
            &request_id,
        );
    }
    if !metadata.is_file() {
        let diag = Diagnostic::new(
            "resource_load",
            "RESOURCE_NOT_FILE",
            "本地 Hosts 路径不是常规文件",
        )
        .with_resource(&name);
        return v2_error_response_detailed(
            ManagementError::with_diagnostic(ErrorCode::ValidationFailed, diag),
            &request_id,
        );
    }

    let byte_len = metadata.len();
    if byte_len > MAX_HOSTS_FILE_EDIT_BYTES as u64 {
        return Json(HostsFileContentRead {
            name,
            format,
            exists: true,
            editable: false,
            content: String::new(),
            content_hash: None,
            byte_len,
        })
        .into_response();
    }

    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let diag = ResourceLoadError::Read {
                resource: name,
                kind: error.kind(),
            }
            .diagnostic();
            return v2_error_response_detailed(
                ManagementError::with_diagnostic(ErrorCode::ValidationFailed, diag),
                &request_id,
            );
        }
    };
    if bytes.len() > MAX_HOSTS_FILE_EDIT_BYTES {
        return Json(HostsFileContentRead {
            name,
            format,
            exists: true,
            editable: false,
            content: String::new(),
            content_hash: None,
            byte_len: bytes.len() as u64,
        })
        .into_response();
    }
    let content = match String::from_utf8(bytes) {
        Ok(content) => content,
        Err(_) => {
            let diag = ResourceLoadError::InvalidUtf8 { resource: name }.diagnostic();
            return v2_error_response_detailed(
                ManagementError::with_diagnostic(ErrorCode::ValidationFailed, diag),
                &request_id,
            );
        }
    };
    let content_hash = deterministic_hash(content.as_bytes());
    let actual_len = content.len() as u64;
    Json(HostsFileContentRead {
        name,
        format,
        exists: true,
        editable: true,
        content,
        content_hash: Some(content_hash),
        byte_len: actual_len,
    })
    .into_response()
}

async fn post_hosts_file_content(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    if let Some(response) =
        validate_v2_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    let Some(coordinator) = services
        .queries
        .as_ref()
        .map(|queries| queries.coordinator())
        .or_else(|| services.config_host.as_ref().map(|host| host.coordinator()))
    else {
        return v2_error_response(ErrorCode::ServiceUnavailable, &request_id);
    };
    let body = match body_bytes(body) {
        Ok(body) => body,
        Err(error) => return v2_error_response(error, &request_id),
    };
    let req: HostsFileContentWriteRequest = match serde_json::from_slice(&body) {
        Ok(req) => req,
        Err(_) => return v2_error_response(ErrorCode::InvalidArgument, &request_id),
    };
    if req.content.len() > MAX_HOSTS_FILE_EDIT_BYTES {
        return v2_error_response(ErrorCode::PayloadTooLarge, &request_id);
    }

    let runtime = coordinator.load();
    let Some((resource_id, format, path)) = find_file_hosts(runtime.snapshot().config(), &name)
    else {
        return v2_error_response(ErrorCode::NotFound, &request_id);
    };

    // 写盘前按对应格式严格预校验，避免把非法内容写入磁盘。
    let limits = HostsLimits::default();
    let parsed_index = match format {
        HostsFormat::Hosts => HostsIndex::parse_hosts_with_limits(&req.content, limits),
        HostsFormat::Json => HostsIndex::parse_json_with_limits(&req.content, limits),
    };
    let parsed_index = match parsed_index {
        Ok(index) => index,
        Err(source) => {
            let diag = ResourceLoadError::Parse {
                resource: name,
                source,
                limits: Box::new(limits),
            }
            .diagnostic();
            return v2_error_response_detailed(
                ManagementError::with_diagnostic(ErrorCode::ValidationFailed, diag),
                &request_id,
            );
        }
    };

    let Ok(_write_guard) = hosts_file_write_lock().try_lock() else {
        return v2_error_response(ErrorCode::OperationBusy, &request_id);
    };

    match std::fs::symlink_metadata(&path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                let diag = ResourceLoadError::Symlink { resource: name }.diagnostic();
                return v2_error_response_detailed(
                    ManagementError::with_diagnostic(ErrorCode::ValidationFailed, diag),
                    &request_id,
                );
            }
            if !meta.is_file() {
                let diag = Diagnostic::new(
                    "resource_load",
                    "RESOURCE_NOT_FILE",
                    "本地 Hosts 路径不是常规文件",
                )
                .with_resource(&name);
                return v2_error_response_detailed(
                    ManagementError::with_diagnostic(ErrorCode::ValidationFailed, diag),
                    &request_id,
                );
            }
            if !req.overwrite_disk {
                match std::fs::read(&path) {
                    Ok(existing) => {
                        let current_hash = deterministic_hash(&existing);
                        if req.expected_hash.as_deref() != Some(current_hash.as_str()) {
                            let diag = Diagnostic::new(
                                "hosts_file_write",
                                "HOSTS_FILE_CHANGED",
                                "本地 Hosts 文件已被外部修改，请重新加载或确认覆盖。",
                            )
                            .with_resource(&name);
                            return v2_error_response_detailed(
                                ManagementError::with_diagnostic(
                                    ErrorCode::ConfigFileChanged,
                                    diag,
                                ),
                                &request_id,
                            );
                        }
                    }
                    Err(error) => {
                        let diag = ResourceLoadError::Read {
                            resource: name,
                            kind: error.kind(),
                        }
                        .diagnostic();
                        return v2_error_response_detailed(
                            ManagementError::with_diagnostic(ErrorCode::PersistenceFailed, diag),
                            &request_id,
                        );
                    }
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if !req.overwrite_disk && req.expected_hash.is_some() {
                let diag = Diagnostic::new(
                    "hosts_file_write",
                    "HOSTS_FILE_CHANGED",
                    "本地 Hosts 文件已不存在，请重新加载或确认覆盖创建。",
                )
                .with_resource(&name);
                return v2_error_response_detailed(
                    ManagementError::with_diagnostic(ErrorCode::ConfigFileChanged, diag),
                    &request_id,
                );
            }
        }
        Err(error) => {
            let diag = ResourceLoadError::Metadata {
                resource: name,
                kind: error.kind(),
            }
            .diagnostic();
            return v2_error_response_detailed(
                ManagementError::with_diagnostic(ErrorCode::PersistenceFailed, diag),
                &request_id,
            );
        }
    }

    if let Err(error) = atomic_write_hosts_file(&path, req.content.as_bytes()) {
        let diag = Diagnostic::new(
            "hosts_file_write",
            "HOSTS_FILE_WRITE_IO",
            format!("本地 Hosts 文件写入失败；I/O 类别={:?}", error.kind()),
        )
        .with_resource(&name);
        return v2_error_response_detailed(
            ManagementError::with_diagnostic(ErrorCode::PersistenceFailed, diag),
            &request_id,
        );
    }

    let content_hash = deterministic_hash(req.content.as_bytes());
    let byte_len = req.content.len() as u64;
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let started = Instant::now();
    let deadline = Deadline::new(Instant::now() + Duration::from_secs(10));
    let refresh_result = runtime
        .refresh_resource_force(&resource_id, now_secs, deadline, Cancellation::new())
        .await;
    let duration_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let (refreshed, record_count) = match refresh_result {
        Ok(RefreshedResourceSnapshot::Hosts(snap)) => {
            let count = snap.compiled().record_count() as u64;
            coordinator.refresh_history().record_attempt(
                RefreshHistoryModule::Hosts,
                name.clone(),
                ResourceSourceKind::File,
                RefreshHistoryTrigger::Manual,
                RefreshHistoryStatus::Succeeded,
                duration_ms,
                RefreshConditionSnapshot::Ready,
                Some(count),
                None,
            );
            (true, count)
        }
        Ok(RefreshedResourceSnapshot::RuleSet(_)) => (false, parsed_index.record_count() as u64),
        Err(error) => {
            let diag = error.diagnostic();
            coordinator.refresh_history().record_attempt(
                RefreshHistoryModule::Hosts,
                name.clone(),
                ResourceSourceKind::File,
                RefreshHistoryTrigger::Manual,
                RefreshHistoryStatus::Failed,
                duration_ms,
                RefreshConditionSnapshot::Stale,
                None,
                Some(diag),
            );
            (false, parsed_index.record_count() as u64)
        }
    };

    Json(HostsFileContentWriteResult {
        name,
        content_hash,
        byte_len,
        record_count,
        refreshed,
    })
    .into_response()
}

fn atomic_write_hosts_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "hosts file path has no parent directory",
        )
    })?;
    if !parent.exists() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::symlink_metadata(parent)?.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "hosts parent directory must not be a symlink",
        ));
    }
    let seq = HOSTS_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_path = parent.join(format!(".fluxdns-hosts-tmp-{}-{seq}", std::process::id()));
    let write_outcome = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_outcome {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
