//! 运行时状态、候选 prepare 和 listener 绑定生命周期。

mod bind;
mod coordinator;
mod prepared;
mod refresh_history;
mod snapshot;
mod supervisor;
mod system_clock;
mod system_socket;

pub(crate) use bind::bind_prepared_reusing;
pub use bind::{BindError, BoundCandidate, BoundEndpointHandle, BoundListenerSet, bind_prepared};
pub use coordinator::{
    ActivationError, ActiveRuntime, AdmissionError, RequestGuard, ResourceRefreshCoordinatorError,
    RuntimeCoordinator, RuntimeLease, RuntimeReloadError, RuntimeReuseError,
};
pub(crate) use coordinator::{CacheFinalizerShutdownSummary, ServiceActivationConflict};
pub use prepared::{
    PreflightReport, PrepareError, PreparedRuntime, RefreshedResourceSnapshot, ResourceRefreshError,
};
pub use refresh_history::{
    LastResourceRefresh, MAX_REFRESH_HISTORY_ENTRIES, RefreshConditionSnapshot,
    RefreshHistoryModule, RefreshHistoryQueryResult, RefreshHistoryStatus, RefreshHistoryTrigger,
    ResourceRefreshHistory, ResourceRefreshRecord,
};
pub use snapshot::{RuntimeSnapshot, RuntimeSnapshotSummary};
pub use supervisor::{
    FaultLevel, RestartPolicy, ShutdownPhaseStatus, ShutdownReport, Supervisor, SupervisorError,
    TaskCompletion, TaskError, TaskErrorKind, TaskExit, TaskFuture, TaskId, TaskIdError, TaskSpec,
};
pub use system_clock::SystemClock;
pub use system_socket::SystemSocketFactory;
