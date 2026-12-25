//! 解析详情 UTC 日分片的轻量级 ETL 预聚合与历史分片后台回填。

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sqlx::{Row, Sqlite, SqlitePool};

use crate::dns::{Cancellation, Deadline};
use crate::ports::{PortError, PortErrorClass};

use super::detail_shards::DetailShardStore;
use super::resolve_log::ResolveDetailRecord;
use super::statistics::day_utc;

pub(super) const DETAIL_ROLLUP_VERSION: i64 = 1;
pub(super) const FIVE_MINUTES_MS: i64 = 300_000;
pub(super) const ONE_HOUR_MS: i64 = 3_600_000;

const BACKFILL_CHUNK_SIZE: i64 = 2_000;
const BACKFILL_IDLE_POLL_INTERVAL: Duration = Duration::from_secs(60);
const BACKFILL_INITIAL_DELAY: Duration = Duration::from_secs(2);
const BACKFILL_CHUNK_YIELD: Duration = Duration::from_millis(50);
const BACKFILL_CHUNK_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct ClientRollupVal {
    cnt: i64,
    cache_cnt: i64,
    sum_resp_us: i64,
    has_udp: i64,
    has_tcp: i64,
    has_doh: i64,
}

struct DomainRollupVal {
    cnt: i64,
    up_cnt: i64,
    err_cnt: i64,
    sum_resp_us: i64,
    sample_qtype: i64,
    sample_err_rcode: Option<i64>,
}

/// 单批或单块明细在内存中的预折叠增量，与 SQLite 事务解耦，供实时批写与历史回填共用。
#[derive(Default)]
pub(super) struct RollupDelta {
    /// `bucket_5m_ms -> [cache_cnt, opt_cnt, up_cnt, hosts_cnt, other_cnt]`
    timeline_5m: HashMap<i64, [i64; 5]>,
    /// `(hour_ms, source, cache_status, transport) -> (cnt, sum_resp_us)`
    summary: HashMap<(i64, String, String, String), (i64, i64)>,
    /// `(hour_ms, kind, dim_key) -> (cnt, ok_cnt, sum_us)`
    dims: HashMap<(i64, &'static str, String), (i64, i64, i64)>,
    /// `(hour_ms, matched_client_id, client_ip) -> ClientRollupVal`
    clients: HashMap<(i64, String, String), ClientRollupVal>,
    /// `(hour_ms, canonical_qname) -> DomainRollupVal`
    domains: HashMap<(i64, String), DomainRollupVal>,
}

impl RollupDelta {
    /// 将一条规范化的解析明细累加到 5 张预聚合增量表中。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_row(
        &mut self,
        event_time_utc_millis: i64,
        source: &str,
        cache_status: &str,
        transport: &str,
        rcode: i64,
        qtype: i64,
        upstream_used_id: Option<&str>,
        failed: bool,
        resp_us: i64,
        upstream_us: i64,
        matched_client_id: Option<&str>,
        client_ip: Option<&str>,
        canonical_qname: &str,
    ) {
        let ts = event_time_utc_millis.max(0);
        let bucket_5m = (ts / FIVE_MINUTES_MS) * FIVE_MINUTES_MS;
        let hour_ms = (ts / ONE_HOUR_MS) * ONE_HOUR_MS;
        let resp_us = resp_us.max(0);
        let upstream_us = upstream_us.max(0);

        // 1. 5 分钟时段分布
        let t = self.timeline_5m.entry(bucket_5m).or_insert([0; 5]);
        if source == "cache" && cache_status == "stale" {
            t[1] = t[1].saturating_add(1);
        } else if source == "cache" {
            t[0] = t[0].saturating_add(1);
        } else if source == "upstream" {
            t[2] = t[2].saturating_add(1);
        } else if source == "hosts" {
            t[3] = t[3].saturating_add(1);
        } else {
            t[4] = t[4].saturating_add(1);
        }

        // 2. 来源 + 协议 + 客户端耗时汇总
        let summary_entry = self
            .summary
            .entry((
                hour_ms,
                source.to_owned(),
                cache_status.to_owned(),
                transport.to_owned(),
            ))
            .or_insert((0, 0));
        summary_entry.0 = summary_entry.0.saturating_add(1);
        summary_entry.1 = summary_entry.1.saturating_add(resp_us);

        // 3. RCODE / QTYPE / 上游维度
        let rcode_entry = self
            .dims
            .entry((hour_ms, "rcode", rcode.clamp(0, 15).to_string()))
            .or_insert((0, 0, 0));
        rcode_entry.0 = rcode_entry.0.saturating_add(1);

        let qtype_entry = self
            .dims
            .entry((hour_ms, "qtype", qtype.clamp(0, 65535).to_string()))
            .or_insert((0, 0, 0));
        qtype_entry.0 = qtype_entry.0.saturating_add(1);

        if source == "upstream"
            && let Some(up_name) = upstream_used_id.filter(|v| !v.is_empty())
        {
            let up_entry = self
                .dims
                .entry((hour_ms, "upstream", up_name.to_owned()))
                .or_insert((0, 0, 0));
            up_entry.0 = up_entry.0.saturating_add(1);
            if !failed {
                up_entry.1 = up_entry.1.saturating_add(1);
            }
            up_entry.2 = up_entry.2.saturating_add(upstream_us);
        }

        // 4. 客户端维度
        let mcid = matched_client_id.unwrap_or("").to_owned();
        let cip = client_ip.unwrap_or("").to_owned();
        let client_entry = self.clients.entry((hour_ms, mcid, cip)).or_default();
        client_entry.cnt = client_entry.cnt.saturating_add(1);
        if source == "cache" {
            client_entry.cache_cnt = client_entry.cache_cnt.saturating_add(1);
        }
        client_entry.sum_resp_us = client_entry.sum_resp_us.saturating_add(resp_us);
        match transport {
            "udp" => client_entry.has_udp = 1,
            "tcp" => client_entry.has_tcp = 1,
            "doh" => client_entry.has_doh = 1,
            _ => {}
        }

        // 5. 域名维度
        if !canonical_qname.is_empty() {
            let is_err = rcode != 0 || failed;
            let err_rc = (rcode != 0).then(|| rcode.clamp(0, 15));
            let qt = qtype.clamp(0, 65535);
            self.domains
                .entry((hour_ms, canonical_qname.to_owned()))
                .and_modify(|entry| {
                    entry.cnt = entry.cnt.saturating_add(1);
                    if source == "upstream" {
                        entry.up_cnt = entry.up_cnt.saturating_add(1);
                    }
                    if is_err {
                        entry.err_cnt = entry.err_cnt.saturating_add(1);
                    }
                    entry.sum_resp_us = entry.sum_resp_us.saturating_add(resp_us);
                    entry.sample_qtype = entry.sample_qtype.min(qt);
                    if let Some(rc) = err_rc {
                        entry.sample_err_rcode =
                            Some(entry.sample_err_rcode.map_or(rc, |prev| prev.max(rc)));
                    }
                })
                .or_insert(DomainRollupVal {
                    cnt: 1,
                    up_cnt: i64::from(source == "upstream"),
                    err_cnt: i64::from(is_err),
                    sum_resp_us: resp_us,
                    sample_qtype: qt,
                    sample_err_rcode: err_rc,
                });
        }
    }

    pub(super) fn add_record(&mut self, record: &ResolveDetailRecord) -> Result<(), PortError> {
        let occurred_ms = system_time_utc_millis(record.occurred_at())?;
        let source = match record.source() {
            crate::ports::storage::StatsSource::Cache => "cache",
            crate::ports::storage::StatsSource::Hosts => "hosts",
            crate::ports::storage::StatsSource::RuleSet => "rule_set",
            crate::ports::storage::StatsSource::Upstream => "upstream",
        };
        let cache_status = match record.cache_status() {
            crate::ports::telemetry::CacheStatus::Disabled => "disabled",
            crate::ports::telemetry::CacheStatus::Miss => "miss",
            crate::ports::telemetry::CacheStatus::Fresh => "fresh",
            crate::ports::telemetry::CacheStatus::Stale => "stale",
            crate::ports::telemetry::CacheStatus::Expired => "expired",
            crate::ports::telemetry::CacheStatus::StoreUnavailable => "store_unavailable",
            crate::ports::telemetry::CacheStatus::WriteRejected => "write_rejected",
        };
        let transport = match record.transport() {
            crate::dns::TransportClass::Datagram => "udp",
            crate::dns::TransportClass::Stream => "tcp",
            crate::dns::TransportClass::Multiplexed => "doh",
        };
        let failed = !matches!(
            record.outcome(),
            crate::ports::telemetry::OutcomeClass::Success
                | crate::ports::telemetry::OutcomeClass::Rejected
        );
        let resp_us = record
            .execution()
            .and_then(|e| e.response_duration_us)
            .unwrap_or_else(|| record.dns_core_duration_micros());
        let resp_us = i64::try_from(resp_us).unwrap_or(i64::MAX);
        let upstream_us = record
            .upstream_duration_us()
            .unwrap_or_else(|| record.duration_millis().saturating_mul(1_000));
        let upstream_us = i64::try_from(upstream_us).unwrap_or(i64::MAX);
        let client_ip = record.client_ip().map(|ip| ip.to_string());
        self.add_row(
            occurred_ms,
            source,
            cache_status,
            transport,
            i64::from(record.rcode()),
            i64::from(record.qtype()),
            record.upstream_used_id(),
            failed,
            resp_us,
            upstream_us,
            record.matched_client_id(),
            client_ip.as_deref(),
            record.qname(),
        );
        Ok(())
    }

    /// 在已有 SQLite 事务内写入 5 张预聚合增量并推进 `rollup_state` 游标。
    pub(super) async fn apply_to_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        next_cursor_id: i64,
        complete: bool,
    ) -> Result<(), PortError> {
        for (&bucket_5m, counts) in &self.timeline_5m {
            sqlx::query(
                "INSERT INTO rollup_timeline_5m (bucket_5m_ms, cache_cnt, opt_cnt, up_cnt, hosts_cnt, other_cnt) \
                 VALUES (?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(bucket_5m_ms) DO UPDATE SET \
                     cache_cnt = cache_cnt + excluded.cache_cnt, \
                     opt_cnt = opt_cnt + excluded.opt_cnt, \
                     up_cnt = up_cnt + excluded.up_cnt, \
                     hosts_cnt = hosts_cnt + excluded.hosts_cnt, \
                     other_cnt = other_cnt + excluded.other_cnt",
            )
            .bind(bucket_5m)
            .bind(counts[0])
            .bind(counts[1])
            .bind(counts[2])
            .bind(counts[3])
            .bind(counts[4])
            .execute(&mut **tx)
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.timeline"))?;
        }

        for ((hour_ms, source, cache_status, transport), &(cnt, sum_resp_us)) in &self.summary {
            sqlx::query(
                "INSERT INTO rollup_hourly_summary (hour_ms, source, cache_status, transport, cnt, sum_resp_us) \
                 VALUES (?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(hour_ms, source, cache_status, transport) DO UPDATE SET \
                     cnt = cnt + excluded.cnt, \
                     sum_resp_us = sum_resp_us + excluded.sum_resp_us",
            )
            .bind(*hour_ms)
            .bind(source)
            .bind(cache_status)
            .bind(transport)
            .bind(cnt)
            .bind(sum_resp_us)
            .execute(&mut **tx)
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.summary"))?;
        }

        for ((hour_ms, kind, dim_key), &(cnt, ok_cnt, sum_us)) in &self.dims {
            sqlx::query(
                "INSERT INTO rollup_hourly_dims (hour_ms, kind, dim_key, cnt, ok_cnt, sum_us) \
                 VALUES (?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(hour_ms, kind, dim_key) DO UPDATE SET \
                     cnt = cnt + excluded.cnt, \
                     ok_cnt = ok_cnt + excluded.ok_cnt, \
                     sum_us = sum_us + excluded.sum_us",
            )
            .bind(*hour_ms)
            .bind(*kind)
            .bind(dim_key)
            .bind(cnt)
            .bind(ok_cnt)
            .bind(sum_us)
            .execute(&mut **tx)
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.dims"))?;
        }

        for ((hour_ms, mcid, cip), val) in &self.clients {
            sqlx::query(
                "INSERT INTO rollup_hourly_client \
                 (hour_ms, matched_client_id, client_ip, cnt, cache_cnt, sum_resp_us, has_udp, has_tcp, has_doh) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(hour_ms, matched_client_id, client_ip) DO UPDATE SET \
                     cnt = cnt + excluded.cnt, \
                     cache_cnt = cache_cnt + excluded.cache_cnt, \
                     sum_resp_us = sum_resp_us + excluded.sum_resp_us, \
                     has_udp = MAX(has_udp, excluded.has_udp), \
                     has_tcp = MAX(has_tcp, excluded.has_tcp), \
                     has_doh = MAX(has_doh, excluded.has_doh)",
            )
            .bind(*hour_ms)
            .bind(mcid)
            .bind(cip)
            .bind(val.cnt)
            .bind(val.cache_cnt)
            .bind(val.sum_resp_us)
            .bind(val.has_udp)
            .bind(val.has_tcp)
            .bind(val.has_doh)
            .execute(&mut **tx)
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.client"))?;
        }

        for ((hour_ms, qname), val) in &self.domains {
            sqlx::query(
                "INSERT INTO rollup_hourly_domain \
                 (hour_ms, canonical_qname, cnt, up_cnt, err_cnt, sum_resp_us, sample_qtype, sample_err_rcode) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(hour_ms, canonical_qname) DO UPDATE SET \
                     cnt = cnt + excluded.cnt, \
                     up_cnt = up_cnt + excluded.up_cnt, \
                     err_cnt = err_cnt + excluded.err_cnt, \
                     sum_resp_us = sum_resp_us + excluded.sum_resp_us, \
                     sample_qtype = MIN(sample_qtype, excluded.sample_qtype), \
                     sample_err_rcode = CASE \
                         WHEN rollup_hourly_domain.sample_err_rcode IS NULL THEN excluded.sample_err_rcode \
                         WHEN excluded.sample_err_rcode IS NULL THEN rollup_hourly_domain.sample_err_rcode \
                         ELSE MAX(rollup_hourly_domain.sample_err_rcode, excluded.sample_err_rcode) \
                     END",
            )
            .bind(*hour_ms)
            .bind(qname)
            .bind(val.cnt)
            .bind(val.up_cnt)
            .bind(val.err_cnt)
            .bind(val.sum_resp_us)
            .bind(val.sample_qtype)
            .bind(val.sample_err_rcode)
            .execute(&mut **tx)
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.domain"))?;
        }

        sqlx::query(
            "INSERT INTO rollup_state (singleton, rollup_version, cursor_row_id, complete) \
             VALUES (1, ?, ?, ?) \
             ON CONFLICT(singleton) DO UPDATE SET \
                 rollup_version = excluded.rollup_version, \
                 cursor_row_id = excluded.cursor_row_id, \
                 complete = excluded.complete",
        )
        .bind(DETAIL_ROLLUP_VERSION)
        .bind(next_cursor_id)
        .bind(i64::from(complete))
        .execute(&mut **tx)
        .await
        .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.state"))?;
        Ok(())
    }
}

/// 幂等创建日分片内的预聚合表与初始 `rollup_state` 行。
pub(super) async fn ensure_rollup_tables(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
) -> Result<(), PortError> {
    for statement in include_str!("../../migrations/detail/0004_detail_rollups.sql").split(';') {
        let statement = statement.trim();
        if !statement.is_empty() {
            sqlx::query(statement)
                .execute(&mut **tx)
                .await
                .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.init"))?;
        }
    }
    sqlx::query(
        "INSERT OR IGNORE INTO rollup_state (singleton, rollup_version, cursor_row_id, complete) \
         VALUES (1, ?, 0, 0)",
    )
    .bind(DETAIL_ROLLUP_VERSION)
    .execute(&mut **tx)
    .await
    .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.init"))?;
    Ok(())
}

/// 仅当分片 `rollup_state` 游标已连续追平到本批之前时，在同一写事务内增量折叠预聚合。
///
/// 若存在升级前遗留的旧明细缺口，保持游标不动交由后台回填按顺序追平，彻底避免重复计数。
pub(super) async fn apply_realtime_rollup_if_caught_up(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    records: &[ResolveDetailRecord],
    row_ids: &[i64],
) -> Result<(), PortError> {
    let (Some(&first_id), Some(&last_id)) = (row_ids.first(), row_ids.last()) else {
        return Ok(());
    };
    let state_row =
        sqlx::query("SELECT rollup_version, cursor_row_id FROM rollup_state WHERE singleton = 1")
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.state"))?;
    let Some(state_row) = state_row else {
        return Ok(());
    };
    let version: i64 = state_row.try_get("rollup_version").unwrap_or(0);
    let cursor_row_id: i64 = state_row.try_get("cursor_row_id").unwrap_or(0);
    if version != DETAIL_ROLLUP_VERSION {
        return Ok(());
    }
    let prev_max_id: i64 =
        sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM resolve_log WHERE id < ?")
            .bind(first_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.cursor"))?;
    if cursor_row_id != prev_max_id {
        return Ok(());
    }
    let mut delta = RollupDelta::default();
    for record in records {
        delta.add_record(record)?;
    }
    delta.apply_to_tx(tx, last_id, false).await
}

/// 检查只读分片连接上的预聚合表是否版本匹配且已覆盖该分片明细。
pub(super) async fn shard_rollup_is_ready(
    pool: &SqlitePool,
    deadline: Deadline,
) -> Result<bool, PortError> {
    tokio::time::timeout(deadline.remaining(Instant::now()), async {
        let has_state = sqlx::query(
            "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'rollup_state' LIMIT 1",
        )
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .is_some();
        if !has_state {
            return Ok::<bool, PortError>(false);
        }
        let Some(row) = sqlx::query(
            "SELECT rollup_version, cursor_row_id, complete FROM rollup_state WHERE singleton = 1",
        )
        .fetch_optional(pool)
        .await
        .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.check"))?
        else {
            return Ok(false);
        };
        let version: i64 = row.try_get("rollup_version").unwrap_or(0);
        let cursor_row_id: i64 = row.try_get("cursor_row_id").unwrap_or(0);
        let complete: i64 = row.try_get("complete").unwrap_or(0);
        if version != DETAIL_ROLLUP_VERSION {
            return Ok(false);
        }
        if complete == 1 {
            return Ok(true);
        }
        let max_id: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM resolve_log")
            .fetch_one(pool)
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.check"))?;
        Ok(cursor_row_id >= max_id)
    })
    .await
    .map_err(|_| PortError::new(PortErrorClass::Timeout, "detail_rollup.check"))?
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum BackfillChunkOutcome {
    Done,
    More,
}

/// 在单个短事务内对指定分片回填至多 `chunk_size` 条历史明细。
pub(super) async fn backfill_pool_chunk(
    pool: &SqlitePool,
    day_utc_value: i32,
    today_utc: i32,
    chunk_size: i64,
    deadline: Deadline,
) -> Result<BackfillChunkOutcome, PortError> {
    tokio::time::timeout(deadline.remaining(Instant::now()), async {
        let mut tx = pool
            .begin()
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.backfill"))?;
        ensure_rollup_tables(&mut tx).await?;
        let state_row = sqlx::query(
            "SELECT rollup_version, cursor_row_id, complete FROM rollup_state WHERE singleton = 1",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.backfill"))?;
        let version: i64 = state_row.try_get("rollup_version").unwrap_or(0);
        let mut cursor_row_id: i64 = state_row.try_get("cursor_row_id").unwrap_or(0);
        let complete: i64 = state_row.try_get("complete").unwrap_or(0);
        if version == DETAIL_ROLLUP_VERSION && complete == 1 {
            tx.commit().await.map_err(|_| {
                PortError::new(PortErrorClass::Unavailable, "detail_rollup.backfill")
            })?;
            return Ok(BackfillChunkOutcome::Done);
        }
        if version != DETAIL_ROLLUP_VERSION {
            // 预聚合版本升级时清空派生表重新回填。
            for sql in [
                "DELETE FROM rollup_timeline_5m",
                "DELETE FROM rollup_hourly_summary",
                "DELETE FROM rollup_hourly_dims",
                "DELETE FROM rollup_hourly_client",
                "DELETE FROM rollup_hourly_domain",
            ] {
                sqlx::query(sql)
                    .execute(&mut *tx)
                    .await
                    .map_err(|_| {
                        PortError::new(PortErrorClass::Unavailable, "detail_rollup.backfill")
                    })?;
            }
            cursor_row_id = 0;
        }

        let max_id: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM resolve_log")
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.backfill"))?;
        let is_historical_day = day_utc_value < today_utc;
        if cursor_row_id >= max_id {
            if is_historical_day {
                sqlx::query(
                    "UPDATE rollup_state SET rollup_version = ?, cursor_row_id = ?, complete = 1 WHERE singleton = 1",
                )
                .bind(DETAIL_ROLLUP_VERSION)
                .bind(max_id)
                .execute(&mut *tx)
                .await
                .map_err(|_| {
                    PortError::new(PortErrorClass::Unavailable, "detail_rollup.backfill")
                })?;
            }
            tx.commit().await.map_err(|_| {
                PortError::new(PortErrorClass::Unavailable, "detail_rollup.backfill")
            })?;
            return Ok(BackfillChunkOutcome::Done);
        }

        let (has_resp_us, has_up_us): (i64, i64) = sqlx::query_as(
            "SELECT \
                COALESCE(SUM(CASE WHEN name = 'response_duration_us' THEN 1 ELSE 0 END), 0), \
                COALESCE(SUM(CASE WHEN name = 'upstream_duration_us' THEN 1 ELSE 0 END), 0) \
             FROM pragma_table_info('resolve_log')",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap_or((0, 0));

        let select_sql: &'static str = match (has_resp_us > 0, has_up_us > 0) {
            (true, true) => {
                "SELECT id, event_time_utc_millis, source, cache_status, transport, rcode, qtype, \
                        upstream_used_id, failure_class, \
                        COALESCE(response_duration_us, dns_core_duration_micros, duration_millis * 1000) AS resp_us, \
                        COALESCE(upstream_duration_us, duration_millis * 1000) AS up_us, \
                        matched_client_id, client_ip, canonical_qname \
                 FROM resolve_log WHERE id > ? ORDER BY id ASC LIMIT ?"
            }
            (true, false) => {
                "SELECT id, event_time_utc_millis, source, cache_status, transport, rcode, qtype, \
                        upstream_used_id, failure_class, \
                        COALESCE(response_duration_us, dns_core_duration_micros, duration_millis * 1000) AS resp_us, \
                        duration_millis * 1000 AS up_us, \
                        matched_client_id, client_ip, canonical_qname \
                 FROM resolve_log WHERE id > ? ORDER BY id ASC LIMIT ?"
            }
            (false, true) => {
                "SELECT id, event_time_utc_millis, source, cache_status, transport, rcode, qtype, \
                        upstream_used_id, failure_class, \
                        COALESCE(dns_core_duration_micros, duration_millis * 1000) AS resp_us, \
                        COALESCE(upstream_duration_us, duration_millis * 1000) AS up_us, \
                        matched_client_id, client_ip, canonical_qname \
                 FROM resolve_log WHERE id > ? ORDER BY id ASC LIMIT ?"
            }
            (false, false) => {
                "SELECT id, event_time_utc_millis, source, cache_status, transport, rcode, qtype, \
                        upstream_used_id, failure_class, \
                        COALESCE(dns_core_duration_micros, duration_millis * 1000) AS resp_us, \
                        duration_millis * 1000 AS up_us, \
                        matched_client_id, client_ip, canonical_qname \
                 FROM resolve_log WHERE id > ? ORDER BY id ASC LIMIT ?"
            }
        };

        let rows = sqlx::query(select_sql)
            .bind(cursor_row_id)
            .bind(chunk_size)
            .fetch_all(&mut *tx)
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.backfill"))?;
        if rows.is_empty() {
            if is_historical_day {
                sqlx::query(
                    "UPDATE rollup_state SET rollup_version = ?, cursor_row_id = ?, complete = 1 WHERE singleton = 1",
                )
                .bind(DETAIL_ROLLUP_VERSION)
                .bind(max_id)
                .execute(&mut *tx)
                .await
                .map_err(|_| {
                    PortError::new(PortErrorClass::Unavailable, "detail_rollup.backfill")
                })?;
            }
            tx.commit().await.map_err(|_| {
                PortError::new(PortErrorClass::Unavailable, "detail_rollup.backfill")
            })?;
            return Ok(BackfillChunkOutcome::Done);
        }

        let mut delta = RollupDelta::default();
        let mut last_id = cursor_row_id;
        for row in &rows {
            let id: i64 = row.try_get("id").unwrap_or(last_id);
            last_id = last_id.max(id);
            let ts: i64 = row.try_get("event_time_utc_millis").unwrap_or(0);
            let source: String = row
                .try_get::<Option<String>, _>("source")
                .ok()
                .flatten()
                .unwrap_or_default();
            let cache_status: String = row.try_get("cache_status").unwrap_or_default();
            let transport: String = row
                .try_get::<Option<String>, _>("transport")
                .ok()
                .flatten()
                .unwrap_or_default();
            let rcode: i64 = row.try_get("rcode").unwrap_or(0);
            let qtype: i64 = row.try_get("qtype").unwrap_or(1);
            let upstream_used_id: Option<String> =
                row.try_get("upstream_used_id").ok().flatten();
            let failed = row
                .try_get::<Option<String>, _>("failure_class")
                .ok()
                .flatten()
                .is_some();
            let resp_us: i64 = row.try_get("resp_us").unwrap_or(0);
            let up_us: i64 = row.try_get("up_us").unwrap_or(0);
            let mcid: Option<String> = row.try_get("matched_client_id").ok().flatten();
            let cip: Option<String> = row.try_get("client_ip").ok().flatten();
            let qname: String = row.try_get("canonical_qname").unwrap_or_default();
            delta.add_row(
                ts,
                &source,
                &cache_status,
                &transport,
                rcode,
                qtype,
                upstream_used_id.as_deref(),
                failed,
                resp_us,
                up_us,
                mcid.as_deref(),
                cip.as_deref(),
                &qname,
            );
        }

        let reached_end = (rows.len() as i64) < chunk_size || last_id >= max_id;
        let mark_complete = is_historical_day && reached_end;
        delta.apply_to_tx(&mut tx, last_id, mark_complete).await?;
        tx.commit()
            .await
            .map_err(|_| PortError::new(PortErrorClass::Unavailable, "detail_rollup.backfill"))?;
        Ok(if reached_end {
            BackfillChunkOutcome::Done
        } else {
            BackfillChunkOutcome::More
        })
    })
    .await
    .map_err(|_| PortError::new(PortErrorClass::Timeout, "detail_rollup.backfill"))?
}

/// 低优先级后台回填循环：按日期倒序（优先最近 24h/7d）为既有历史日分片生成预聚合表。
pub(super) async fn run_backfill_until_stopped(
    store: std::sync::Arc<DetailShardStore>,
    cancellation: Cancellation,
) {
    tokio::select! {
        _ = cancellation.cancelled() => return,
        _ = tokio::time::sleep(BACKFILL_INITIAL_DELAY) => {}
    }
    loop {
        if cancellation.is_cancelled() {
            return;
        }
        let today = day_utc(SystemTime::now()).unwrap_or(0);
        let sample_deadline = Deadline::new(Instant::now() + BACKFILL_CHUNK_TIMEOUT);
        let mut days = store
            .sample_managed_storage(sample_deadline)
            .map(|sample| sample.shard_days)
            .unwrap_or_default();
        // 倒序处理：优先让 24h 与 7d 窗口命中预聚合，再补齐更早历史分片。
        days.sort_unstable_by(|a, b| b.cmp(a));
        for day in days {
            if cancellation.is_cancelled() {
                return;
            }
            let mut processed_any_chunk = false;
            loop {
                if cancellation.is_cancelled() {
                    return;
                }
                let deadline = Deadline::new(Instant::now() + BACKFILL_CHUNK_TIMEOUT);
                match store
                    .backfill_rollup_chunk(day, today, BACKFILL_CHUNK_SIZE, deadline)
                    .await
                {
                    Ok(BackfillChunkOutcome::Done) => break,
                    Ok(BackfillChunkOutcome::More) => {
                        processed_any_chunk = true;
                        tokio::select! {
                            _ = cancellation.cancelled() => return,
                            _ = tokio::time::sleep(BACKFILL_CHUNK_YIELD) => {}
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            event = "detail_rollup_backfill_failed",
                            component = "storage",
                            operation = error.operation(),
                            class = error.class().as_str(),
                            "详情分片预聚合回填失败，将在下周期重试"
                        );
                        break;
                    }
                }
            }
            if processed_any_chunk {
                // 单日历史分片大块回填结束后及时归还临时 SQLite/glibc 页，避免后台回填抬高常驻 RSS。
                crate::management::allocator::trim_allocator();
            }
        }
        tokio::select! {
            _ = cancellation.cancelled() => return,
            _ = tokio::time::sleep(BACKFILL_IDLE_POLL_INTERVAL) => {}
        }
    }
}

fn system_time_utc_millis(value: SystemTime) -> Result<i64, PortError> {
    let millis = match value.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_millis(),
        Err(_) => 0,
    };
    i64::try_from(millis)
        .map_err(|_| PortError::new(PortErrorClass::InvalidInput, "detail_rollup.timestamp"))
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use sqlx::sqlite::SqliteConnectOptions;

    use crate::dns::{Deadline, RuntimeRevision, TransportClass};
    use crate::ports::observation::ClientMatchSource;
    use crate::ports::storage::{ResolveEvent, StatsSource};
    use crate::ports::telemetry::{CacheStatus, OutcomeClass};

    use super::*;
    use crate::storage::detail_query::DetailOverviewOptions;
    use crate::storage::detail_shards::DetailShardStore;
    use crate::storage::resolve_log::ResolveDetailRecord;

    fn test_root(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("_fluxdns/rollup-tests")
            .join(format!(
                "{name}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_record(
        ts_ms: u64,
        qname: &str,
        source: StatsSource,
        cache_status: CacheStatus,
        rcode: u8,
        upstream: Option<&str>,
    ) -> ResolveDetailRecord {
        let mut rec = ResolveDetailRecord::from_event(ResolveEvent {
            occurred_at: UNIX_EPOCH + Duration::from_millis(ts_ms),
            duration_millis: 12,
            dns_core_duration_micros: 12_000,
            request_digest: Arc::from(format!("digest-{ts_ms}-{qname}")),
            listener_id: Arc::from("udp-53"),
            route_id: None,
            client_id: Some(Arc::from("cid-1")),
            client_ip: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))),
            client_match_source: Some(ClientMatchSource::Id),
            matched_client_id: Some(Arc::from("cid-1")),
            client_bucket: Some(Arc::from("lan")),
            strategy_id: Some(Arc::from("default")),
            upstream_id: upstream.map(Arc::from),
            upstream_member_id: None,
            upstream_used_id: upstream.map(Arc::from),
            matched_rule_source: None,
            matched_resource_id: None,
            matched_rule_ordinal: None,
            resource_version: None,
            transport: TransportClass::Datagram,
            qname: Arc::from(qname),
            qtype: 1,
            qclass: 1,
            answers: Vec::new(),
            rcode,
            source,
            cache_status,
            outcome: if rcode == 0 {
                OutcomeClass::Success
            } else {
                OutcomeClass::Failure
            },
            cancellation_reason: None,
            runtime_revision: RuntimeRevision(1),
        })
        .unwrap();
        if upstream.is_some() {
            rec.set_upstream_duration_us(15_000);
        }
        rec
    }

    #[tokio::test]
    async fn realtime_write_and_legacy_backfill_produce_matching_24h_overview() {
        let root = test_root("consistency");
        let store = Arc::new(DetailShardStore::new(root.clone(), Vec::new(), 4).unwrap());
        let deadline = Deadline::new(Instant::now() + Duration::from_secs(5));

        // 固定 UTC 日 2026-12-20（day_utc = 20807）的 02:15 与 03:30 两个整点桶。
        let day_start_ms: u64 = 20_807_u64 * 86_400_000;
        let records = vec![
            make_record(
                day_start_ms + 2 * 3_600_000 + 900_000,
                "a.example.com.",
                StatsSource::Cache,
                CacheStatus::Fresh,
                0,
                None,
            ),
            make_record(
                day_start_ms + 2 * 3_600_000 + 1_200_000,
                "a.example.com.",
                StatsSource::Cache,
                CacheStatus::Stale,
                0,
                None,
            ),
            make_record(
                day_start_ms + 3 * 3_600_000 + 1_800_000,
                "b.example.com.",
                StatsSource::Upstream,
                CacheStatus::Miss,
                0,
                Some("inner"),
            ),
            make_record(
                day_start_ms + 3 * 3_600_000 + 1_900_000,
                "err.example.com.",
                StatsSource::Upstream,
                CacheStatus::Miss,
                2,
                Some("outside"),
            ),
        ];

        store
            .write_records_pooled(20_807, &records, deadline)
            .await
            .unwrap();
        store.close_cached_writer(deadline).await.unwrap();

        let opts = DetailOverviewOptions {
            top: 10,
            client_group: "client".to_owned(),
            domain_tab: "all".to_owned(),
            timeline_bucket_ms: 3_600_000,
        };
        let from_ms = day_start_ms;
        let to_ms = day_start_ms + 24 * 3_600_000;

        // 1. 实时写入后直接命中预聚合快路径。
        let from_realtime_rollup = store
            .aggregate_overview_report(from_ms, to_ms, &opts, deadline)
            .await
            .unwrap();
        assert_eq!(from_realtime_rollup.total_queries, 4);
        assert_eq!(from_realtime_rollup.cache_hits, 1);
        assert_eq!(from_realtime_rollup.optimistic_hits, 1);
        assert_eq!(from_realtime_rollup.upstream_queries, 2);
        assert_eq!(from_realtime_rollup.upstream_total_queries, 2);
        assert_eq!(from_realtime_rollup.top_clients.len(), 1);
        assert_eq!(from_realtime_rollup.top_domains.len(), 3);

        // 2. 删除 rollup 表模拟升级前的历史旧分片 -> 回退原始 resolve_log 查询。
        let shard_path = store.shard_path(20_807).unwrap();
        let pool =
            sqlx::SqlitePool::connect_with(SqliteConnectOptions::new().filename(&shard_path))
                .await
                .unwrap();
        for sql in [
            "DROP TABLE IF EXISTS rollup_state",
            "DROP TABLE IF EXISTS rollup_timeline_5m",
            "DROP TABLE IF EXISTS rollup_hourly_summary",
            "DROP TABLE IF EXISTS rollup_hourly_dims",
            "DROP TABLE IF EXISTS rollup_hourly_client",
            "DROP TABLE IF EXISTS rollup_hourly_domain",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        pool.close().await;

        let from_raw = store
            .aggregate_overview_report(from_ms, to_ms, &opts, deadline)
            .await
            .unwrap();
        assert_eq!(from_raw.total_queries, from_realtime_rollup.total_queries);
        assert_eq!(from_raw.cache_hits, from_realtime_rollup.cache_hits);
        assert_eq!(
            from_raw.optimistic_hits,
            from_realtime_rollup.optimistic_hits
        );
        assert_eq!(
            from_raw.upstream_queries,
            from_realtime_rollup.upstream_queries
        );
        assert_eq!(from_raw.rcodes, from_realtime_rollup.rcodes);
        assert_eq!(from_raw.qtypes, from_realtime_rollup.qtypes);

        // 3. 运行历史回填（today = 20808 > 20807 -> 标记 complete=1），再次查询应与原始明细完全一致。
        let outcome = store
            .backfill_rollup_chunk(20_807, 20_808, 2, deadline)
            .await
            .unwrap();
        assert_eq!(outcome, BackfillChunkOutcome::More);
        let outcome = store
            .backfill_rollup_chunk(20_807, 20_808, 10, deadline)
            .await
            .unwrap();
        assert_eq!(outcome, BackfillChunkOutcome::Done);

        let from_backfilled = store
            .aggregate_overview_report(from_ms, to_ms, &opts, deadline)
            .await
            .unwrap();
        assert_eq!(from_backfilled.total_queries, from_raw.total_queries);
        assert_eq!(from_backfilled.cache_hits, from_raw.cache_hits);
        assert_eq!(from_backfilled.optimistic_hits, from_raw.optimistic_hits);
        assert_eq!(from_backfilled.upstream_queries, from_raw.upstream_queries);
        assert_eq!(from_backfilled.rcodes, from_raw.rcodes);
        assert_eq!(from_backfilled.qtypes, from_raw.qtypes);
        assert_eq!(
            from_backfilled.top_domains.len(),
            from_raw.top_domains.len()
        );

        let _ = std::fs::remove_dir_all(root);
    }
}
