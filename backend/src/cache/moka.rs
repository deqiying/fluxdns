//! 基于 Moka 的并发内存 `CacheStore` adapter。

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use moka::notification::RemovalCause;
use moka::policy::Expiry;
use moka::sync::Cache;
use thiserror::Error;

use super::key::{AnswerKey, covering_prefix};
use super::memory::MemoryCacheStore;
use crate::dns::{Cancellation, Deadline};
use crate::ports::cache::{
    CacheCondition, CacheInvalidation, CacheKey, CacheLoadCompletion, CacheLoadFailure,
    CacheLoadLease, CacheLoadReservation, CacheLoadWaiter, CacheRecord, CacheStore,
    CacheStoreStats, CacheVersion, CacheWriteOutcome,
};
use crate::ports::{PortError, PortErrorClass, PortFuture};

#[derive(Clone)]
pub struct MokaCacheStore {
    cache: Cache<CacheKey, CacheRecord>,
    load_store: MemoryCacheStore,
    state: Arc<Mutex<MokaState>>,
    next_version: Arc<AtomicU64>,
    snapshot_reset_generation: Arc<AtomicU64>,
    max_weight: Option<u64>,
    eviction_count: Arc<AtomicU64>,
    covering: Arc<Mutex<CoveringIndex>>,
}

/// ECS covering 条目的前缀长度索引：base → 前缀长度 → 条目数。
///
/// 每次写入一个新版本都增加计数，任何移除通知（含替换）都减少旧版本计数；不能依据 CAS 前
/// 的存在状态计数，因为 Moka 可能在读写之间淘汰旧版本。快照恢复通过同一路径重建索引。
/// 命中与否仍以 store 中的实际条目为准。
#[derive(Default)]
struct CoveringIndex(HashMap<Arc<[u8]>, BTreeMap<u8, usize>>);

impl CoveringIndex {
    fn insert(&mut self, base: &[u8], prefix: u8) {
        match self.0.get_mut(base) {
            Some(prefixes) => *prefixes.entry(prefix).or_default() += 1,
            None => {
                self.0
                    .insert(Arc::from(base), BTreeMap::from([(prefix, 1)]));
            }
        }
    }

    fn remove(&mut self, base: &[u8], prefix: u8) {
        let Some(prefixes) = self.0.get_mut(base) else {
            return;
        };
        if let Some(count) = prefixes.get_mut(&prefix) {
            *count -= 1;
            if *count == 0 {
                prefixes.remove(&prefix);
            }
        }
        if prefixes.is_empty() {
            self.0.remove(base);
        }
    }
}

#[derive(Default)]
struct MokaState {
    hits: u64,
    misses: u64,
    conflicts: u64,
    shutting_down: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum MokaCacheStoreBuildError {
    #[error("moka cache max weight must be greater than zero")]
    ZeroMaxWeight,
}

struct MokaExpiry;

impl Expiry<CacheKey, CacheRecord> for MokaExpiry {
    fn expire_after_create(
        &self,
        _key: &CacheKey,
        value: &CacheRecord,
        created_at: Instant,
    ) -> Option<Duration> {
        let end = value.entry.retention_deadline();
        Some(end.saturating_duration_since(created_at))
    }
}

fn weight(key: &CacheKey, record: &CacheRecord) -> u64 {
    (key.encoded.len() as u64)
        .saturating_add(64)
        .saturating_add(record.entry.response.wire_len() as u64)
}

fn moka_weight(key: &CacheKey, record: &CacheRecord) -> u32 {
    weight(key, record).min(u32::MAX as u64) as u32
}

/// store 可见性只取决于条目保留截止；「是否可用于应答」由 `CacheFacade` 判定。
fn is_visible(record: &CacheRecord, now: Instant) -> bool {
    now < record.entry.retention_deadline()
}

/// 条目是否仍可用于应答：未过 TTL，或仍在乐观窗口内。
///
/// 与 `is_visible` 的区别是它排除了「仅为过期诊断而保留」的条目。
fn is_answerable(record: &CacheRecord, now: Instant) -> bool {
    now < record.entry.expires_at
        || record
            .entry
            .stale_until
            .is_some_and(|stale_until| now < stale_until)
}

fn is_fresh(record: &CacheRecord, now: Instant) -> bool {
    now < record.entry.expires_at
}

fn lock<'a, T>(
    mutex: &'a Mutex<T>,
    operation: &'static str,
) -> Result<MutexGuard<'a, T>, PortError> {
    mutex
        .lock()
        .map_err(|_| PortError::new(PortErrorClass::Internal, operation))
}

fn timeout(operation: &'static str) -> PortError {
    PortError::new(PortErrorClass::Timeout, operation)
}

fn unavailable(operation: &'static str) -> PortError {
    PortError::new(PortErrorClass::Unavailable, operation)
}

impl Default for MokaCacheStore {
    fn default() -> Self {
        Self::new()
    }
}

/// 管理面手动内存分析使用的 DNS 缓存细分快照（不触发缓存维护或回收）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct CacheMemoryDetails {
    pub(crate) entries: u64,
    pub(crate) fresh_entries: u64,
    pub(crate) stale_entries: u64,
    pub(crate) expired_retained_entries: u64,
    pub(crate) weighted_size: u64,
    pub(crate) max_weight: Option<u64>,
    pub(crate) estimated_bytes: u64,
    pub(crate) hits: u64,
    pub(crate) misses: u64,
    pub(crate) evictions: u64,
    pub(crate) covering_index_keys: u64,
}

impl MokaCacheStore {
    /// 创建不设置容量上限的 Moka store。
    pub fn new() -> Self {
        Self::with_limit(None)
    }

    /// 创建带总计费权重上限的 Moka store。
    pub fn with_max_weight(max_weight: u64) -> Result<Self, MokaCacheStoreBuildError> {
        if max_weight == 0 {
            return Err(MokaCacheStoreBuildError::ZeroMaxWeight);
        }
        Ok(Self::with_limit(Some(max_weight)))
    }

    pub const fn max_weight(&self) -> Option<u64> {
        self.max_weight
    }

    /// 诊断只读近似计数，不运行维护任务或改变缓存可见性。
    pub(crate) fn memory_counts(&self) -> (u64, u64, Option<u64>) {
        (
            self.cache.entry_count(),
            self.cache.weighted_size(),
            self.max_weight,
        )
    }

    /// 手动分析快照使用的有界只读扫描：按生命周期细分条目并估算已知载荷字节，不运行缓存维护。
    pub(crate) fn memory_details(&self, deadline: Instant) -> Option<CacheMemoryDetails> {
        let now = Instant::now();
        let mut fresh_entries = 0_u64;
        let mut stale_entries = 0_u64;
        let mut expired_retained_entries = 0_u64;
        let mut estimated_bytes = 0_u64;
        let entry_struct_bytes = (std::mem::size_of::<CacheKey>()
            + std::mem::size_of::<crate::ports::cache::CacheEntry>()
            + std::mem::size_of::<CacheRecord>()
            + 32) as u64;

        for (index, (key, record)) in self.cache.iter().enumerate() {
            if index % 256 == 0 && Instant::now() >= deadline {
                return None;
            }
            if !is_visible(&record, now) {
                continue;
            }
            if is_fresh(&record, now) {
                fresh_entries = fresh_entries.saturating_add(1);
            } else if is_answerable(&record, now) {
                stale_entries = stale_entries.saturating_add(1);
            } else {
                expired_retained_entries = expired_retained_entries.saturating_add(1);
            }
            let key_bytes = (key.encoded.len() as u64).saturating_add(16);
            let payload_bytes = record.entry.response.estimated_heap_bytes();
            estimated_bytes = estimated_bytes
                .saturating_add(entry_struct_bytes)
                .saturating_add(key_bytes)
                .saturating_add(payload_bytes);
        }

        let (covering_index_keys, covering_bytes) = {
            let covering = self.covering.try_lock().ok()?;
            let mut bytes = 0_u64;
            for (base, prefixes) in &covering.0 {
                bytes = bytes
                    .saturating_add(base.len() as u64)
                    .saturating_add(16)
                    .saturating_add((prefixes.len() as u64).saturating_mul(24));
            }
            (covering.0.len() as u64, bytes)
        };
        estimated_bytes = estimated_bytes.saturating_add(covering_bytes);

        let (hits, misses) = {
            let state = self.state.try_lock().ok()?;
            (state.hits, state.misses)
        };

        Some(CacheMemoryDetails {
            entries: fresh_entries
                .saturating_add(stale_entries)
                .saturating_add(expired_retained_entries),
            fresh_entries,
            stale_entries,
            expired_retained_entries,
            weighted_size: self.cache.weighted_size(),
            max_weight: self.max_weight,
            estimated_bytes,
            hits,
            misses,
            evictions: self.eviction_count.load(Ordering::Relaxed),
            covering_index_keys,
        })
    }

    fn with_limit(max_weight: Option<u64>) -> Self {
        let eviction_count = Arc::new(AtomicU64::new(0));
        let eviction_count_for_listener = Arc::clone(&eviction_count);
        let covering = Arc::new(Mutex::new(CoveringIndex::default()));
        let covering_for_listener = Arc::clone(&covering);
        let mut builder = Cache::builder()
            .weigher(moka_weight)
            .expire_after(MokaExpiry)
            .eviction_listener(move |key: Arc<CacheKey>, _value, cause| {
                if cause == RemovalCause::Size {
                    eviction_count_for_listener.fetch_add(1, Ordering::Relaxed);
                }
                if let Some((base, prefix)) = covering_prefix(&key) {
                    covering_for_listener
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(base, prefix);
                }
            });
        if let Some(max_weight) = max_weight {
            builder = builder.max_capacity(max_weight);
        }
        Self {
            cache: builder.build(),
            load_store: MemoryCacheStore::default(),
            state: Arc::new(Mutex::new(MokaState::default())),
            next_version: Arc::new(AtomicU64::new(0)),
            snapshot_reset_generation: Arc::new(AtomicU64::new(0)),
            max_weight,
            eviction_count,
            covering,
        }
    }

    /// 返回答案 key 下已存在 covering 条目的前缀长度（升序），供 lookup 只探测这些长度。
    pub(crate) fn covering_prefixes(&self, key: &AnswerKey) -> Vec<u8> {
        self.covering
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .get(key.base())
            .map(|prefixes| prefixes.keys().copied().collect())
            .unwrap_or_default()
    }

    /// 刷新成功后清除被新 scope 覆盖的旧版本；与写入共用锁，不删除刷新期间的新结果。
    /// 新条目被淘汰或再次替换时不清理，避免失去唯一仍可用的答案。
    pub(crate) fn invalidate_covered(
        &self,
        key: &CacheKey,
        version: CacheVersion,
        before_refresh: u64,
    ) -> Result<(), PortError> {
        let state = lock(&self.state, "moka_cache.invalidate_covered")?;
        if state.shutting_down {
            return Err(unavailable("moka_cache.invalidate_covered"));
        }
        if !self
            .get_record(key)
            .is_some_and(|record| record.version == version)
        {
            return Ok(());
        }
        let keys: Vec<_> = self
            .cache
            .iter()
            .filter_map(|(old, record)| {
                (record.version.0 <= before_refresh && super::key::covers(key, &old)).then_some(old)
            })
            .collect();
        for old in &keys {
            self.cache.invalidate(old.as_ref());
        }
        if !keys.is_empty() {
            self.next_version.fetch_add(1, Ordering::AcqRel);
            self.snapshot_reset_generation
                .fetch_add(1, Ordering::AcqRel);
        }
        self.cache.run_pending_tasks();
        Ok(())
    }

    fn get_record(&self, key: &CacheKey) -> Option<CacheRecord> {
        self.cache.run_pending_tasks();
        self.cache.get(key)
    }

    fn visible_record(&self, key: &CacheKey, now: Instant) -> Option<CacheRecord> {
        let record = self.get_record(key)?;
        if is_visible(&record, now) {
            Some(record)
        } else {
            self.cache.invalidate(key);
            self.cache.run_pending_tasks();
            None
        }
    }

    async fn delegate<F, T>(future: F) -> Result<T, PortError>
    where
        F: Future<Output = Result<T, PortError>>,
    {
        future.await
    }

    /// 分批遍历当前可见记录，供进程级快照 owner 在查询锁之外编码。
    ///
    /// Moka 的迭代器是弱一致视图；并发更新允许本轮少量遗漏，但不会阻塞 DNS 查询。
    pub(crate) fn visit_snapshot_batches<E>(
        &self,
        batch_size: usize,
        deadline: Deadline,
        mut visit: impl FnMut(Vec<(CacheKey, CacheRecord)>) -> Result<(), E>,
    ) -> Result<u64, SnapshotVisitError<E>> {
        if batch_size == 0 {
            return Err(SnapshotVisitError::ZeroBatchSize);
        }
        {
            let state = lock(&self.state, "moka_cache.snapshot")
                .map_err(|_| SnapshotVisitError::Unavailable)?;
            if state.shutting_down {
                return Err(SnapshotVisitError::Unavailable);
            }
        }

        self.cache.run_pending_tasks();
        let now = Instant::now();
        let mut visited = 0_u64;
        let mut batch = Vec::with_capacity(batch_size);
        for (key, record) in self.cache.iter() {
            if deadline.is_expired(Instant::now()) {
                return Err(SnapshotVisitError::Timeout);
            }
            if !is_visible(&record, now) {
                continue;
            }
            batch.push((key.as_ref().clone(), record));
            visited = visited.saturating_add(1);
            if batch.len() == batch_size {
                visit(std::mem::take(&mut batch)).map_err(SnapshotVisitError::Visitor)?;
                batch = Vec::with_capacity(batch_size);
            }
        }
        if !batch.is_empty() {
            visit(batch).map_err(SnapshotVisitError::Visitor)?;
        }
        Ok(visited)
    }

    /// 返回影响完整快照内容的单调代际；owner 仅用它跳过确定无变化的周期。
    pub(crate) fn snapshot_generation(&self) -> u64 {
        self.next_version.load(Ordering::Acquire)
    }

    /// 返回显式失效代际；快照发布必须核对它，避免 clear 后旧文件复活。
    pub(crate) fn snapshot_reset_generation(&self) -> u64 {
        self.snapshot_reset_generation.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
pub(crate) enum SnapshotVisitError<E> {
    ZeroBatchSize,
    Timeout,
    Unavailable,
    Visitor(E),
}

impl fmt::Debug for MokaCacheStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let stats = self.stats();
        formatter
            .debug_struct("MokaCacheStore")
            .field("entries", &stats.entries)
            .field("weighted_size", &stats.weighted_size)
            .field("hits", &stats.hits)
            .field("misses", &stats.misses)
            .field("conflicts", &stats.conflicts)
            .field("evictions", &stats.evictions)
            .finish()
    }
}

impl CacheStore for MokaCacheStore {
    fn get<'a>(
        &'a self,
        key: &'a CacheKey,
        deadline: Deadline,
    ) -> PortFuture<'a, Result<Option<CacheRecord>, PortError>> {
        Box::pin(async move {
            if deadline.is_expired(Instant::now()) {
                return Err(timeout("moka_cache.get"));
            }
            let now = Instant::now();
            let record = self.visible_record(key, now);
            let mut state = lock(&self.state, "moka_cache.get")?;
            if state.shutting_down {
                return Err(unavailable("moka_cache.get"));
            }
            // 仅为过期诊断保留的条目不算命中，避免污染缓存命中统计。
            if record
                .as_ref()
                .is_some_and(|record| is_answerable(record, now))
            {
                state.hits = state.hits.saturating_add(1);
            } else {
                state.misses = state.misses.saturating_add(1);
            }
            Ok(record)
        })
    }

    fn compare_and_swap<'a>(
        &'a self,
        key: CacheKey,
        condition: CacheCondition,
        entry: Arc<crate::ports::cache::CacheEntry>,
        deadline: Deadline,
    ) -> PortFuture<'a, Result<CacheWriteOutcome, PortError>> {
        Box::pin(async move {
            if deadline.is_expired(Instant::now()) {
                return Err(timeout("moka_cache.compare_and_swap"));
            }
            let mut state = lock(&self.state, "moka_cache.compare_and_swap")?;
            if state.shutting_down {
                return Err(unavailable("moka_cache.compare_and_swap"));
            }
            let now = Instant::now();
            let current_record = self.visible_record(&key, now);
            let current = current_record.as_ref().map(|record| record.version);
            let condition_matches = match condition {
                CacheCondition::Absent => current.is_none(),
                CacheCondition::Version(expected) => current == Some(expected),
            };
            if !condition_matches {
                state.conflicts = state.conflicts.saturating_add(1);
                return Ok(CacheWriteOutcome::Conflict(current));
            }
            if current_record
                .as_ref()
                .is_some_and(|record| record.entry.quality > entry.quality && is_fresh(record, now))
            {
                return Ok(CacheWriteOutcome::RejectedQuality);
            }
            let candidate = CacheRecord {
                version: CacheVersion(0),
                entry: Arc::clone(&entry),
            };
            if self
                .max_weight
                .is_some_and(|limit| weight(&key, &candidate) > limit)
            {
                return Err(PortError::new(
                    PortErrorClass::ResourceExhausted,
                    "moka_cache.compare_and_swap",
                ));
            }
            let version = CacheVersion(self.next_version.fetch_add(1, Ordering::AcqRel) + 1);
            let outcome = if current.is_some() {
                CacheWriteOutcome::Replaced(version)
            } else {
                CacheWriteOutcome::Inserted(version)
            };
            // 先为新版本计数，再交给 Moka；替换/淘汰回调只扣除各自旧版本的计数。
            if let Some((base, prefix)) = covering_prefix(&key) {
                self.covering
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(base, prefix);
            }
            self.cache.insert(key, CacheRecord { version, entry });
            self.cache.run_pending_tasks();
            Ok(outcome)
        })
    }

    fn reserve_load<'a>(
        &'a self,
        key: CacheKey,
        deadline: Deadline,
    ) -> PortFuture<'a, Result<CacheLoadReservation, PortError>> {
        Box::pin(async move { Self::delegate(self.load_store.reserve_load(key, deadline)).await })
    }

    fn publish_load<'a>(
        &'a self,
        lease: CacheLoadLease,
        completion: CacheLoadCompletion,
        deadline: Deadline,
    ) -> PortFuture<'a, Result<(), PortError>> {
        Box::pin(async move {
            Self::delegate(self.load_store.publish_load(lease, completion, deadline)).await
        })
    }

    fn abandon_load<'a>(
        &'a self,
        lease: CacheLoadLease,
        failure: CacheLoadFailure,
        deadline: Deadline,
    ) -> PortFuture<'a, Result<(), PortError>> {
        Box::pin(async move {
            Self::delegate(self.load_store.abandon_load(lease, failure, deadline)).await
        })
    }

    fn wait_load<'a>(
        &'a self,
        waiter: CacheLoadWaiter,
        deadline: Deadline,
        waiter_cancellation: &'a Cancellation,
    ) -> PortFuture<'a, Result<CacheLoadCompletion, PortError>> {
        Box::pin(async move {
            Self::delegate(
                self.load_store
                    .wait_load(waiter, deadline, waiter_cancellation),
            )
            .await
        })
    }

    fn invalidate(
        &self,
        scope: CacheInvalidation,
        deadline: Deadline,
    ) -> PortFuture<'_, Result<u64, PortError>> {
        Box::pin(async move {
            if deadline.is_expired(Instant::now()) {
                return Err(timeout("moka_cache.invalidate"));
            }
            let state = lock(&self.state, "moka_cache.invalidate")?;
            if state.shutting_down {
                return Err(unavailable("moka_cache.invalidate"));
            }
            self.cache.run_pending_tasks();
            let keys = self
                .cache
                .iter()
                .filter_map(|(key, record)| {
                    scope.matches(&key, record.entry.as_ref()).then_some(key)
                })
                .collect::<Vec<_>>();
            for key in &keys {
                self.cache.invalidate(key.as_ref());
            }
            if !keys.is_empty() {
                self.next_version.fetch_add(1, Ordering::AcqRel);
                self.snapshot_reset_generation
                    .fetch_add(1, Ordering::AcqRel);
            }
            self.cache.run_pending_tasks();
            Ok(keys.len() as u64)
        })
    }

    fn stats(&self) -> CacheStoreStats {
        self.cache.run_pending_tasks();
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        CacheStoreStats {
            entries: self.cache.entry_count(),
            weighted_size: self.cache.weighted_size(),
            hits: state.hits,
            misses: state.misses,
            conflicts: state.conflicts,
            evictions: self.eviction_count.load(Ordering::Relaxed),
        }
    }

    fn shutdown(&self, _deadline: Deadline) -> PortFuture<'_, Result<(), PortError>> {
        Box::pin(async move {
            {
                let mut state = lock(&self.state, "moka_cache.shutdown")?;
                state.shutting_down = true;
            }
            self.cache.invalidate_all();
            self.cache.run_pending_tasks();
            self.load_store
                .shutdown(Deadline::new(Instant::now()))
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;
    use std::sync::Arc;
    use std::time::Duration;

    use hickory_proto::op::{Message, MessageType, OpCode, Query, ResponseCode};
    use hickory_proto::rr::{Name, RecordType};

    use super::*;
    use crate::dns::{CanonicalQuery, CanonicalResponse, DnsMessageId, RuntimeRevision};
    use crate::ports::cache::{CacheEntry, CacheNamespace, CacheQuality, CacheResponseClass};

    fn key(value: &[u8]) -> CacheKey {
        CacheKey {
            namespace: CacheNamespace::Global,
            encoded: Arc::from(value),
            format_version: 1,
        }
    }

    fn entry(
        expires_in: Duration,
        stale_for: Option<Duration>,
        quality: CacheQuality,
    ) -> CacheEntry {
        let now = Instant::now();
        let name = Name::from_str("example.com.").expect("test name is valid");
        let question = Query::query(name, RecordType::A);
        let mut query_message = Message::new(1, MessageType::Query, OpCode::Query);
        query_message.add_query(question.clone());
        let query = CanonicalQuery::from_message(query_message).expect("test query is valid");
        let mut response_message = Message::new(2, MessageType::Response, OpCode::Query);
        response_message.metadata.response_code = ResponseCode::NoError;
        response_message.add_query(question);
        let response =
            CanonicalResponse::from_message(response_message, &query, DnsMessageId::new(2))
                .expect("test response is valid");
        CacheEntry {
            response: crate::ports::cache::CachedResponse::from_canonical(&response)
                .expect("test response encodes"),
            upstream:
                crate::ports::cache::CacheUpstreamProvenance::direct_from_validated_config_id(
                    "test-upstream",
                )
                .unwrap(),
            inserted_at: now,
            expires_at: now + expires_in,
            stale_until: stale_for.map(|duration| now + expires_in + duration),
            response_class: CacheResponseClass::NoError,
            producer_revision: RuntimeRevision(1),
            quality,
            checksum: 1,
            format_version: crate::ports::cache::CACHE_ENTRY_FORMAT_VERSION,
        }
    }

    fn deadline() -> Deadline {
        Deadline::new(Instant::now() + Duration::from_secs(2))
    }

    /// 乐观窗口内保持可见；窗口结束后仍按保留期可见，供 Facade 记为「条目已过期」。
    #[tokio::test]
    async fn keeps_fresh_stale_and_expired_entries_visible_until_retention_ends() {
        let store = MokaCacheStore::with_max_weight(4096).expect("weight is valid");
        let cache_key = key(b"fresh-stale");
        let result = store
            .compare_and_swap(
                cache_key.clone(),
                CacheCondition::Absent,
                Arc::new(entry(
                    Duration::from_millis(10),
                    Some(Duration::from_millis(80)),
                    CacheQuality::Complete,
                )),
                deadline(),
            )
            .await
            .expect("insert succeeds");
        assert!(matches!(result, CacheWriteOutcome::Inserted(_)));
        assert!(store.get(&cache_key, deadline()).await.unwrap().is_some());
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(store.get(&cache_key, deadline()).await.unwrap().is_some());
        // 已越过乐观窗口，但仍在过期保留期内：store 仍返回条目，只是不再算命中。
        tokio::time::sleep(Duration::from_millis(90)).await;
        assert!(store.get(&cache_key, deadline()).await.unwrap().is_some());
        assert_eq!(store.stats().misses, 1);
    }

    #[tokio::test]
    async fn quality_cas_and_capacity_match_cache_store_contract() {
        let store = MokaCacheStore::with_max_weight(100).expect("weight is valid");
        let cache_key = key(b"quality");
        let inserted = store
            .compare_and_swap(
                cache_key.clone(),
                CacheCondition::Absent,
                Arc::new(entry(Duration::from_secs(60), None, CacheQuality::Complete)),
                deadline(),
            )
            .await
            .unwrap();
        let version = match inserted {
            CacheWriteOutcome::Inserted(version) => version,
            other => panic!("unexpected outcome: {other:?}"),
        };
        let rejected = store
            .compare_and_swap(
                cache_key.clone(),
                CacheCondition::Version(version),
                Arc::new(entry(Duration::from_secs(60), None, CacheQuality::Negative)),
                deadline(),
            )
            .await
            .unwrap();
        assert_eq!(rejected, CacheWriteOutcome::RejectedQuality);
        let oversized = store
            .compare_and_swap(
                key(&[b'x'; 128]),
                CacheCondition::Absent,
                Arc::new(entry(Duration::from_secs(60), None, CacheQuality::Complete)),
                deadline(),
            )
            .await;
        assert!(matches!(oversized, Err(error) if error.class().as_str() == "resource_exhausted"));
    }

    #[tokio::test]
    async fn shutdown_rejects_cache_operations_and_releases_loads() {
        let store = MokaCacheStore::default();
        store.shutdown(deadline()).await.unwrap();
        let error = store
            .get(&key(b"after-shutdown"), deadline())
            .await
            .unwrap_err();
        assert_eq!(error.class().as_str(), "unavailable");
        let error = store
            .reserve_load(key(b"after-shutdown"), deadline())
            .await
            .unwrap_err();
        assert_eq!(error.class().as_str(), "unavailable");
    }

    #[tokio::test]
    async fn memory_details_classifies_fresh_stale_and_expired_entries() {
        let store = MokaCacheStore::with_max_weight(16 * 1024).expect("weight is valid");
        store
            .compare_and_swap(
                key(b"fresh-key"),
                CacheCondition::Absent,
                Arc::new(entry(Duration::from_secs(60), None, CacheQuality::Complete)),
                deadline(),
            )
            .await
            .unwrap();
        store
            .compare_and_swap(
                key(b"stale-key"),
                CacheCondition::Absent,
                Arc::new(entry(
                    Duration::from_millis(5),
                    Some(Duration::from_secs(60)),
                    CacheQuality::Complete,
                )),
                deadline(),
            )
            .await
            .unwrap();
        store
            .compare_and_swap(
                key(b"expired-key"),
                CacheCondition::Absent,
                Arc::new(entry(
                    Duration::from_millis(5),
                    Some(Duration::from_millis(5)),
                    CacheQuality::Complete,
                )),
                deadline(),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        let details = store
            .memory_details(Instant::now() + Duration::from_secs(2))
            .expect("scan completes before deadline");
        assert_eq!(details.fresh_entries, 1);
        assert_eq!(details.stale_entries, 1);
        assert_eq!(details.expired_retained_entries, 1);
        assert!(details.estimated_bytes > 0);
        assert_eq!(details.entries, 3);
    }
}
