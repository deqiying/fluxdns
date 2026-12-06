//! CacheFacade：把 lookup、准入和底层 CacheStore 组合成稳定的缓存边界。

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::dns::{CancelReason, Cancellation, CanonicalResponse, RuntimeRevision};
use crate::ports::cache::{
    CacheCondition, CacheKey, CacheLoadCompletion, CacheLoadFailure, CacheLoadLease,
    CacheLoadReservation, CacheLoadWaiter, CacheRecord, CacheStore, CacheUpstreamProvenance,
    CacheWriteOutcome,
};
use crate::ports::{PortError, PortErrorClass, PortFuture};
use tokio::task::JoinSet;

use super::admission::{
    CacheAdmissionError, CacheAdmissionOutcome, CacheAdmissionPolicy, CacheAdmissionRejection,
    admit_response,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CacheFacadeOptions {
    pub enabled: bool,
    pub optimistic_enabled: bool,
    pub admission: CacheAdmissionPolicy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheFacadeBuildError {
    ZeroRefreshCapacity,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LateCacheFinalizerBuildError {
    ZeroCapacity,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LateCacheFinalizerSubmitError {
    Shutdown,
    Capacity,
}

/// 单个 cache finalizer 在停机阶段产生的有界结果。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LateCacheFinalizerShutdownSummary {
    /// 后台任务是否都在 deadline 内完成关闭。
    pub completed: bool,
}

impl Default for CacheFacadeOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            optimistic_enabled: false,
            admission: CacheAdmissionPolicy::default(),
        }
    }
}

#[derive(Clone)]
pub struct CacheFacade {
    store: Arc<dyn CacheStore>,
    options: CacheFacadeOptions,
    refresh_admission: Arc<RefreshAdmission>,
}

/// 在客户端响应已经完成后执行有界 cache write 的后台 finalizer。
///
/// finalizer 不拥有请求响应权；调用方只能提交一条 typed write request，任务会在
/// shutdown 取消时停止，并等待所有已提交任务退出。容量不足时直接拒绝提交，避免
/// late result 在高并发下无限堆积。
#[derive(Clone)]
pub struct LateCacheFinalizer {
    state: Arc<LateCacheFinalizerState>,
}

struct LateCacheFinalizerState {
    permits: Arc<tokio::sync::Semaphore>,
    cancellation: Cancellation,
    active: AtomicUsize,
    idle: tokio::sync::Notify,
    tasks: std::sync::Mutex<JoinSet<()>>,
}

struct FinalizerTaskGuard {
    state: Arc<LateCacheFinalizerState>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl Drop for FinalizerTaskGuard {
    fn drop(&mut self) {
        self.state.active.fetch_sub(1, Ordering::AcqRel);
        self.state.idle.notify_waiters();
    }
}

impl fmt::Debug for LateCacheFinalizer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LateCacheFinalizer")
            .field("capacity", &self.state.permits.available_permits())
            .field("active", &self.state.active.load(Ordering::Acquire))
            .field("shutdown", &self.state.cancellation.is_cancelled())
            .finish()
    }
}

impl LateCacheFinalizer {
    pub fn new(capacity: usize) -> Result<Self, LateCacheFinalizerBuildError> {
        if capacity == 0 {
            return Err(LateCacheFinalizerBuildError::ZeroCapacity);
        }
        Ok(Self {
            state: Arc::new(LateCacheFinalizerState {
                permits: Arc::new(tokio::sync::Semaphore::new(capacity)),
                cancellation: Cancellation::new(),
                active: AtomicUsize::new(0),
                idle: tokio::sync::Notify::new(),
                tasks: std::sync::Mutex::new(JoinSet::new()),
            }),
        })
    }

    pub fn active_tasks(&self) -> usize {
        self.state.active.load(Ordering::Acquire)
    }

    /// 测试专用完成屏障；不会取消任务，也不改变生产 deadline。
    #[cfg(test)]
    pub(crate) async fn wait_idle_for_test(&self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = self.state.idle.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.active_tasks() == 0 {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("finalizer idle watchdog expired");
    }

    pub fn is_shutdown(&self) -> bool {
        self.state.cancellation.is_cancelled()
    }

    pub fn submit(
        &self,
        facade: Arc<CacheFacade>,
        request: CacheWriteRequest,
    ) -> Result<(), LateCacheFinalizerSubmitError> {
        self.submit_task(async move {
            let _ = facade.write_response(request).await;
        })
    }

    /// 在同一个有界 finalizer 中运行不阻塞客户端响应的后台任务。
    ///
    /// `submit` 继续覆盖普通 cache write；该入口供 optimistic refresh 或
    /// parallel late result 在获得最终写请求前复用同一容量和 shutdown 边界。
    pub fn submit_task<F>(&self, task: F) -> Result<(), LateCacheFinalizerSubmitError>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut tasks = self
            .state
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_shutdown() {
            return Err(LateCacheFinalizerSubmitError::Shutdown);
        }
        let permit = self
            .state
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| LateCacheFinalizerSubmitError::Capacity)?;
        self.state.active.fetch_add(1, Ordering::AcqRel);
        let state = Arc::clone(&self.state);
        // guard 必须随 future 一起创建；首次 poll 前被 abort 也要释放 active 和许可。
        let task_guard = FinalizerTaskGuard {
            state: Arc::clone(&state),
            _permit: permit,
        };
        while tasks.try_join_next().is_some() {}
        tasks.spawn(async move {
            let _task_guard = task_guard;
            tokio::select! {
                biased;
                _ = state.cancellation.cancelled() => {}
                _ = task => {}
            }
        });
        Ok(())
    }

    pub async fn shutdown(&self) {
        let mut tasks = self.take_tasks_for_shutdown();
        while tasks.join_next().await.is_some() {}
    }

    /// 触发 shutdown，并在 deadline 内等待所有已提交任务回收。
    /// 超时后 abort 剩余 task，并以摘要通知 Runtime 是否存在持久化缺口。
    pub async fn shutdown_until(
        &self,
        deadline: crate::dns::Deadline,
    ) -> LateCacheFinalizerShutdownSummary {
        let mut tasks = self.take_tasks_for_shutdown();
        let tasks_completed = loop {
            if tasks.is_empty() {
                break true;
            }
            let remaining = deadline.remaining(Instant::now());
            if remaining.is_zero() {
                tasks.abort_all();
                while tasks.join_next().await.is_some() {}
                break false;
            }
            match tokio::time::timeout(remaining, tasks.join_next()).await {
                Ok(Some(_)) => {}
                Ok(None) => break true,
                Err(_) => {
                    tasks.abort_all();
                    while tasks.join_next().await.is_some() {}
                    break false;
                }
            }
        };
        LateCacheFinalizerShutdownSummary {
            completed: tasks_completed,
        }
    }

    fn take_tasks_for_shutdown(&self) -> JoinSet<()> {
        self.state.cancellation.cancel(CancelReason::Shutdown);
        self.state.permits.close();
        let mut guard = self
            .state
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::replace(&mut *guard, JoinSet::new())
    }
}

struct RefreshAdmission {
    max_concurrency: usize,
    in_flight: AtomicUsize,
}

impl RefreshAdmission {
    const UNBOUNDED: usize = usize::MAX;

    fn new(max_concurrency: Option<usize>) -> Result<Self, CacheFacadeBuildError> {
        let max_concurrency = match max_concurrency {
            Some(0) => return Err(CacheFacadeBuildError::ZeroRefreshCapacity),
            Some(value) => value,
            None => Self::UNBOUNDED,
        };
        Ok(Self {
            max_concurrency,
            in_flight: AtomicUsize::new(0),
        })
    }

    fn try_acquire(self: &Arc<Self>) -> Option<Arc<RefreshLease>> {
        let mut current = self.in_flight.load(Ordering::Acquire);
        loop {
            if current >= self.max_concurrency || current == usize::MAX {
                return None;
            }
            match self.in_flight.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(Arc::new(RefreshLease {
                        admission: Arc::clone(self),
                    }));
                }
                Err(observed) => current = observed,
            }
        }
    }

    fn max_concurrency(&self) -> Option<usize> {
        (self.max_concurrency != Self::UNBOUNDED).then_some(self.max_concurrency)
    }
}

struct RefreshLease {
    admission: Arc<RefreshAdmission>,
}

impl Drop for RefreshLease {
    fn drop(&mut self) {
        self.admission.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

impl fmt::Debug for CacheFacade {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CacheFacade")
            .field("enabled", &self.options.enabled)
            .field("optimistic_enabled", &self.options.optimistic_enabled)
            .field("admission", &self.options.admission)
            .field(
                "refresh_capacity",
                &self.refresh_admission.max_concurrency(),
            )
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub enum CacheLookup {
    Disabled,
    /// store 中没有该 key 的条目。
    Miss,
    Fresh(CacheRecord),
    Stale {
        record: CacheRecord,
        refresh: CacheRefreshPermit,
    },
    /// 条目存在但已过 TTL，且当前不允许乐观返回；调用方必须回源并替换该版本。
    Expired(CacheRecord),
    StoreUnavailable,
}

pub struct CacheWriteRequest {
    pub key: CacheKey,
    pub condition: CacheCondition,
    pub response: Arc<CanonicalResponse>,
    pub upstream: CacheUpstreamProvenance,
    pub now: Instant,
    pub producer_revision: RuntimeRevision,
    pub deadline: crate::dns::Deadline,
}

/// 可从 DNS 请求任务一次性移交给后台 worker 的 cache commit。
///
/// candidate 持有 single-flight leader lease；若事件或 commit 队列丢弃它，lease 的
/// RAII guard 会立即释放 follower，避免过载路径形成永久等待。
pub struct CacheCommitCandidate {
    facade: Arc<CacheFacade>,
    request: CacheWriteRequest,
    lease: CacheLoadLease,
    observation: Option<crate::dns::CacheActivityGuard>,
}

impl fmt::Debug for CacheCommitCandidate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CacheCommitCandidate")
            .field("key", &self.request.key)
            .field("condition", &self.request.condition)
            .field("producer_revision", &self.request.producer_revision)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheCommitOutcome {
    Stored,
    Rejected,
    Conflict,
    Unavailable,
    Dropped,
}

impl CacheCommitCandidate {
    pub fn new(
        facade: Arc<CacheFacade>,
        request: CacheWriteRequest,
        lease: CacheLoadLease,
    ) -> Self {
        Self {
            facade,
            request,
            lease,
            observation: None,
        }
    }

    /// 同一候选的实际写入结果供详情消费；队列丢弃由 guard 终结。
    pub fn observe(mut self, trace: &crate::dns::RequestTrace) -> Self {
        self.observation = Some(trace.begin_cache(crate::dns::CacheActivityKind::Write));
        self
    }

    /// 使用独立短 deadline 完成内存提交并发布 single-flight 终态。
    ///
    /// TTL 的起算时间保留 producer 写入 request 的 `now`，不会因 worker 排队而延后。
    pub async fn commit(mut self, timeout: Duration) -> CacheCommitOutcome {
        let deadline = crate::dns::Deadline::new(Instant::now() + timeout);
        self.request.deadline = deadline;
        // 版本 CAS 可能正好落在目标条目被保留期结束或容量淘汰清除之后。此时 store 里确实没有
        // 可见记录，按「无条目」重试一次，否则本次已经取回的结果会被静默丢弃，并让等待该 lease
        // 的 follower 重复回源。仅在原条件是版本 CAS 时重试：`Absent` 得到 `Conflict(None)`
        // 属于异常，不应掩盖。
        let absent_retry =
            matches!(self.request.condition, CacheCondition::Version(_)).then(|| {
                CacheWriteRequest {
                    key: self.request.key.clone(),
                    condition: CacheCondition::Absent,
                    response: Arc::clone(&self.request.response),
                    upstream: self.request.upstream.clone(),
                    now: self.request.now,
                    producer_revision: self.request.producer_revision,
                    deadline,
                }
            });
        let response_class = self.request.response.class();
        let write = self.facade.write_response(self.request).await;
        let write = match (write, absent_retry) {
            (
                Ok(CacheWriteResult::Stored {
                    outcome: CacheWriteOutcome::Conflict(None),
                    ..
                }),
                Some(retry),
            ) => self.facade.write_response(retry).await,
            (write, _) => write,
        };
        if let Some(observation) = self.observation.take() {
            observation.result(response_class.into(), cache_written_ttl_secs(&write));
            observation.finish(cache_activity_outcome(&write));
        }
        let (outcome, completion) = match write {
            Ok(CacheWriteResult::Stored {
                outcome: CacheWriteOutcome::Inserted(_) | CacheWriteOutcome::Replaced(_),
                record: Some(record),
            }) if record.entry.expires_at > Instant::now() => (
                CacheCommitOutcome::Stored,
                CacheLoadCompletion::Ready(record),
            ),
            Ok(CacheWriteResult::Stored {
                outcome: CacheWriteOutcome::Conflict(_),
                ..
            }) => (CacheCommitOutcome::Conflict, CacheLoadCompletion::Miss),
            Ok(CacheWriteResult::Stored { .. }) | Ok(CacheWriteResult::Rejected(_)) => {
                (CacheCommitOutcome::Rejected, CacheLoadCompletion::Miss)
            }
            Err(_) => (
                CacheCommitOutcome::Unavailable,
                CacheLoadCompletion::Failed(CacheLoadFailure::Unavailable),
            ),
        };
        if self
            .facade
            .publish_load(self.lease, completion, deadline)
            .await
            .is_err()
        {
            return CacheCommitOutcome::Unavailable;
        }
        outcome
    }
}

/// 根据实际 CAS 写入结果分类，不能用 lookup miss/expired 推断写入成功。
pub(crate) fn cache_activity_outcome(
    result: &Result<CacheWriteResult, CacheFacadeError>,
) -> crate::dns::CacheActivityOutcome {
    use crate::dns::CacheActivityOutcome as Outcome;
    match result {
        Ok(CacheWriteResult::Stored {
            outcome: CacheWriteOutcome::Inserted(_),
            ..
        }) => Outcome::Inserted,
        Ok(CacheWriteResult::Stored {
            outcome: CacheWriteOutcome::Replaced(_),
            ..
        }) => Outcome::Updated,
        Ok(CacheWriteResult::Stored {
            outcome: CacheWriteOutcome::Conflict(_),
            ..
        }) => Outcome::Conflict,
        Ok(_) => Outcome::Rejected,
        Err(_) => Outcome::Failed,
    }
}

/// 实际插入或替换的条目生命周期（秒）；未写入时为空，不用请求 TTL 推断。
pub(crate) fn cache_written_ttl_secs(
    result: &Result<CacheWriteResult, CacheFacadeError>,
) -> Option<u64> {
    match result {
        Ok(CacheWriteResult::Stored {
            outcome: CacheWriteOutcome::Inserted(_) | CacheWriteOutcome::Replaced(_),
            record: Some(record),
        }) => Some(
            record
                .entry
                .expires_at
                .saturating_duration_since(record.entry.inserted_at)
                .as_secs(),
        ),
        _ => None,
    }
}

#[derive(Clone)]
pub struct CacheRefreshPermit {
    key: CacheKey,
    version: crate::ports::cache::CacheVersion,
    consumed: Arc<AtomicBool>,
    lease: Option<Arc<RefreshLease>>,
}

impl fmt::Debug for CacheRefreshPermit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CacheRefreshPermit")
            .field("key", &self.key)
            .field("version", &self.version)
            .field("admitted", &self.is_admitted())
            .field("consumed", &self.consumed.load(Ordering::Acquire))
            .finish()
    }
}

impl CacheRefreshPermit {
    pub fn key(&self) -> &CacheKey {
        &self.key
    }

    pub const fn version(&self) -> crate::ports::cache::CacheVersion {
        self.version
    }

    /// 当前 stale lookup 是否获得了 refresh admission slot。
    pub fn is_admitted(&self) -> bool {
        self.lease.is_some()
    }

    /// 同一个 permit 只允许一个 refresh caller 获得执行权。
    pub fn try_consume(&self) -> bool {
        self.is_admitted()
            && self
                .consumed
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }
}

#[derive(Debug)]
pub enum CacheWriteResult {
    Stored {
        outcome: CacheWriteOutcome,
        /// Insert/replace 时直接复用本次生成的 record，避免 single-flight 再次读取 store。
        record: Option<CacheRecord>,
    },
    Rejected(CacheAdmissionRejection),
}

#[derive(Debug)]
pub enum CacheFacadeError {
    Admission(CacheAdmissionError),
    Store(PortError),
}

impl From<CacheAdmissionError> for CacheFacadeError {
    fn from(error: CacheAdmissionError) -> Self {
        Self::Admission(error)
    }
}

impl CacheFacade {
    pub fn new(store: Arc<dyn CacheStore>, options: CacheFacadeOptions) -> Self {
        Self {
            store,
            options,
            refresh_admission: Arc::new(
                RefreshAdmission::new(None)
                    .expect("unbounded refresh admission must always be valid"),
            ),
        }
    }

    pub fn try_new_with_refresh_capacity(
        store: Arc<dyn CacheStore>,
        options: CacheFacadeOptions,
        max_concurrency: usize,
    ) -> Result<Self, CacheFacadeBuildError> {
        Ok(Self {
            store,
            options,
            refresh_admission: Arc::new(RefreshAdmission::new(Some(max_concurrency))?),
        })
    }

    pub fn options(&self) -> CacheFacadeOptions {
        self.options
    }

    pub fn store(&self) -> &Arc<dyn CacheStore> {
        &self.store
    }

    pub fn refresh_capacity(&self) -> Option<usize> {
        self.refresh_admission.max_concurrency()
    }

    pub async fn lookup(
        &self,
        key: &CacheKey,
        deadline: crate::dns::Deadline,
    ) -> Result<CacheLookup, CacheFacadeError> {
        self.lookup_at(key, deadline, Instant::now()).await
    }

    pub async fn lookup_at(
        &self,
        key: &CacheKey,
        deadline: crate::dns::Deadline,
        now: Instant,
    ) -> Result<CacheLookup, CacheFacadeError> {
        if !self.options.enabled {
            return Ok(CacheLookup::Disabled);
        }
        let record = match self.store.get(key, deadline).await {
            Ok(Some(record)) => record,
            Ok(None) => return Ok(CacheLookup::Miss),
            Err(error) if matches!(error.class(), PortErrorClass::Unavailable) => {
                return Ok(CacheLookup::StoreUnavailable);
            }
            Err(error) => return Err(CacheFacadeError::Store(error)),
        };
        if now < record.entry.expires_at {
            return Ok(CacheLookup::Fresh(record));
        }
        if self.options.optimistic_enabled
            && record
                .entry
                .stale_until
                .is_some_and(|stale_until| now < stale_until)
        {
            return Ok(CacheLookup::Stale {
                refresh: CacheRefreshPermit {
                    key: key.clone(),
                    version: record.version,
                    consumed: Arc::new(AtomicBool::new(false)),
                    lease: self.refresh_admission.try_acquire(),
                },
                record,
            });
        }
        Ok(CacheLookup::Expired(record))
    }

    pub fn write_response<'a>(
        &'a self,
        request: CacheWriteRequest,
    ) -> PortFuture<'a, Result<CacheWriteResult, CacheFacadeError>> {
        Box::pin(async move {
            if !self.options.enabled {
                return Ok(CacheWriteResult::Rejected(
                    CacheAdmissionRejection::OtherResponse,
                ));
            }
            let entry = match admit_response(
                self.options.admission,
                request.response,
                request.upstream,
                request.now,
                request.producer_revision,
            )? {
                CacheAdmissionOutcome::Accepted(entry) => entry,
                CacheAdmissionOutcome::Rejected(rejection) => {
                    return Ok(CacheWriteResult::Rejected(rejection));
                }
            };
            let key = request.key;
            let outcome = self
                .store
                .compare_and_swap(key, request.condition, Arc::clone(&entry), request.deadline)
                .await
                .map_err(CacheFacadeError::Store)?;
            let record = match outcome {
                CacheWriteOutcome::Inserted(version) | CacheWriteOutcome::Replaced(version) => {
                    let record = CacheRecord { version, entry };
                    Some(record)
                }
                CacheWriteOutcome::Conflict(_) | CacheWriteOutcome::RejectedQuality => None,
            };
            Ok(CacheWriteResult::Stored { outcome, record })
        })
    }

    pub fn reserve_load<'a>(
        &'a self,
        key: CacheKey,
        deadline: crate::dns::Deadline,
    ) -> PortFuture<'a, Result<CacheLoadReservation, CacheFacadeError>> {
        Box::pin(async move {
            if !self.options.enabled {
                return Err(CacheFacadeError::Store(PortError::new(
                    PortErrorClass::Unavailable,
                    "cache_facade.reserve_load",
                )));
            }
            self.store
                .reserve_load(key, deadline)
                .await
                .map_err(CacheFacadeError::Store)
        })
    }

    pub fn publish_load<'a>(
        &'a self,
        lease: CacheLoadLease,
        completion: CacheLoadCompletion,
        deadline: crate::dns::Deadline,
    ) -> PortFuture<'a, Result<(), CacheFacadeError>> {
        Box::pin(async move {
            self.store
                .publish_load(lease, completion, deadline)
                .await
                .map_err(CacheFacadeError::Store)
        })
    }

    pub fn abandon_load<'a>(
        &'a self,
        lease: CacheLoadLease,
        failure: CacheLoadFailure,
        deadline: crate::dns::Deadline,
    ) -> PortFuture<'a, Result<(), CacheFacadeError>> {
        Box::pin(async move {
            self.store
                .abandon_load(lease, failure, deadline)
                .await
                .map_err(CacheFacadeError::Store)
        })
    }

    pub fn wait_load<'a>(
        &'a self,
        waiter: CacheLoadWaiter,
        deadline: crate::dns::Deadline,
        cancellation: &'a crate::dns::Cancellation,
    ) -> PortFuture<'a, Result<CacheLoadCompletion, CacheFacadeError>> {
        Box::pin(async move {
            self.store
                .wait_load(waiter, deadline, cancellation)
                .await
                .map_err(CacheFacadeError::Store)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use hickory_proto::op::{Message, MessageType, OpCode, Query, ResponseCode};
    use hickory_proto::rr::{Name, RecordType};

    use crate::cache::{
        CacheAdmissionPolicy, CacheCommitCandidate, CacheCommitOutcome, CacheFacade,
        CacheFacadeBuildError, CacheFacadeOptions, CacheLookup, CacheWriteRequest,
        CacheWriteResult, LateCacheFinalizer, LateCacheFinalizerBuildError,
        LateCacheFinalizerSubmitError, MemoryCacheStore,
    };
    use crate::dns::{Cancellation, CanonicalQuery, CanonicalResponse, Deadline, RuntimeRevision};
    use crate::ports::cache::{
        CacheCondition, CacheInvalidation, CacheKey, CacheLoadCompletion, CacheLoadFailure,
        CacheLoadReservation, CacheNamespace, CacheStore,
    };

    fn key() -> CacheKey {
        CacheKey {
            namespace: CacheNamespace::Global,
            encoded: Arc::from(&b"facade.example/A"[..]),
            format_version: 1,
        }
    }

    fn response(code: ResponseCode) -> CanonicalResponse {
        let mut query_message = Message::new(1, MessageType::Query, OpCode::Query);
        query_message.add_query(Query::query(
            Name::from_str("facade.example.").unwrap(),
            RecordType::A,
        ));
        let query = CanonicalQuery::from_message(query_message).unwrap();
        CanonicalResponse::empty_response(&query, code).unwrap()
    }

    fn deadline() -> Deadline {
        Deadline::new(Instant::now() + Duration::from_secs(30))
    }

    fn write_request() -> CacheWriteRequest {
        CacheWriteRequest {
            key: key(),
            condition: CacheCondition::Absent,
            response: Arc::new(response(ResponseCode::NXDomain)),
            upstream:
                crate::ports::cache::CacheUpstreamProvenance::direct_from_validated_config_id(
                    "test-upstream",
                )
                .unwrap(),
            now: Instant::now(),
            producer_revision: RuntimeRevision(1),
            deadline: deadline(),
        }
    }

    #[tokio::test]
    async fn cache_commit_candidate_publishes_ready_to_followers() {
        let facade = Arc::new(CacheFacade::new(
            Arc::new(MemoryCacheStore::default()),
            CacheFacadeOptions::default(),
        ));
        let lease = match facade.reserve_load(key(), deadline()).await.unwrap() {
            CacheLoadReservation::Leader(lease) => lease,
            CacheLoadReservation::Follower(_) => panic!("first reservation must be leader"),
        };
        let waiter = match facade.reserve_load(key(), deadline()).await.unwrap() {
            CacheLoadReservation::Follower(waiter) => waiter,
            CacheLoadReservation::Leader(_) => panic!("second reservation must be follower"),
        };

        let trace = crate::dns::RequestTrace::new(Instant::now());
        trace.finish_response(crate::dns::ResponseDelivery::Sent, Instant::now());
        let outcome = CacheCommitCandidate::new(Arc::clone(&facade), write_request(), lease)
            .observe(&trace)
            .commit(Duration::from_secs(1))
            .await;
        assert_eq!(outcome, CacheCommitOutcome::Stored);
        assert_eq!(
            trace.settled().await.cache_activity.unwrap().outcome,
            crate::dns::CacheActivityOutcome::Inserted
        );
        assert!(matches!(
            facade
                .wait_load(waiter, deadline(), &Cancellation::new())
                .await
                .unwrap(),
            CacheLoadCompletion::Ready(_)
        ));
    }

    /// 版本 CAS 的目标条目在写回前已消失时，commit 必须按「无条目」重试，不能静默丢弃结果。
    ///
    /// 真实触发场景：回源途中过期条目越过保留期被 store 清除（或被容量淘汰），此时按旧版本
    /// 写回会得到 `Conflict(None)`；若不重试，本次结果不入缓存，等待该 lease 的 follower 还会
    /// 各自重复回源。
    #[tokio::test]
    async fn cache_commit_retries_as_absent_when_versioned_target_disappeared() {
        let facade = Arc::new(CacheFacade::new(
            Arc::new(MemoryCacheStore::default()),
            CacheFacadeOptions::default(),
        ));
        let stored = facade.write_response(write_request()).await.unwrap();
        let CacheWriteResult::Stored {
            record: Some(record),
            ..
        } = stored
        else {
            panic!("first write must store a record");
        };
        assert_eq!(
            facade
                .store()
                .invalidate(CacheInvalidation::Exact(key()), deadline())
                .await
                .unwrap(),
            1
        );

        let lease = match facade.reserve_load(key(), deadline()).await.unwrap() {
            CacheLoadReservation::Leader(lease) => lease,
            CacheLoadReservation::Follower(_) => panic!("first reservation must be leader"),
        };
        let waiter = match facade.reserve_load(key(), deadline()).await.unwrap() {
            CacheLoadReservation::Follower(waiter) => waiter,
            CacheLoadReservation::Leader(_) => panic!("second reservation must be follower"),
        };
        let mut request = write_request();
        request.condition = CacheCondition::Version(record.version);

        assert_eq!(
            CacheCommitCandidate::new(Arc::clone(&facade), request, lease)
                .commit(Duration::from_secs(1))
                .await,
            CacheCommitOutcome::Stored
        );
        // 重试必须真正写入，且 follower 拿到 Ready，而不是被误导为 Miss 后自行回源。
        assert!(matches!(
            facade.lookup(&key(), deadline()).await.unwrap(),
            CacheLookup::Fresh(_)
        ));
        assert!(matches!(
            facade
                .wait_load(waiter, deadline(), &Cancellation::new())
                .await
                .unwrap(),
            CacheLoadCompletion::Ready(_)
        ));
    }

    #[tokio::test]
    async fn dropping_cache_commit_candidate_releases_followers() {
        let facade = Arc::new(CacheFacade::new(
            Arc::new(MemoryCacheStore::default()),
            CacheFacadeOptions::default(),
        ));
        let lease = match facade.reserve_load(key(), deadline()).await.unwrap() {
            CacheLoadReservation::Leader(lease) => lease,
            CacheLoadReservation::Follower(_) => panic!("first reservation must be leader"),
        };
        let waiter = match facade.reserve_load(key(), deadline()).await.unwrap() {
            CacheLoadReservation::Follower(waiter) => waiter,
            CacheLoadReservation::Leader(_) => panic!("second reservation must be follower"),
        };

        drop(CacheCommitCandidate::new(
            facade.clone(),
            write_request(),
            lease,
        ));
        assert!(matches!(
            facade
                .wait_load(waiter, deadline(), &Cancellation::new())
                .await
                .unwrap(),
            CacheLoadCompletion::Failed(CacheLoadFailure::Abandoned)
        ));
    }

    // V2-O02：production Moka + finalizer，容量拒绝/停机/panic/丢弃都结束 leader lease。
    #[tokio::test]
    async fn contract_v2_finalizer_terminal_matrix_releases_moka_waiters() {
        for terminal in [
            "capacity", "shutdown", "panic", "drop", "success", "refused", "rejected",
        ] {
            let facade = Arc::new(CacheFacade::new(
                Arc::new(crate::cache::MokaCacheStore::new()),
                CacheFacadeOptions::default(),
            ));
            let CacheLoadReservation::Leader(lease) =
                facade.reserve_load(key(), deadline()).await.unwrap()
            else {
                panic!("first reservation must lead");
            };
            let CacheLoadReservation::Follower(waiter) =
                facade.reserve_load(key(), deadline()).await.unwrap()
            else {
                panic!("second reservation must follow");
            };
            let mut request = write_request();
            if terminal == "rejected" {
                let mut message = Message::new(0, MessageType::Query, OpCode::Query);
                message.queries = response(ResponseCode::NoError).as_message().queries.clone();
                let query = CanonicalQuery::from_message(message).unwrap();
                let answer = hickory_proto::rr::Record::from_rdata(
                    query.question().name().clone(),
                    0,
                    hickory_proto::rr::RData::A(hickory_proto::rr::rdata::A(
                        std::net::Ipv4Addr::LOCALHOST,
                    )),
                );
                request.response =
                    Arc::new(CanonicalResponse::response_with_answers(&query, [answer]).unwrap());
            } else if terminal == "refused" {
                request.response = Arc::new(response(ResponseCode::Refused));
            }
            let candidate = CacheCommitCandidate::new(Arc::clone(&facade), request, lease);
            let finalizer = LateCacheFinalizer::new(1).unwrap();
            match terminal {
                "capacity" => {
                    finalizer.submit_task(std::future::pending()).unwrap();
                    assert_eq!(
                        finalizer.submit_task(async move { drop(candidate) }),
                        Err(LateCacheFinalizerSubmitError::Capacity)
                    );
                }
                "shutdown" => {
                    finalizer.shutdown().await;
                    assert_eq!(
                        finalizer.submit_task(async move { drop(candidate) }),
                        Err(LateCacheFinalizerSubmitError::Shutdown)
                    );
                }
                "panic" => {
                    finalizer
                        .submit_task(async move {
                            let _candidate = candidate;
                            panic!("synthetic contract owner panic");
                        })
                        .unwrap();
                    finalizer.wait_idle_for_test().await;
                }
                "drop" => drop(candidate),
                "success" | "refused" | "rejected" => {
                    let outcome = candidate.commit(Duration::from_secs(1)).await;
                    assert_eq!(
                        outcome,
                        if terminal != "rejected" {
                            CacheCommitOutcome::Stored
                        } else {
                            CacheCommitOutcome::Rejected
                        }
                    );
                }
                _ => unreachable!(),
            }
            let completion = tokio::time::timeout(
                Duration::from_secs(5),
                facade.wait_load(waiter, deadline(), &Cancellation::new()),
            )
            .await
            .unwrap()
            .unwrap();
            match terminal {
                "success" | "refused" => {
                    let CacheLoadCompletion::Ready(record) = completion else {
                        panic!("expected shared cached response");
                    };
                    assert_eq!(
                        record.entry.expires_at - record.entry.inserted_at,
                        Duration::from_secs(10)
                    );
                    if terminal == "refused" {
                        assert_eq!(
                            record.entry.response.class(),
                            crate::dns::ResponseClass::Refused
                        );
                    }
                }
                "rejected" => assert!(matches!(completion, CacheLoadCompletion::Miss)),
                _ => assert!(matches!(
                    completion,
                    CacheLoadCompletion::Failed(CacheLoadFailure::Abandoned)
                )),
            }
            // shutdown 的 completed 表示回收完成，不把内部 panic 当作自动恢复。
            assert!(finalizer.shutdown_until(deadline()).await.completed);
            assert_eq!(finalizer.active_tasks(), 0);
            assert!(matches!(
                facade.reserve_load(key(), deadline()).await.unwrap(),
                CacheLoadReservation::Leader(_)
            ));
        }
    }
    #[tokio::test]
    async fn lookup_reports_disabled_and_fresh_states() {
        let store = Arc::new(MemoryCacheStore::default());
        let disabled = CacheFacade::new(
            store.clone(),
            CacheFacadeOptions {
                enabled: false,
                ..CacheFacadeOptions::default()
            },
        );
        assert!(matches!(
            disabled.lookup(&key(), deadline()).await.unwrap(),
            CacheLookup::Disabled
        ));

        let facade = CacheFacade::new(store, CacheFacadeOptions::default());
        let write = facade
            .write_response(CacheWriteRequest {
                key: key(),
                condition: CacheCondition::Absent,
                response: Arc::new(response(ResponseCode::NXDomain)),
                upstream:
                    crate::ports::cache::CacheUpstreamProvenance::direct_from_validated_config_id(
                        "test-upstream",
                    )
                    .unwrap(),
                now: Instant::now(),
                producer_revision: RuntimeRevision(1),
                deadline: deadline(),
            })
            .await
            .unwrap();
        assert!(matches!(write, CacheWriteResult::Stored { .. }));
        assert!(matches!(
            facade.lookup(&key(), deadline()).await.unwrap(),
            CacheLookup::Fresh(_)
        ));
    }

    #[tokio::test]
    async fn stale_lookup_requires_optimistic_option_and_uses_one_shot_permit() {
        let store = Arc::new(MemoryCacheStore::default());
        let facade = CacheFacade::new(
            store,
            CacheFacadeOptions {
                optimistic_enabled: true,
                admission: CacheAdmissionPolicy::new(
                    Duration::from_secs(5),
                    Some(Duration::from_secs(30)),
                ),
                ..CacheFacadeOptions::default()
            },
        );
        let now = Instant::now();
        let entry = Arc::new(crate::ports::cache::CacheEntry {
            response: crate::ports::cache::CachedResponse::from_canonical(&response(
                ResponseCode::NXDomain,
            ))
            .unwrap(),
            upstream:
                crate::ports::cache::CacheUpstreamProvenance::direct_from_validated_config_id(
                    "test-upstream",
                )
                .unwrap(),
            inserted_at: now - Duration::from_secs(10),
            expires_at: now - Duration::from_secs(1),
            stale_until: Some(now + Duration::from_secs(10)),
            response_class: crate::ports::cache::CacheResponseClass::NxDomain,
            producer_revision: RuntimeRevision(1),
            quality: crate::ports::cache::CacheQuality::Negative,
            checksum: 1,
            format_version: crate::ports::cache::CACHE_ENTRY_FORMAT_VERSION,
        });
        facade
            .store()
            .compare_and_swap(key(), CacheCondition::Absent, entry, deadline())
            .await
            .unwrap();
        let CacheLookup::Stale { refresh, .. } = facade.lookup(&key(), deadline()).await.unwrap()
        else {
            panic!("expected stale lookup");
        };
        assert!(refresh.try_consume());
        assert!(!refresh.try_consume());
    }

    /// 条目过期后必须报 `Expired`，否则调用方无法区分「条目过期回源」与「从未缓存」。
    #[tokio::test]
    async fn lookup_reports_expired_entry_when_it_cannot_be_answered() {
        let now = Instant::now();
        let expired = |stale_until: Option<Instant>| crate::ports::cache::CacheEntry {
            response: crate::ports::cache::CachedResponse::from_canonical(&response(
                ResponseCode::NXDomain,
            ))
            .unwrap(),
            upstream:
                crate::ports::cache::CacheUpstreamProvenance::direct_from_validated_config_id(
                    "test-upstream",
                )
                .unwrap(),
            inserted_at: now - Duration::from_secs(120),
            expires_at: now - Duration::from_secs(1),
            stale_until,
            response_class: crate::ports::cache::CacheResponseClass::NxDomain,
            producer_revision: RuntimeRevision(1),
            quality: crate::ports::cache::CacheQuality::Negative,
            checksum: 1,
            format_version: crate::ports::cache::CACHE_ENTRY_FORMAT_VERSION,
        };

        // 未启用乐观缓存：过期即不可应答。
        let without_optimistic = CacheFacade::new(
            Arc::new(MemoryCacheStore::default()),
            CacheFacadeOptions::default(),
        );
        without_optimistic
            .store()
            .compare_and_swap(
                key(),
                CacheCondition::Absent,
                Arc::new(expired(None)),
                deadline(),
            )
            .await
            .unwrap();
        assert!(matches!(
            without_optimistic
                .lookup_at(&key(), deadline(), now)
                .await
                .unwrap(),
            CacheLookup::Expired(_)
        ));

        // 启用乐观缓存但乐观窗口已结束：同样只回源，不再返回 stale。
        let after_optimistic = CacheFacade::new(
            Arc::new(MemoryCacheStore::default()),
            CacheFacadeOptions {
                optimistic_enabled: true,
                admission: CacheAdmissionPolicy::new(
                    Duration::from_secs(5),
                    Some(Duration::from_secs(30)),
                ),
                ..CacheFacadeOptions::default()
            },
        );
        after_optimistic
            .store()
            .compare_and_swap(
                key(),
                CacheCondition::Absent,
                Arc::new(expired(Some(now - Duration::from_secs(1)))),
                deadline(),
            )
            .await
            .unwrap();
        assert!(matches!(
            after_optimistic
                .lookup_at(&key(), deadline(), now)
                .await
                .unwrap(),
            CacheLookup::Expired(_)
        ));
    }

    #[tokio::test]
    async fn refresh_capacity_is_bounded_and_released_when_permit_drops() {
        let store = Arc::new(MemoryCacheStore::default());
        let facade = CacheFacade::try_new_with_refresh_capacity(
            store,
            CacheFacadeOptions {
                optimistic_enabled: true,
                admission: CacheAdmissionPolicy::new(
                    Duration::from_secs(5),
                    Some(Duration::from_secs(30)),
                ),
                ..CacheFacadeOptions::default()
            },
            1,
        )
        .unwrap();
        let now = Instant::now();
        facade
            .store()
            .compare_and_swap(
                key(),
                CacheCondition::Absent,
                Arc::new(crate::ports::cache::CacheEntry {
                    response: crate::ports::cache::CachedResponse::from_canonical(&response(
                        ResponseCode::NXDomain,
                    ))
                    .unwrap(),
                    upstream: crate::ports::cache::CacheUpstreamProvenance::direct_from_validated_config_id(
                        "test-upstream",
                    )
                    .unwrap(),
                    inserted_at: now - Duration::from_secs(10),
                    expires_at: now - Duration::from_secs(1),
                    stale_until: Some(now + Duration::from_secs(10)),
                    response_class: crate::ports::cache::CacheResponseClass::NxDomain,
                    producer_revision: RuntimeRevision(1),
                    quality: crate::ports::cache::CacheQuality::Negative,
                    checksum: 1,
                    format_version: crate::ports::cache::CACHE_ENTRY_FORMAT_VERSION,
                }),
                deadline(),
            )
            .await
            .unwrap();

        let first = match facade.lookup_at(&key(), deadline(), now).await.unwrap() {
            CacheLookup::Stale { refresh, .. } => refresh,
            other => panic!("expected stale lookup, got {other:?}"),
        };
        assert!(first.is_admitted());
        assert!(first.try_consume());

        let second = match facade.lookup_at(&key(), deadline(), now).await.unwrap() {
            CacheLookup::Stale { refresh, .. } => refresh,
            other => panic!("expected stale lookup, got {other:?}"),
        };
        assert!(!second.is_admitted());
        assert!(!second.try_consume());

        drop(first);
        let third = match facade.lookup_at(&key(), deadline(), now).await.unwrap() {
            CacheLookup::Stale { refresh, .. } => refresh,
            other => panic!("expected stale lookup, got {other:?}"),
        };
        assert!(third.is_admitted());
        assert!(third.try_consume());
    }

    #[test]
    fn zero_refresh_capacity_is_rejected() {
        let error = CacheFacade::try_new_with_refresh_capacity(
            Arc::new(MemoryCacheStore::default()),
            CacheFacadeOptions::default(),
            0,
        )
        .unwrap_err();
        assert_eq!(error, CacheFacadeBuildError::ZeroRefreshCapacity);
    }

    #[test]
    fn zero_late_finalizer_capacity_is_rejected() {
        assert_eq!(
            LateCacheFinalizer::new(0).unwrap_err(),
            LateCacheFinalizerBuildError::ZeroCapacity
        );
    }

    #[tokio::test]
    async fn late_finalizer_writes_without_blocking_and_waits_on_shutdown() {
        let store = Arc::new(MemoryCacheStore::default());
        let facade = Arc::new(CacheFacade::new(store, CacheFacadeOptions::default()));
        let finalizer = LateCacheFinalizer::new(1).unwrap();
        finalizer
            .submit(
                Arc::clone(&facade),
                CacheWriteRequest {
                    key: key(),
                    condition: CacheCondition::Absent,
                    response: Arc::new(response(ResponseCode::NXDomain)),
                    upstream: crate::ports::cache::CacheUpstreamProvenance::direct_from_validated_config_id(
                        "test-upstream",
                    )
                    .unwrap(),
                    now: Instant::now(),
                    producer_revision: RuntimeRevision(7),
                    deadline: deadline(),
                },
            )
            .unwrap();
        while finalizer.active_tasks() != 0 {
            tokio::task::yield_now().await;
        }
        assert!(matches!(
            facade.lookup(&key(), deadline()).await.unwrap(),
            CacheLookup::Fresh(_)
        ));

        finalizer.shutdown().await;
        assert!(finalizer.is_shutdown());
        assert_eq!(finalizer.active_tasks(), 0);
        let error = finalizer
            .submit(
                facade,
                CacheWriteRequest {
                    key: key(),
                    condition: CacheCondition::Absent,
                    response: Arc::new(response(ResponseCode::NXDomain)),
                    upstream: crate::ports::cache::CacheUpstreamProvenance::direct_from_validated_config_id(
                        "test-upstream",
                    )
                    .unwrap(),
                    now: Instant::now(),
                    producer_revision: RuntimeRevision(8),
                    deadline: deadline(),
                },
            )
            .unwrap_err();
        assert_eq!(error, LateCacheFinalizerSubmitError::Shutdown);
    }

    #[tokio::test]
    async fn shutdown_until_cancels_registered_tasks_before_deadline() {
        let finalizer = LateCacheFinalizer::new(1).unwrap();
        finalizer
            .submit_task(async {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            })
            .unwrap();
        let summary = finalizer
            .shutdown_until(crate::dns::Deadline::new(
                Instant::now() + std::time::Duration::from_secs(1),
            ))
            .await;
        assert!(summary.completed);
        assert!(finalizer.is_shutdown());
        assert_eq!(finalizer.active_tasks(), 0);
    }

    #[tokio::test]
    async fn unavailable_store_is_a_degraded_lookup_state() {
        let store = Arc::new(MemoryCacheStore::default());
        store.shutdown(deadline()).await.unwrap();
        let facade = CacheFacade::new(store, CacheFacadeOptions::default());
        assert!(matches!(
            facade.lookup(&key(), deadline()).await.unwrap(),
            CacheLookup::StoreUnavailable
        ));
    }
}
