//! 进程内有界实时流量与报表聚合引擎。
//!
//! 独立于磁盘 SQLite 详情分片运行，在详情日志关闭、Docker 挂载卷受限或新流量尚未落盘时，
//! 为服务状态页与一体化统计报表提供近 1h / 24h 的实时来源、上游、客户端与域名排行。

use std::collections::{BTreeMap, HashMap};

use crate::dns::TransportClass;
use crate::ports::storage::StatsSource;
use crate::ports::telemetry::{CacheStatus, OutcomeClass};

const HOUR_SLOTS: usize = 24;
const MINUTE_SLOTS: usize = 60;
const MAX_CLIENTS_PER_HOUR: usize = 512;
const MAX_DOMAINS_PER_HOUR: usize = 1_024;
const MAX_CLIENTS_PER_MINUTE: usize = 256;
const MAX_DOMAINS_PER_MINUTE: usize = 512;

/// 单次 DNS 解析完成后的轻量内存统计样本（仅在进程内聚合，不写日志）。
pub(crate) struct RealtimeResolutionSample<'a> {
    pub occurred_at_ms: u64,
    pub qname: &'a str,
    pub qtype: u16,
    pub client_ip: Option<String>,
    pub matched_client_id: Option<&'a str>,
    pub source: StatsSource,
    pub cache_status: CacheStatus,
    pub transport: TransportClass,
    pub rcode: u8,
    pub outcome: OutcomeClass,
    pub client_duration_us: u64,
}

#[derive(Clone, Debug, Default)]
struct EntityStat {
    queries: u64,
    cache_hits: u64,
    duration_us_sum: u64,
    udp: bool,
    tcp: bool,
    doh: bool,
    sample_ip: Option<String>,
    matched_client_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct DomainStat {
    queries: u64,
    upstream_queries: u64,
    error_queries: u64,
    duration_us_sum: u64,
    qtype_counts: HashMap<u16, u64>,
    error_rcodes: HashMap<u8, u64>,
}

#[derive(Clone, Debug, Default)]
struct UpstreamStat {
    queries: u64,
    successes: u64,
    duration_us_sum: u64,
}

#[derive(Clone, Debug, Default)]
struct Bucket {
    bucket_id: u64,
    occupied: bool,
    total_queries: u64,
    cache_hits: u64,
    optimistic_hits: u64,
    hosts_hits: u64,
    upstream_queries: u64,
    other_queries: u64,
    transport_udp: u64,
    transport_tcp: u64,
    transport_doh: u64,
    client_duration_us_sum: u64,
    rcodes: HashMap<u8, u64>,
    qtypes: HashMap<u16, u64>,
    upstreams: HashMap<String, UpstreamStat>,
    clients_by_identity: HashMap<String, EntityStat>,
    clients_by_ip: HashMap<String, EntityStat>,
    domains: HashMap<String, DomainStat>,
}

impl Bucket {
    fn reset(&mut self, bucket_id: u64) {
        *self = Self {
            bucket_id,
            occupied: true,
            ..Self::default()
        };
    }

    fn record_resolution(
        &mut self,
        sample: &RealtimeResolutionSample<'_>,
        max_clients: usize,
        max_domains: usize,
    ) {
        self.total_queries = self.total_queries.saturating_add(1);
        self.client_duration_us_sum = self
            .client_duration_us_sum
            .saturating_add(sample.client_duration_us);

        let is_cache = match (sample.source, sample.cache_status) {
            (StatsSource::Cache, CacheStatus::Stale) => {
                self.optimistic_hits = self.optimistic_hits.saturating_add(1);
                true
            }
            (StatsSource::Cache, _) => {
                self.cache_hits = self.cache_hits.saturating_add(1);
                true
            }
            (StatsSource::Hosts, _) => {
                self.hosts_hits = self.hosts_hits.saturating_add(1);
                false
            }
            (StatsSource::Upstream, _) => {
                self.upstream_queries = self.upstream_queries.saturating_add(1);
                false
            }
            (StatsSource::RuleSet, _) => {
                self.other_queries = self.other_queries.saturating_add(1);
                false
            }
        };

        match sample.transport {
            TransportClass::Datagram => self.transport_udp = self.transport_udp.saturating_add(1),
            TransportClass::Stream => self.transport_tcp = self.transport_tcp.saturating_add(1),
            TransportClass::Multiplexed => {
                self.transport_doh = self.transport_doh.saturating_add(1);
            }
        }

        *self.rcodes.entry(sample.rcode.min(15)).or_default() += 1;
        *self.qtypes.entry(sample.qtype).or_default() += 1;

        // 按客户端归属聚合：优先 matched_client_id，未配置时退回 client_ip。
        let identity_key = if let Some(id) = sample.matched_client_id {
            format!("id:{id}")
        } else if let Some(ip) = &sample.client_ip {
            format!("ip:{ip}")
        } else {
            "unknown".to_owned()
        };
        update_client_map(
            &mut self.clients_by_identity,
            max_clients,
            identity_key,
            sample.matched_client_id,
            sample.client_ip.as_deref(),
            sample.transport,
            is_cache,
            sample.client_duration_us,
        );

        let ip_key = sample
            .client_ip
            .clone()
            .unwrap_or_else(|| "unknown".to_owned());
        update_client_map(
            &mut self.clients_by_ip,
            max_clients,
            ip_key,
            sample.matched_client_id,
            sample.client_ip.as_deref(),
            sample.transport,
            is_cache,
            sample.client_duration_us,
        );

        let qname = sample.qname.trim_end_matches('.');
        if !qname.is_empty()
            && (self.domains.contains_key(qname) || self.domains.len() < max_domains)
        {
            let entry = self.domains.entry(qname.to_owned()).or_default();
            entry.queries = entry.queries.saturating_add(1);
            entry.duration_us_sum = entry
                .duration_us_sum
                .saturating_add(sample.client_duration_us);
            if sample.source == StatsSource::Upstream {
                entry.upstream_queries = entry.upstream_queries.saturating_add(1);
            }
            let is_error = sample.rcode != 0
                || !matches!(
                    sample.outcome,
                    OutcomeClass::Success | OutcomeClass::Rejected
                );
            if is_error {
                entry.error_queries = entry.error_queries.saturating_add(1);
                *entry.error_rcodes.entry(sample.rcode.min(15)).or_default() += 1;
            }
            if entry.qtype_counts.contains_key(&sample.qtype) || entry.qtype_counts.len() < 8 {
                *entry.qtype_counts.entry(sample.qtype).or_default() += 1;
            }
        }
    }

    fn record_upstream(&mut self, name: &str, duration_us: u64, succeeded: bool) {
        if name.is_empty() {
            return;
        }
        if !self.upstreams.contains_key(name) && self.upstreams.len() >= 128 {
            return;
        }
        let entry = self.upstreams.entry(name.to_owned()).or_default();
        entry.queries = entry.queries.saturating_add(1);
        if succeeded {
            entry.successes = entry.successes.saturating_add(1);
        }
        entry.duration_us_sum = entry.duration_us_sum.saturating_add(duration_us);
    }
}

#[allow(clippy::too_many_arguments)]
fn update_client_map(
    map: &mut HashMap<String, EntityStat>,
    limit: usize,
    key: String,
    matched_client_id: Option<&str>,
    client_ip: Option<&str>,
    transport: TransportClass,
    is_cache: bool,
    duration_us: u64,
) {
    if !map.contains_key(&key) && map.len() >= limit {
        return;
    }
    let entry = map.entry(key).or_default();
    entry.queries = entry.queries.saturating_add(1);
    if is_cache {
        entry.cache_hits = entry.cache_hits.saturating_add(1);
    }
    entry.duration_us_sum = entry.duration_us_sum.saturating_add(duration_us);
    match transport {
        TransportClass::Datagram => entry.udp = true,
        TransportClass::Stream => entry.tcp = true,
        TransportClass::Multiplexed => entry.doh = true,
    }
    if entry.sample_ip.is_none()
        && let Some(ip) = client_ip
    {
        entry.sample_ip = Some(ip.to_owned());
    }
    if entry.matched_client_id.is_none()
        && let Some(id) = matched_client_id
    {
        entry.matched_client_id = Some(id.to_owned());
    }
}

/// 进程内实时 1h（60 分钟桶）+ 24h（24 小时桶）滑动窗口分析器。
pub(crate) struct RealtimeAnalytics {
    minutes: Vec<Bucket>,
    hours: Vec<Bucket>,
}

impl Default for RealtimeAnalytics {
    fn default() -> Self {
        Self {
            minutes: vec![Bucket::default(); MINUTE_SLOTS],
            hours: vec![Bucket::default(); HOUR_SLOTS],
        }
    }
}

impl RealtimeAnalytics {
    pub(crate) fn record_resolution(&mut self, sample: &RealtimeResolutionSample<'_>) {
        let min_id = sample.occurred_at_ms / 60_000;
        let min_slot = &mut self.minutes[(min_id as usize) % MINUTE_SLOTS];
        if !min_slot.occupied || min_slot.bucket_id != min_id {
            min_slot.reset(min_id);
        }
        min_slot.record_resolution(sample, MAX_CLIENTS_PER_MINUTE, MAX_DOMAINS_PER_MINUTE);

        let hour_id = sample.occurred_at_ms / 3_600_000;
        let hour_slot = &mut self.hours[(hour_id as usize) % HOUR_SLOTS];
        if !hour_slot.occupied || hour_slot.bucket_id != hour_id {
            hour_slot.reset(hour_id);
        }
        hour_slot.record_resolution(sample, MAX_CLIENTS_PER_HOUR, MAX_DOMAINS_PER_HOUR);
    }

    pub(crate) fn record_upstream_exchange(
        &mut self,
        now_ms: u64,
        name: &str,
        duration_us: u64,
        succeeded: bool,
    ) {
        let min_id = now_ms / 60_000;
        let min_slot = &mut self.minutes[(min_id as usize) % MINUTE_SLOTS];
        if !min_slot.occupied || min_slot.bucket_id != min_id {
            min_slot.reset(min_id);
        }
        min_slot.record_upstream(name, duration_us, succeeded);

        let hour_id = now_ms / 3_600_000;
        let hour_slot = &mut self.hours[(hour_id as usize) % HOUR_SLOTS];
        if !hour_slot.occupied || hour_slot.bucket_id != hour_id {
            hour_slot.reset(hour_id);
        }
        hour_slot.record_upstream(name, duration_us, succeeded);
    }

    /// 导出与 SQLite `DetailOverviewAggregate` 同构的内存聚合结果，供回退或实时补充。
    pub(crate) fn snapshot(
        &self,
        window: &str,
        now_ms: u64,
        top: usize,
        client_group: &str,
        domain_tab: &str,
    ) -> crate::storage::DetailOverviewAggregate {
        let use_minutes = window == "1h";
        let (buckets, min_id, max_id, bucket_span_ms, timeline_group): (
            &[Bucket],
            u64,
            u64,
            u64,
            u64,
        ) = if use_minutes {
            let current = now_ms / 60_000;
            // 1h 划分为 24 个 2.5 分钟不整，改按 20 个 3 分钟桶或 12 个 5 分钟桶，这里选 24 个 2 分钟半？
            // 1h 用 12 个 5 分钟桶，视觉最规整。
            (
                &self.minutes,
                current.saturating_sub(59),
                current,
                60_000,
                5,
            )
        } else {
            let current = now_ms / 3_600_000;
            (
                &self.hours,
                current.saturating_sub(23),
                current,
                3_600_000,
                1,
            )
        };

        let mut agg = crate::storage::DetailOverviewAggregate::default();
        let mut client_duration_us_sum = 0_u64;
        let mut rcode_map: BTreeMap<u8, u64> = BTreeMap::new();
        let mut qtype_map: BTreeMap<u16, u64> = BTreeMap::new();
        let mut upstream_map: BTreeMap<String, UpstreamStat> = BTreeMap::new();
        let mut client_map: HashMap<String, EntityStat> = HashMap::new();
        let mut domain_map: HashMap<String, DomainStat> = HashMap::new();
        let mut timeline_map: BTreeMap<u64, crate::storage::DetailTimelineBucket> = BTreeMap::new();

        // 预先填满时间轴槽位，保证空时段也有连续 0 柱。
        let aligned_start = (min_id / timeline_group) * timeline_group;
        let mut slot = aligned_start;
        while slot <= max_id {
            let ts = slot.saturating_mul(bucket_span_ms);
            timeline_map.insert(
                ts,
                crate::storage::DetailTimelineBucket {
                    bucket_start_ms: ts,
                    ..Default::default()
                },
            );
            slot = slot.saturating_add(timeline_group);
        }

        for bucket in buckets {
            if !bucket.occupied || bucket.bucket_id < min_id || bucket.bucket_id > max_id {
                continue;
            }
            agg.shards_scanned = 1;
            agg.total_queries = agg.total_queries.saturating_add(bucket.total_queries);
            agg.cache_hits = agg.cache_hits.saturating_add(bucket.cache_hits);
            agg.optimistic_hits = agg.optimistic_hits.saturating_add(bucket.optimistic_hits);
            agg.hosts_hits = agg.hosts_hits.saturating_add(bucket.hosts_hits);
            agg.upstream_queries = agg.upstream_queries.saturating_add(bucket.upstream_queries);
            agg.other_queries = agg.other_queries.saturating_add(bucket.other_queries);
            agg.transport_udp = agg.transport_udp.saturating_add(bucket.transport_udp);
            agg.transport_tcp = agg.transport_tcp.saturating_add(bucket.transport_tcp);
            agg.transport_doh = agg.transport_doh.saturating_add(bucket.transport_doh);
            client_duration_us_sum =
                client_duration_us_sum.saturating_add(bucket.client_duration_us_sum);

            let tl_key = (bucket.bucket_id / timeline_group)
                .saturating_mul(timeline_group)
                .saturating_mul(bucket_span_ms);
            let tl = timeline_map.entry(tl_key).or_insert_with(|| {
                crate::storage::DetailTimelineBucket {
                    bucket_start_ms: tl_key,
                    ..Default::default()
                }
            });
            tl.cache_hit = tl.cache_hit.saturating_add(bucket.cache_hits);
            tl.optimistic_hit = tl.optimistic_hit.saturating_add(bucket.optimistic_hits);
            tl.upstream = tl.upstream.saturating_add(bucket.upstream_queries);
            tl.hosts = tl.hosts.saturating_add(bucket.hosts_hits);
            tl.other = tl.other.saturating_add(bucket.other_queries);

            for (&code, &cnt) in &bucket.rcodes {
                *rcode_map.entry(code).or_default() += cnt;
            }
            for (&qt, &cnt) in &bucket.qtypes {
                *qtype_map.entry(qt).or_default() += cnt;
            }
            for (name, stat) in &bucket.upstreams {
                let entry = upstream_map.entry(name.clone()).or_default();
                entry.queries = entry.queries.saturating_add(stat.queries);
                entry.successes = entry.successes.saturating_add(stat.successes);
                entry.duration_us_sum = entry.duration_us_sum.saturating_add(stat.duration_us_sum);
            }

            let source_clients = if client_group == "ip" {
                &bucket.clients_by_ip
            } else {
                &bucket.clients_by_identity
            };
            for (key, stat) in source_clients {
                let entry = client_map.entry(key.clone()).or_default();
                entry.queries = entry.queries.saturating_add(stat.queries);
                entry.cache_hits = entry.cache_hits.saturating_add(stat.cache_hits);
                entry.duration_us_sum = entry.duration_us_sum.saturating_add(stat.duration_us_sum);
                entry.udp |= stat.udp;
                entry.tcp |= stat.tcp;
                entry.doh |= stat.doh;
                if entry.sample_ip.is_none() {
                    entry.sample_ip = stat.sample_ip.clone();
                }
                if entry.matched_client_id.is_none() {
                    entry.matched_client_id = stat.matched_client_id.clone();
                }
            }

            for (qname, stat) in &bucket.domains {
                let entry = domain_map.entry(qname.clone()).or_default();
                entry.queries = entry.queries.saturating_add(stat.queries);
                entry.upstream_queries =
                    entry.upstream_queries.saturating_add(stat.upstream_queries);
                entry.error_queries = entry.error_queries.saturating_add(stat.error_queries);
                entry.duration_us_sum = entry.duration_us_sum.saturating_add(stat.duration_us_sum);
                for (&qt, &cnt) in &stat.qtype_counts {
                    *entry.qtype_counts.entry(qt).or_default() += cnt;
                }
                for (&rc, &cnt) in &stat.error_rcodes {
                    *entry.error_rcodes.entry(rc).or_default() += cnt;
                }
            }
        }

        if agg.total_queries > 0 {
            agg.avg_client_response_ms =
                Some((client_duration_us_sum as f64) / (agg.total_queries as f64) / 1_000.0);
        }

        let mut upstream_total_queries = 0_u64;
        let mut upstream_total_us = 0_u64;
        let mut upstreams: Vec<crate::storage::DetailUpstreamOverview> = upstream_map
            .into_iter()
            .map(|(name, stat)| {
                upstream_total_queries = upstream_total_queries.saturating_add(stat.queries);
                upstream_total_us = upstream_total_us.saturating_add(stat.duration_us_sum);
                crate::storage::DetailUpstreamOverview {
                    name,
                    queries: stat.queries,
                    successes: stat.successes,
                    avg_duration_ms: if stat.queries > 0 {
                        (stat.duration_us_sum as f64) / (stat.queries as f64) / 1_000.0
                    } else {
                        0.0
                    },
                }
            })
            .collect();
        upstreams.sort_by(|a, b| b.queries.cmp(&a.queries).then_with(|| a.name.cmp(&b.name)));
        upstreams.truncate(8);
        agg.upstreams = upstreams;
        agg.upstream_total_queries = upstream_total_queries;
        if upstream_total_queries > 0 {
            agg.avg_upstream_response_ms =
                Some((upstream_total_us as f64) / (upstream_total_queries as f64) / 1_000.0);
        }

        agg.rcodes = rcode_map.into_iter().collect();
        let mut qtypes: Vec<(u16, u64)> = qtype_map.into_iter().collect();
        qtypes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        qtypes.truncate(8);
        agg.qtypes = qtypes;
        agg.timeline = timeline_map.into_values().collect();

        let mut clients: Vec<crate::storage::DetailClientRank> = client_map
            .into_iter()
            .map(|(key, stat)| {
                let mut transports = Vec::new();
                if stat.udp {
                    transports.push("udp".to_owned());
                }
                if stat.doh {
                    transports.push("doh".to_owned());
                }
                if stat.tcp {
                    transports.push("tcp".to_owned());
                }
                crate::storage::DetailClientRank {
                    key,
                    matched_client_id: stat.matched_client_id,
                    client_ip: stat.sample_ip,
                    queries: stat.queries,
                    cache_hits: stat.cache_hits,
                    avg_duration_ms: if stat.queries > 0 {
                        (stat.duration_us_sum as f64) / (stat.queries as f64) / 1_000.0
                    } else {
                        0.0
                    },
                    transports,
                }
            })
            .collect();
        clients.sort_by(|a, b| b.queries.cmp(&a.queries).then_with(|| a.key.cmp(&b.key)));
        clients.truncate(top);
        agg.top_clients = clients;

        let mut domains: Vec<crate::storage::DetailDomainRank> = domain_map
            .into_iter()
            .filter(|(_, stat)| match domain_tab {
                "error" => stat.error_queries > 0,
                "slow" => stat.queries >= 2,
                _ => true,
            })
            .map(|(qname, stat)| {
                let primary_qtype = stat
                    .qtype_counts
                    .into_iter()
                    .max_by_key(|(_, cnt)| *cnt)
                    .map(|(qt, _)| qt)
                    .unwrap_or(1);
                let top_error_rcode = stat
                    .error_rcodes
                    .into_iter()
                    .max_by_key(|(_, cnt)| *cnt)
                    .map(|(rc, _)| rc);
                crate::storage::DetailDomainRank {
                    qname,
                    primary_qtype,
                    queries: stat.queries,
                    upstream_queries: stat.upstream_queries,
                    error_queries: stat.error_queries,
                    top_error_rcode,
                    avg_duration_ms: if stat.queries > 0 {
                        (stat.duration_us_sum as f64) / (stat.queries as f64) / 1_000.0
                    } else {
                        0.0
                    },
                }
            })
            .collect();
        match domain_tab {
            "slow" => domains.sort_by(|a, b| {
                b.avg_duration_ms
                    .total_cmp(&a.avg_duration_ms)
                    .then_with(|| b.queries.cmp(&a.queries))
            }),
            "error" => domains.sort_by(|a, b| {
                b.error_queries
                    .cmp(&a.error_queries)
                    .then_with(|| b.queries.cmp(&a.queries))
            }),
            _ => domains.sort_by(|a, b| {
                b.queries
                    .cmp(&a.queries)
                    .then_with(|| a.qname.cmp(&b.qname))
            }),
        }
        domains.truncate(top);
        agg.top_domains = domains;

        agg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn realtime_analytics_aggregates_sources_upstreams_and_rankings() {
        let mut analytics = RealtimeAnalytics::default();
        let now_ms = 1_766_630_400_000_u64;
        analytics.record_resolution(&RealtimeResolutionSample {
            occurred_at_ms: now_ms,
            qname: "api.github.com.",
            qtype: 1,
            client_ip: Some("192.168.10.14".to_owned()),
            matched_client_id: Some("client-1"),
            source: StatsSource::Cache,
            cache_status: CacheStatus::Fresh,
            transport: TransportClass::Datagram,
            rcode: 0,
            outcome: OutcomeClass::Success,
            client_duration_us: 1_200,
        });
        analytics.record_resolution(&RealtimeResolutionSample {
            occurred_at_ms: now_ms,
            qname: "api.github.com.",
            qtype: 1,
            client_ip: Some("192.168.10.14".to_owned()),
            matched_client_id: Some("client-1"),
            source: StatsSource::Upstream,
            cache_status: CacheStatus::Miss,
            transport: TransportClass::Multiplexed,
            rcode: 0,
            outcome: OutcomeClass::Success,
            client_duration_us: 24_000,
        });
        analytics.record_resolution(&RealtimeResolutionSample {
            occurred_at_ms: now_ms,
            qname: "bad.local.",
            qtype: 28,
            client_ip: Some("172.18.0.1".to_owned()),
            matched_client_id: None,
            source: StatsSource::Upstream,
            cache_status: CacheStatus::Miss,
            transport: TransportClass::Datagram,
            rcode: 3,
            outcome: OutcomeClass::Success,
            client_duration_us: 8_000,
        });
        analytics.record_upstream_exchange(now_ms, "alidns-doh", 18_500, true);
        analytics.record_upstream_exchange(now_ms, "alidns-doh", 21_500, false);

        let agg = analytics.snapshot("24h", now_ms, 10, "client", "all");
        assert_eq!(agg.total_queries, 3);
        assert_eq!(agg.cache_hits, 1);
        assert_eq!(agg.upstream_queries, 2);
        assert_eq!(agg.upstream_total_queries, 2);
        assert_eq!(agg.upstreams.len(), 1);
        assert_eq!(agg.upstreams[0].name, "alidns-doh");
        assert_eq!(agg.upstreams[0].queries, 2);
        assert_eq!(agg.upstreams[0].successes, 1);
        assert!((agg.upstreams[0].avg_duration_ms - 20.0).abs() < 0.01);
        assert_eq!(agg.top_clients.len(), 2);
        assert_eq!(agg.top_clients[0].key, "id:client-1");
        assert_eq!(agg.top_clients[0].queries, 2);
        assert_eq!(agg.top_domains[0].qname, "api.github.com");
        assert_eq!(agg.top_domains[0].queries, 2);

        let err_agg = analytics.snapshot("24h", now_ms, 10, "client", "error");
        assert_eq!(err_agg.top_domains.len(), 1);
        assert_eq!(err_agg.top_domains[0].qname, "bad.local");
        assert_eq!(err_agg.top_domains[0].top_error_rcode, Some(3));
    }
}
