//! 进程级有界资源刷新记录：供规则集/Hosts 状态列与下方刷新记录日志报表共用。
//!
//! 保存在 `RuntimeCoordinator` 上，跨配置热重载不丢失，不修改统计 SQLite schema，
//! 不落盘且不保存 URL、凭据或绝对路径。

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::resolve::{ResolvedHostsResource, ResolvedRuleSet};
use crate::diagnostics::Diagnostic;
use crate::resource::{ResourceSourceKind, ResourceStaleStatus};

use super::ActiveRuntime;

/// 进程内最多保留的刷新记录条数。
pub const MAX_REFRESH_HISTORY_ENTRIES: usize = 200;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RefreshHistoryModule {
    Hosts,
    RuleSet,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshHistoryTrigger {
    Scheduled,
    Manual,
    Startup,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshHistoryStatus {
    Succeeded,
    NotModified,
    Failed,
    Fallback,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshConditionSnapshot {
    Ready,
    Stale,
    Failed,
    Unavailable,
}

#[derive(Clone, Debug)]
pub struct ResourceRefreshRecord {
    pub id: u64,
    pub module: RefreshHistoryModule,
    pub name: String,
    pub source_type: ResourceSourceKind,
    pub trigger: RefreshHistoryTrigger,
    pub status: RefreshHistoryStatus,
    pub occurred_at_ms: u64,
    pub duration_ms: u64,
    pub condition_after: RefreshConditionSnapshot,
    pub item_count: Option<u64>,
    pub diagnostic: Option<Diagnostic>,
}

#[derive(Clone, Debug)]
pub struct LastResourceRefresh {
    pub status: RefreshHistoryStatus,
    pub attempted_at_ms: u64,
    pub consecutive_failures: u32,
    pub diagnostic: Option<Diagnostic>,
}

#[derive(Clone, Debug)]
pub struct RefreshHistoryQueryResult {
    pub total_succeeded: u32,
    pub total_failed: u32,
    pub items: Vec<ResourceRefreshRecord>,
}

#[derive(Default)]
struct HistoryState {
    next_id: u64,
    entries: VecDeque<ResourceRefreshRecord>,
    latest: HashMap<(RefreshHistoryModule, String), LastResourceRefresh>,
}

/// 进程级有界资源刷新历史台账。
#[derive(Default)]
pub struct ResourceRefreshHistory {
    state: Mutex<HistoryState>,
}

impl ResourceRefreshHistory {
    pub fn new() -> Self {
        Self::default()
    }

    /// 首次启动或热重载引入新资源时补录初始加载状态；已有记录的资源不重复写入。
    pub fn seed_missing_from_runtime(&self, runtime: &ActiveRuntime) {
        let config = runtime.snapshot().config();
        let resources = runtime.snapshot().resources();
        let now_ms = unix_millis_now();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        for rule_set in &config.rule_sets {
            let (id, source_type) = match rule_set {
                ResolvedRuleSet::Const { .. } => continue,
                ResolvedRuleSet::File { id, .. } => (id, ResourceSourceKind::File),
                ResolvedRuleSet::Remote { id, .. } => (id, ResourceSourceKind::Remote),
            };
            let key = (RefreshHistoryModule::RuleSet, id.as_str().to_owned());
            if state.latest.contains_key(&key) {
                continue;
            }
            if let Some(snap) = resources.lookup(id) {
                let occurred_at_ms = system_time_millis(snap.fetched_at()).unwrap_or(now_ms);
                let condition_after = match snap.stale_status() {
                    ResourceStaleStatus::Fresh => RefreshConditionSnapshot::Ready,
                    ResourceStaleStatus::Stale => RefreshConditionSnapshot::Stale,
                };
                let (status, diagnostic) = if snap.used_fallback() {
                    (
                        RefreshHistoryStatus::Fallback,
                        Some(
                            Diagnostic::new(
                                "resource_startup",
                                "RESOURCE_STARTUP_FALLBACK",
                                "启动时拉取远程资源失败，已回退使用本地缓存副本。",
                            )
                            .with_resource(id.as_str()),
                        ),
                    )
                } else {
                    (RefreshHistoryStatus::Succeeded, None)
                };
                push_record(
                    &mut state,
                    RefreshHistoryModule::RuleSet,
                    id.as_str().to_owned(),
                    source_type,
                    RefreshHistoryTrigger::Startup,
                    status,
                    occurred_at_ms,
                    0,
                    condition_after,
                    None,
                    diagnostic,
                );
            }
        }

        for hosts in &config.hosts {
            let ResolvedHostsResource::File { id, .. } = hosts else {
                continue;
            };
            let key = (RefreshHistoryModule::Hosts, id.as_str().to_owned());
            if state.latest.contains_key(&key) {
                continue;
            }
            if let Some(snap) = resources.lookup(id) {
                let occurred_at_ms = system_time_millis(snap.fetched_at()).unwrap_or(now_ms);
                let condition_after = match snap.stale_status() {
                    ResourceStaleStatus::Fresh => RefreshConditionSnapshot::Ready,
                    ResourceStaleStatus::Stale => RefreshConditionSnapshot::Stale,
                };
                push_record(
                    &mut state,
                    RefreshHistoryModule::Hosts,
                    id.as_str().to_owned(),
                    ResourceSourceKind::File,
                    RefreshHistoryTrigger::Startup,
                    RefreshHistoryStatus::Succeeded,
                    occurred_at_ms,
                    0,
                    condition_after,
                    None,
                    None,
                );
            }
        }
    }

    /// 记录一次实际的定时或手动资源刷新尝试。
    #[allow(clippy::too_many_arguments)]
    pub fn record_attempt(
        &self,
        module: RefreshHistoryModule,
        name: String,
        source_type: ResourceSourceKind,
        trigger: RefreshHistoryTrigger,
        status: RefreshHistoryStatus,
        duration_ms: u64,
        condition_after: RefreshConditionSnapshot,
        item_count: Option<u64>,
        diagnostic: Option<Diagnostic>,
    ) {
        let occurred_at_ms = unix_millis_now();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        push_record(
            &mut state,
            module,
            name,
            source_type,
            trigger,
            status,
            occurred_at_ms,
            duration_ms,
            condition_after,
            item_count,
            diagnostic,
        );
    }

    pub fn latest(&self, module: RefreshHistoryModule, name: &str) -> Option<LastResourceRefresh> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.latest.get(&(module, name.to_owned())).cloned()
    }

    pub fn query(
        &self,
        module: RefreshHistoryModule,
        name: Option<&str>,
        failed_only: bool,
        limit: usize,
    ) -> RefreshHistoryQueryResult {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut total_succeeded = 0u32;
        let mut total_failed = 0u32;
        let mut items = Vec::new();
        let capped = limit.clamp(1, MAX_REFRESH_HISTORY_ENTRIES);

        for entry in &state.entries {
            if entry.module != module {
                continue;
            }
            if let Some(filter_name) = name
                && entry.name != filter_name
            {
                continue;
            }
            let is_failed = matches!(
                entry.status,
                RefreshHistoryStatus::Failed | RefreshHistoryStatus::Fallback
            );
            if is_failed {
                total_failed = total_failed.saturating_add(1);
            } else {
                total_succeeded = total_succeeded.saturating_add(1);
            }
            if failed_only && !is_failed {
                continue;
            }
            if items.len() < capped {
                items.push(entry.clone());
            }
        }

        RefreshHistoryQueryResult {
            total_succeeded,
            total_failed,
            items,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_record(
    state: &mut HistoryState,
    module: RefreshHistoryModule,
    name: String,
    source_type: ResourceSourceKind,
    trigger: RefreshHistoryTrigger,
    status: RefreshHistoryStatus,
    occurred_at_ms: u64,
    duration_ms: u64,
    condition_after: RefreshConditionSnapshot,
    item_count: Option<u64>,
    diagnostic: Option<Diagnostic>,
) {
    state.next_id = state.next_id.saturating_add(1);
    let id = state.next_id;

    let key = (module, name.clone());
    let prev_failures = state
        .latest
        .get(&key)
        .map_or(0, |last| last.consecutive_failures);
    let consecutive_failures = match status {
        RefreshHistoryStatus::Succeeded | RefreshHistoryStatus::NotModified => 0,
        RefreshHistoryStatus::Failed => prev_failures.saturating_add(1),
        RefreshHistoryStatus::Fallback => prev_failures.max(1),
    };
    let latest_diag = match status {
        RefreshHistoryStatus::Succeeded | RefreshHistoryStatus::NotModified => None,
        RefreshHistoryStatus::Failed | RefreshHistoryStatus::Fallback => diagnostic.clone(),
    };
    state.latest.insert(
        key,
        LastResourceRefresh {
            status,
            attempted_at_ms: occurred_at_ms,
            consecutive_failures,
            diagnostic: latest_diag,
        },
    );

    state.entries.push_front(ResourceRefreshRecord {
        id,
        module,
        name,
        source_type,
        trigger,
        status,
        occurred_at_ms,
        duration_ms,
        condition_after,
        item_count,
        diagnostic,
    });
    while state.entries.len() > MAX_REFRESH_HISTORY_ENTRIES {
        state.entries.pop_back();
    }
}

fn system_time_millis(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
}

fn unix_millis_now() -> u64 {
    system_time_millis(SystemTime::now()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_consecutive_failures_resets_on_success_and_caps_buffer() {
        let history = ResourceRefreshHistory::new();
        for _ in 0..2 {
            history.record_attempt(
                RefreshHistoryModule::RuleSet,
                "geosite".to_owned(),
                ResourceSourceKind::Remote,
                RefreshHistoryTrigger::Scheduled,
                RefreshHistoryStatus::Failed,
                5000,
                RefreshConditionSnapshot::Stale,
                None,
                Some(Diagnostic::new(
                    "resource_fetch",
                    "RESOURCE_TIMEOUT",
                    "远程拉取超时。",
                )),
            );
        }
        let latest = history
            .latest(RefreshHistoryModule::RuleSet, "geosite")
            .unwrap();
        assert_eq!(latest.status, RefreshHistoryStatus::Failed);
        assert_eq!(latest.consecutive_failures, 2);
        assert_eq!(
            latest.diagnostic.as_ref().map(|d| d.code.as_str()),
            Some("RESOURCE_TIMEOUT")
        );

        history.record_attempt(
            RefreshHistoryModule::RuleSet,
            "geosite".to_owned(),
            ResourceSourceKind::Remote,
            RefreshHistoryTrigger::Manual,
            RefreshHistoryStatus::Succeeded,
            240,
            RefreshConditionSnapshot::Ready,
            Some(1200),
            None,
        );
        let latest = history
            .latest(RefreshHistoryModule::RuleSet, "geosite")
            .unwrap();
        assert_eq!(latest.status, RefreshHistoryStatus::Succeeded);
        assert_eq!(latest.consecutive_failures, 0);
        assert!(latest.diagnostic.is_none());

        let result = history.query(RefreshHistoryModule::RuleSet, Some("geosite"), false, 10);
        assert_eq!(result.total_succeeded, 1);
        assert_eq!(result.total_failed, 2);
        assert_eq!(result.items.len(), 3);
        assert_eq!(result.items[0].status, RefreshHistoryStatus::Succeeded);

        let failed_only = history.query(RefreshHistoryModule::RuleSet, Some("geosite"), true, 10);
        assert_eq!(failed_only.items.len(), 2);

        for i in 0..250 {
            history.record_attempt(
                RefreshHistoryModule::RuleSet,
                format!("r-{i}"),
                ResourceSourceKind::File,
                RefreshHistoryTrigger::Scheduled,
                RefreshHistoryStatus::NotModified,
                2,
                RefreshConditionSnapshot::Ready,
                None,
                None,
            );
        }
        let all = history.query(RefreshHistoryModule::RuleSet, None, false, 200);
        assert_eq!(all.items.len(), MAX_REFRESH_HISTORY_ENTRIES);
    }
}
