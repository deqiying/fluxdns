//! 从进程级真实 owner 读取计数，不维护影子统计或触发存储维护。

use std::sync::Arc;

use crate::resolution::ResolutionPipelineMetrics;
use crate::storage::{DetailShardStore, SqliteStorageBackend, StatsPersistenceWorker};

use super::allocator::read_sqlite_memory_stats;
use super::contract::{
    MemoryCounter, MemoryCounterKind, MemoryModule, MemoryModuleId, MemoryProbeState,
};

pub(crate) struct MemoryRuntimeSources {
    stats: Arc<StatsPersistenceWorker>,
    resolution: Arc<ResolutionPipelineMetrics>,
    detail: Arc<DetailShardStore>,
    sqlite: Option<Arc<SqliteStorageBackend>>,
}

impl MemoryRuntimeSources {
    /// 保留生产 owner，队列自身仅由 metrics 内的弱引用探测。
    pub(crate) fn new(
        stats: Arc<StatsPersistenceWorker>,
        resolution: Arc<ResolutionPipelineMetrics>,
        detail: Arc<DetailShardStore>,
        sqlite: Option<Arc<SqliteStorageBackend>>,
    ) -> Self {
        Self {
            stats,
            resolution,
            detail,
            sqlite,
        }
    }

    /// 锁竞争时整组标忙且省略计数；SQLite 字节来自 libsqlite3 实测而非文件大小。
    pub(crate) fn modules(&self) -> Vec<MemoryModule> {
        let mut statistics = module(MemoryModuleId::StatisticsQueues);
        match (
            self.stats.try_memory_counts(),
            self.stats.try_committed_batch_count(),
            self.resolution.try_memory_counts(),
        ) {
            (Some((active, batches, events)), Some(committed), Some(queues)) => {
                statistics.counters = vec![
                    counter("active_events", active, MemoryCounterKind::Count),
                    counter("pending_batches", batches, MemoryCounterKind::Count),
                    counter("pending_events", events, MemoryCounterKind::Count),
                    counter("committed_batches", committed, MemoryCounterKind::Count),
                ];
                for (key, value) in [
                    ("ingress_queue", queues.ingress),
                    ("cache_commit_queue", queues.cache),
                    ("detail_projection_queue", queues.detail),
                ] {
                    if let Some(value) = value {
                        statistics
                            .counters
                            .push(counter(key, value, MemoryCounterKind::Count));
                    }
                }
                statistics.state = MemoryProbeState::Available;
            }
            _ => statistics.state = MemoryProbeState::Busy,
        }
        let mut sqlite = module(MemoryModuleId::Sqlite);
        if let Some(stats) = read_sqlite_memory_stats() {
            sqlite.estimated_bytes = Some(stats.used_bytes.into());
            sqlite.estimate_version = Some("sqlite3-memory-v1".to_owned());
            sqlite.counters.push(counter(
                "sqlite_memory_used",
                stats.used_bytes,
                MemoryCounterKind::MeasuredBytes,
            ));
            sqlite.counters.push(counter(
                "sqlite_memory_highwater",
                stats.highwater_bytes,
                MemoryCounterKind::MeasuredBytes,
            ));
        }
        if let Some(backend) = &self.sqlite {
            let (connections, idle) = backend.pool_counts();
            sqlite.counters.push(counter(
                "stats_pool_connections",
                connections,
                MemoryCounterKind::Count,
            ));
            sqlite
                .counters
                .push(counter("stats_pool_idle", idle, MemoryCounterKind::Count));
        }
        let (active, budget) = self.detail.memory_lease_counts();
        sqlite
            .counters
            .push(counter("active_leases", active, MemoryCounterKind::Count));
        sqlite
            .counters
            .push(counter("lease_budget", budget, MemoryCounterKind::Count));
        sqlite.counters.push(counter(
            "cached_detail_writer",
            u64::from(self.detail.has_cached_writer()),
            MemoryCounterKind::Count,
        ));
        sqlite.state = MemoryProbeState::Available;
        vec![statistics, sqlite]
    }
}

fn module(id: MemoryModuleId) -> MemoryModule {
    MemoryModule {
        id,
        state: MemoryProbeState::NotCollected,
        estimated_bytes: None,
        estimate_version: None,
        counters: Vec::new(),
        rules: Vec::new(),
    }
}

fn counter(key: &str, value: u64, kind: MemoryCounterKind) -> MemoryCounter {
    MemoryCounter {
        key: key.to_owned(),
        value: value.into(),
        kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::InMemoryStorageBackend;

    #[test]
    fn owner_counts_do_not_fabricate_bytes_or_disabled_queues() {
        let root =
            std::env::temp_dir().join(format!("fluxdns-memory-probe-{}", std::process::id()));
        let sources = MemoryRuntimeSources::new(
            Arc::new(StatsPersistenceWorker::new(Arc::new(
                InMemoryStorageBackend::new(),
            ))),
            Arc::new(ResolutionPipelineMetrics::default()),
            Arc::new(DetailShardStore::new(root.clone(), Vec::new(), 3).unwrap()),
            None,
        );
        let modules = sources.modules();
        assert_eq!(modules.len(), 2);
        assert!(modules[0].estimated_bytes.is_none());
        assert!(modules[0].estimate_version.is_none());
        assert!(modules[0].rules.is_empty());
        assert!(matches!(modules[0].state, MemoryProbeState::Available));
        assert_eq!(modules[0].counters.len(), 4);
        assert!(
            modules[0]
                .counters
                .iter()
                .all(|c| matches!(c.kind, MemoryCounterKind::Count))
        );
        assert!(modules[1].estimated_bytes.is_some());
        assert_eq!(
            modules[1].estimate_version.as_deref(),
            Some("sqlite3-memory-v1")
        );
        assert!(modules[1].rules.is_empty());
        assert!(matches!(modules[1].state, MemoryProbeState::Available));
        assert!(
            modules[1]
                .counters
                .iter()
                .any(|c| c.key == "lease_budget" && c.value.as_u64() == 3)
        );
        assert!(!root.exists(), "采集不得创建详情目录");
    }
}
