//! 管理面诊断与概览接口：服务分布概览、路由干跑模拟、上游主动测速与资源手动刷新。
//!
//! 全部接口受 Bearer 保护；写/主动探测入口额外校验 Origin/Fetch Metadata，严格有界并发与超时，
//! 不阻塞 DNS 热路径、不写入缓存/解析历史，且不泄漏代理凭据或底层 OS 错误原文。

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{Extension, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hickory_proto::op::{Message, MessageType, OpCode, Query as DnsQuery, ResponseCode};
use hickory_proto::rr::{Name, RecordType};
use serde::Deserialize;
use tokio::sync::Semaphore;

use super::contract::{
    DecimalU64, DnsAnswer, EcsPolicyMode, EcsPolicySource, ErrorCode, OverviewClientRank,
    OverviewDomainRank, OverviewQtypeCount, OverviewRcodeCount, OverviewSourceBreakdown,
    OverviewTimelineBucket, OverviewTransportBreakdown, OverviewUpstreamStat, ProbeStatus,
    RefreshModule, ResourceCondition, ResourceRefreshItem, ResourceRefreshRequest,
    ResourceRefreshResult, RouteSimulateRequest, RouteSimulateResult, ServiceOverview,
    SimulatedCache, SimulatedClient, SimulatedEcs, SimulatedRule, SimulatedTtl, UpstreamProbeItem,
    UpstreamTestRequest, UpstreamTestResult, ValueOrigin,
};
use super::router::{AuthServices, RequestId, v2_error_response, validate_v2_mutating_request};
use super::session::SessionView;
use crate::config::model::{EcsMode, format_duration};
use crate::config::resolve::{
    ConfigId, ResolvedHostsResource, ResolvedListener, ResolvedRuleSet, ResolvedUpstream,
    ValueSource,
};
use crate::diagnostics::Diagnostic;
use crate::dns::{
    CacheCompatibilityKey, Cancellation, CanonicalQuery, ClientIdentity, Deadline, ListenerId,
    RequestContext, RequestId as DnsRequestId, RequestMeta, RequestTrace, RouteId,
    TransportCapabilities, TransportClass,
};
use crate::policy::{ClientMatch, ClientMatchKind, MatchedRuleKind, PolicyRequest};
use crate::ports::exchange::{TransportFailureClass, UpstreamOutcome};
use crate::resource::{CanonicalDomain, ResourceStaleStatus};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const RESOURCE_REFRESH_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_CONCURRENT_PROBES: usize = 4;
const MAX_PROBE_LEAVES: usize = 8;
const PROBE_RATE_WINDOW: Duration = Duration::from_secs(60);
const MAX_PROBES_PER_USER_WINDOW: usize = 12;

/// 有界诊断执行守卫：限制主动网络探测的全局并发槽位与每用户分钟频次。
pub(crate) struct DiagnosticsGuard {
    probe_slots: Arc<Semaphore>,
    probe_rate: Mutex<HashMap<String, Vec<Instant>>>,
}

impl Default for DiagnosticsGuard {
    fn default() -> Self {
        Self {
            probe_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_PROBES)),
            probe_rate: Mutex::new(HashMap::new()),
        }
    }
}

impl DiagnosticsGuard {
    fn allow_probe(&self, user: &str) -> bool {
        let now = Instant::now();
        let Ok(mut map) = self.probe_rate.lock() else {
            return false;
        };
        map.retain(|_, list| {
            list.retain(|ts| now.duration_since(*ts) < PROBE_RATE_WINDOW);
            !list.is_empty()
        });
        let entries = map.entry(user.to_owned()).or_default();
        if entries.len() >= MAX_PROBES_PER_USER_WINDOW {
            return false;
        }
        entries.push(now);
        true
    }
}

#[derive(Deserialize)]
struct OverviewQueryParams {
    window: Option<String>,
    top: Option<usize>,
    client_group: Option<String>,
    domain_tab: Option<String>,
}

pub(super) fn routes() -> Router<Arc<AuthServices>> {
    Router::new()
        .route("/api/v2/service/overview", get(get_service_overview))
        .route(
            "/api/v2/diagnostics/route-simulate",
            post(post_route_simulate),
        )
        .route(
            "/api/v2/diagnostics/upstream-test",
            post(post_upstream_test),
        )
        .route("/api/v2/resources/refresh", post(post_resources_refresh))
}

async fn get_service_overview(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    Query(params): Query<OverviewQueryParams>,
) -> Response {
    let Some(queries) = &services.queries else {
        return v2_error_response(ErrorCode::ServiceUnavailable, &request_id);
    };
    let (window, span_ms, timeline_bucket_ms) = match params.window.as_deref().unwrap_or("24h") {
        "1h" => ("1h", 3_600_000_u64, 300_000_u64),
        "24h" => ("24h", 86_400_000_u64, 3_600_000_u64),
        "7d" => ("7d", 7 * 86_400_000_u64, 86_400_000_u64),
        "30d" => ("30d", 30 * 86_400_000_u64, 86_400_000_u64),
        _ => return v2_error_response(ErrorCode::InvalidArgument, &request_id),
    };
    let top = params.top.unwrap_or(10).clamp(1, 50);
    let client_group = match params.client_group.as_deref().unwrap_or("client") {
        "client" => "client",
        "ip" => "ip",
        _ => return v2_error_response(ErrorCode::InvalidArgument, &request_id),
    };
    let domain_tab = match params.domain_tab.as_deref().unwrap_or("all") {
        "all" => "all",
        "slow" => "slow",
        "error" => "error",
        _ => return v2_error_response(ErrorCode::InvalidArgument, &request_id),
    };

    let now_ms = unix_millis_now();
    let from_ms = now_ms.saturating_sub(span_ms);
    let deadline = Deadline::new(Instant::now() + Duration::from_secs(5));
    let runtime = queries.coordinator().load();
    let config = runtime.snapshot().config();
    let detail_enabled = config.dns.resolve_log.enable;

    // 客户端名称目录：把历史 matched_client_id 投影为当前配置里的可读客户端名称。
    let mut client_names: HashMap<String, String> = HashMap::new();
    for client in &config.clients {
        let name = client.name.as_str().to_owned();
        for id in &client.client_ids {
            client_names.insert(id.clone(), name.clone());
        }
    }

    let options = crate::storage::DetailOverviewOptions {
        top,
        client_group: client_group.to_owned(),
        domain_tab: domain_tab.to_owned(),
        timeline_bucket_ms,
    };

    let (agg, data_source, detail_status) = if detail_enabled {
        match queries
            .detail_store()
            .aggregate_overview_report(from_ms, now_ms.max(from_ms + 1), &options, deadline)
            .await
        {
            Ok(detail_agg) if detail_agg.total_queries > 0 => (detail_agg, "detail_store", "ready"),
            Ok(empty_agg) => {
                let mem_agg = queries.metrics().realtime_overview(
                    window,
                    now_ms,
                    top,
                    client_group,
                    domain_tab,
                );
                if mem_agg.total_queries > 0 {
                    (mem_agg, "memory_fallback", "ready")
                } else {
                    (empty_agg, "empty", "ready")
                }
            }
            Err(error) => {
                tracing::warn!(
                    event = "service_overview_detail_fallback",
                    request_id = %request_id.0,
                    operation = error.operation(),
                    class = error.class().as_str(),
                    "详情分片聚合失败，已自动回退进程内实时统计"
                );
                let mem_agg = queries.metrics().realtime_overview(
                    window,
                    now_ms,
                    top,
                    client_group,
                    domain_tab,
                );
                let src = if mem_agg.total_queries > 0 {
                    "memory_fallback"
                } else {
                    "empty"
                };
                (mem_agg, src, "degraded")
            }
        }
    } else {
        let mem_agg =
            queries
                .metrics()
                .realtime_overview(window, now_ms, top, client_group, domain_tab);
        let src = if mem_agg.total_queries > 0 {
            "memory_fallback"
        } else {
            "empty"
        };
        (mem_agg, src, "disabled")
    };

    let retention = queries.retention_overview(&services.config_store).await;
    let (detail_bytes, reference_size_bytes) = match retention {
        Some((detail, reference)) => (
            Some(DecimalU64::from(detail)),
            Some(DecimalU64::from(reference)),
        ),
        None => (None, None),
    };

    let total = agg.total_queries;
    let hit_rate = if total > 0 {
        Some(((agg.cache_hits + agg.optimistic_hits) as f64) * 100.0 / (total as f64))
    } else {
        None
    };
    let rcodes = agg
        .rcodes
        .into_iter()
        .map(|(code, count)| OverviewRcodeCount {
            rcode: rcode_label(code).to_owned(),
            count: DecimalU64::from(count),
        })
        .collect();
    let qtypes = agg
        .qtypes
        .into_iter()
        .map(|(qt, count)| OverviewQtypeCount {
            qtype: qtype_label(qt),
            count: DecimalU64::from(count),
        })
        .collect();
    let upstreams = agg
        .upstreams
        .into_iter()
        .map(|item| OverviewUpstreamStat {
            name: item.name,
            queries: DecimalU64::from(item.queries),
            success_rate: if item.queries > 0 {
                (((item.successes as f64) * 100.0 / (item.queries as f64)) * 10.0).round() / 10.0
            } else {
                0.0
            },
            avg_duration_ms: (item.avg_duration_ms * 10.0).round() / 10.0,
        })
        .collect();
    let top_clients = agg
        .top_clients
        .into_iter()
        .map(|item| {
            let configured_name = item
                .matched_client_id
                .as_deref()
                .and_then(|id| client_names.get(id))
                .cloned();
            let configured = configured_name.is_some();
            let display_name = if client_group == "ip" {
                item.client_ip
                    .clone()
                    .unwrap_or_else(|| item.key.trim_start_matches("ip:").to_owned())
            } else {
                configured_name
                    .or_else(|| item.client_ip.clone())
                    .or_else(|| item.matched_client_id.clone())
                    .unwrap_or_else(|| item.key.clone())
            };
            let share = if total > 0 {
                ((item.queries as f64) * 100.0 / (total as f64) * 10.0).round() / 10.0
            } else {
                0.0
            };
            let client_hit = if item.queries > 0 {
                ((item.cache_hits as f64) * 100.0 / (item.queries as f64) * 10.0).round() / 10.0
            } else {
                0.0
            };
            OverviewClientRank {
                key: item.key,
                display_name,
                configured,
                matched_client_id: item.matched_client_id,
                client_ip: item.client_ip,
                queries: DecimalU64::from(item.queries),
                share_percent: share,
                cache_hit_rate: client_hit,
                avg_duration_ms: (item.avg_duration_ms * 10.0).round() / 10.0,
                transports: item.transports,
            }
        })
        .collect();
    let top_domains = agg
        .top_domains
        .into_iter()
        .map(|item| {
            let share = if total > 0 {
                ((item.queries as f64) * 100.0 / (total as f64) * 10.0).round() / 10.0
            } else {
                0.0
            };
            OverviewDomainRank {
                qname: item.qname,
                primary_qtype: qtype_label(item.primary_qtype),
                queries: DecimalU64::from(item.queries),
                share_percent: share,
                upstream_queries: DecimalU64::from(item.upstream_queries),
                error_queries: DecimalU64::from(item.error_queries),
                top_error_rcode: item.top_error_rcode.map(|c| rcode_label(c).to_owned()),
                avg_duration_ms: (item.avg_duration_ms * 10.0).round() / 10.0,
            }
        })
        .collect();
    let timeline = agg
        .timeline
        .into_iter()
        .map(|b| OverviewTimelineBucket {
            bucket_start_ms: b.bucket_start_ms,
            cache_hit: DecimalU64::from(b.cache_hit),
            optimistic_hit: DecimalU64::from(b.optimistic_hit),
            upstream: DecimalU64::from(b.upstream),
            hosts: DecimalU64::from(b.hosts),
            other: DecimalU64::from(b.other),
        })
        .collect();

    Json(ServiceOverview {
        window: window.to_owned(),
        sampled_at_ms: now_ms,
        available: total > 0 || agg.shards_scanned > 0,
        data_source: data_source.to_owned(),
        detail_status: detail_status.to_owned(),
        total_queries: DecimalU64::from(total),
        cache_hit_rate: hit_rate.map(|v| (v * 10.0).round() / 10.0),
        avg_client_response_ms: agg
            .avg_client_response_ms
            .map(|v| (v * 100.0).round() / 100.0),
        avg_upstream_response_ms: agg
            .avg_upstream_response_ms
            .map(|v| (v * 10.0).round() / 10.0),
        upstream_total_queries: DecimalU64::from(agg.upstream_total_queries),
        sources: OverviewSourceBreakdown {
            cache_hit: DecimalU64::from(agg.cache_hits),
            optimistic_hit: DecimalU64::from(agg.optimistic_hits),
            hosts: DecimalU64::from(agg.hosts_hits),
            upstream: DecimalU64::from(agg.upstream_queries),
            other: DecimalU64::from(agg.other_queries),
        },
        transports: OverviewTransportBreakdown {
            udp: DecimalU64::from(agg.transport_udp),
            tcp: DecimalU64::from(agg.transport_tcp),
            doh: DecimalU64::from(agg.transport_doh),
        },
        rcodes,
        qtypes,
        upstreams,
        top_clients,
        top_domains,
        timeline,
        detail_bytes,
        reference_size_bytes,
    })
    .into_response()
}

fn qtype_label(qtype: u16) -> String {
    match qtype {
        1 => "A".to_owned(),
        2 => "NS".to_owned(),
        5 => "CNAME".to_owned(),
        6 => "SOA".to_owned(),
        12 => "PTR".to_owned(),
        15 => "MX".to_owned(),
        16 => "TXT".to_owned(),
        28 => "AAAA".to_owned(),
        33 => "SRV".to_owned(),
        64 => "SVCB".to_owned(),
        65 => "HTTPS".to_owned(),
        255 => "ANY".to_owned(),
        other => format!("TYPE{other}"),
    }
}

/// 纯内存路由干跑：复用当前活跃 `PolicyIndex::evaluate`，不发送任何网络请求。
async fn post_route_simulate(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    payload: Result<Json<RouteSimulateRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Some(response) =
        validate_v2_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    let Ok(Json(req)) = payload else {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    };
    let Some(queries) = &services.queries else {
        return v2_error_response(ErrorCode::ServiceUnavailable, &request_id);
    };
    let qname_raw = req.qname.trim();
    if qname_raw.is_empty() || qname_raw.len() > 253 {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    }
    let Ok(canonical) = CanonicalDomain::parse(qname_raw) else {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    };
    let qtype_str = req
        .qtype
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("A")
        .to_ascii_uppercase();
    if parse_record_type(&qtype_str).is_none() {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    }
    let client_addr = match req
        .client_ip
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match raw.parse::<IpAddr>() {
            Ok(ip) => Some(ip),
            Err(_) => return v2_error_response(ErrorCode::InvalidArgument, &request_id),
        },
        None => None,
    };
    let client_id = req
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(id) = client_id
        && !crate::config::contract::valid_client_id(id)
    {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    }

    let started = Instant::now();
    let runtime = queries.coordinator().load();
    let config = runtime.snapshot().config();
    let Some(core) = runtime.snapshot().policy_core() else {
        return v2_error_response(ErrorCode::ServiceUnavailable, &request_id);
    };

    let listener = match req
        .listener
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(name) => config
            .listeners
            .iter()
            .find(|item| listener_id(item).as_str() == name),
        None => config.listeners.first(),
    };
    let Some(listener) = listener else {
        return v2_error_response(ErrorCode::NotFound, &request_id);
    };
    let listener_cfg_id = listener_id(listener);
    let doh_route = match listener {
        ResolvedListener::Doh { routes, .. } => {
            routes.first().map(|r| RouteId::from(r.path.as_str()))
        }
        _ => None,
    };

    let policy = core.policy();
    let plan = match policy.evaluate(PolicyRequest {
        listener_id: listener_cfg_id,
        doh_route_id: doh_route.as_ref(),
        client_id,
        client_addr,
        client_digest: None,
        qname: Some(&canonical),
    }) {
        Ok(plan) => plan,
        Err(_) => return v2_error_response(ErrorCode::InvalidArgument, &request_id),
    };

    let client = match &plan.client {
        ClientMatch::Matched {
            client: rule,
            kind: ClientMatchKind::ExactId,
        } => SimulatedClient {
            source: "id".to_owned(),
            name: Some(rule.name.as_str().to_owned()),
            client_id: client_id
                .map(str::to_owned)
                .or_else(|| rule.client_ids.first().cloned()),
        },
        ClientMatch::Matched {
            client: rule,
            kind: ClientMatchKind::Cidr { .. },
        } => SimulatedClient {
            source: "ip".to_owned(),
            name: Some(rule.name.as_str().to_owned()),
            client_id: rule.client_ids.first().cloned(),
        },
        ClientMatch::Unknown => SimulatedClient {
            source: "none".to_owned(),
            name: None,
            client_id: None,
        },
    };

    let matched_rule = match &plan.matched_rule {
        Some(rule) => match &rule.kind {
            MatchedRuleKind::ListenerHosts { resource } => SimulatedRule {
                kind: "listener_hosts".to_owned(),
                ordinal: None,
                resource: Some(resource.as_str().to_owned()),
                matcher: None,
            },
            MatchedRuleKind::Hosts { resource } => SimulatedRule {
                kind: "hosts".to_owned(),
                ordinal: Some((rule.ordinal + 1) as u32),
                resource: Some(resource.as_str().to_owned()),
                matcher: None,
            },
            MatchedRuleKind::RuleSet { resource, matcher } => SimulatedRule {
                kind: "rule_set".to_owned(),
                ordinal: Some((rule.ordinal + 1) as u32),
                resource: Some(resource.as_str().to_owned()),
                matcher: Some(format!("{matcher:?}")),
            },
        },
        None => SimulatedRule {
            kind: "default".to_owned(),
            ordinal: None,
            resource: None,
            matcher: None,
        },
    };

    let (target_upstream, target_kind, target_members) = if let Some(hosts_id) = &plan.hosts {
        (
            Some(hosts_id.as_str().to_owned()),
            "hosts_local".to_owned(),
            Vec::new(),
        )
    } else {
        let up_name = plan.upstream.as_str().to_owned();
        let (kind, members) = describe_upstream(config, &plan.upstream);
        (Some(up_name), kind, members)
    };

    let effective_cache = SimulatedCache {
        enabled: plan.cache.is_enabled(),
        optimistic: plan.cache.optimistic_answer_ttl().is_some(),
    };
    let effective_ttl = SimulatedTtl {
        enabled: plan.ttl_override.enabled,
        min: plan.ttl_override.min.map(format_duration),
        max: plan.ttl_override.max.map(format_duration),
        source: map_value_origin(plan.ttl_override.source),
    };
    let effective_ecs = SimulatedEcs {
        mode: map_ecs_mode(plan.edns_client_subnet.mode),
        custom_ip: plan.edns_client_subnet.custom_ip.map(|ip| ip.to_string()),
        source: map_ecs_source(plan.edns_client_subnet.source),
    };

    Json(RouteSimulateResult {
        qname: canonical.as_str().to_owned(),
        qtype: qtype_str,
        listener: listener_cfg_id.as_str().to_owned(),
        client,
        strategy: plan.strategy.id.as_str().to_owned(),
        matched_rule,
        target_upstream,
        target_kind,
        target_members,
        effective_cache,
        effective_ttl,
        effective_ecs,
        duration_us: started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,
    })
    .into_response()
}

/// 主动上游连通性测速：受并发槽位、每用户限流与 5s 超时保护，不写缓存与解析历史。
async fn post_upstream_test(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    Extension(session): Extension<SessionView>,
    headers: HeaderMap,
    payload: Result<Json<UpstreamTestRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Some(response) =
        validate_v2_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    let Ok(Json(req)) = payload else {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    };
    let Some(queries) = &services.queries else {
        return v2_error_response(ErrorCode::ServiceUnavailable, &request_id);
    };
    if !services.diagnostics.allow_probe(&session.user.name) {
        return v2_error_response(ErrorCode::RateLimited, &request_id);
    }
    let Ok(_permit) = Arc::clone(&services.diagnostics.probe_slots).try_acquire_owned() else {
        return v2_error_response(ErrorCode::RateLimited, &request_id);
    };

    let upstream_name = req.upstream_name.trim();
    if upstream_name.is_empty() || upstream_name.len() > 128 {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    }
    let qname_raw = req
        .qname
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("example.com");
    let qtype_str = req
        .qtype
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("A")
        .to_ascii_uppercase();
    let Some(record_type) = parse_record_type(&qtype_str) else {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    };
    let Ok(dns_name) = Name::from_str(qname_raw) else {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    };
    let mut query_msg = Message::new(0, MessageType::Query, OpCode::Query);
    query_msg.metadata.recursion_desired = true;
    query_msg.add_query(DnsQuery::query(dns_name, record_type));
    let Ok(canonical_query) = CanonicalQuery::from_message(query_msg) else {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    };

    let runtime = queries.coordinator().load();
    let config = runtime.snapshot().config();
    let Some(core) = runtime.snapshot().policy_core() else {
        return v2_error_response(ErrorCode::ServiceUnavailable, &request_id);
    };
    let Ok(target_id) = ConfigId::new(upstream_name) else {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    };
    let leaves = collect_probe_leaves(config, &target_id);
    if leaves.is_empty() {
        return v2_error_response(ErrorCode::NotFound, &request_id);
    }

    let rev = runtime.revision();
    let mut handles = Vec::with_capacity(leaves.len());
    for (leaf_id, kind) in leaves {
        let Some(exchange) = core.direct_exchange(&leaf_id) else {
            continue;
        };
        let query = canonical_query.clone();
        handles.push(tokio::spawn(async move {
            let started = Instant::now();
            let now = Instant::now();
            let deadline = Deadline::new(now + PROBE_TIMEOUT);
            let ctx = RequestContext {
                meta: RequestMeta {
                    completion: RequestTrace::default(),
                    request_id: DnsRequestId(0),
                    trace_id: None,
                    received_at: now,
                    received_at_utc: SystemTime::now(),
                    deadline,
                    cancellation: Cancellation::new(),
                    connection_id: None,
                    stream_id: None,
                    listener_id: ListenerId::from("management-probe"),
                    route_id: None,
                    original_dns_id: None,
                },
                client: ClientIdentity {
                    peer_addr: Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
                    client_addr: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                    client_id: None,
                },
                transport: TransportCapabilities {
                    class: TransportClass::Multiplexed,
                    cache_compatibility: CacheCompatibilityKey(0),
                },
                runtime_revision: rev,
            };
            let outcome =
                tokio::time::timeout(PROBE_TIMEOUT, exchange.exchange(&query, &ctx)).await;
            let rtt_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            match outcome {
                Ok(UpstreamOutcome::Response(response)) => {
                    let msg = response.as_message();
                    let rcode = format!("{}", msg.response_code);
                    let answers = msg
                        .answers
                        .iter()
                        .take(8)
                        .map(|rr| DnsAnswer {
                            name: rr.name.to_utf8(),
                            r#type: rr.record_type().to_string(),
                            ttl_seconds: rr.ttl,
                            data: rr.data.to_string(),
                        })
                        .collect();
                    UpstreamProbeItem {
                        name: leaf_id.as_str().to_owned(),
                        kind,
                        status: ProbeStatus::Ok,
                        rtt_ms,
                        rcode: Some(rcode),
                        answers,
                        diagnostic: None,
                    }
                }
                Ok(UpstreamOutcome::TransportFailure(failure)) => {
                    let status = if failure.class == TransportFailureClass::Timeout {
                        ProbeStatus::Timeout
                    } else {
                        ProbeStatus::Error
                    };
                    UpstreamProbeItem {
                        name: leaf_id.as_str().to_owned(),
                        kind,
                        status,
                        rtt_ms,
                        rcode: None,
                        answers: Vec::new(),
                        diagnostic: Some(transport_failure_diagnostic(
                            leaf_id.as_str(),
                            failure.class,
                        )),
                    }
                }
                Ok(UpstreamOutcome::Cancelled(_)) | Err(_) => UpstreamProbeItem {
                    name: leaf_id.as_str().to_owned(),
                    kind,
                    status: ProbeStatus::Timeout,
                    rtt_ms,
                    rcode: None,
                    answers: Vec::new(),
                    diagnostic: Some(
                        Diagnostic::new(
                            "upstream_probe",
                            "PROBE_TIMEOUT",
                            "上游探测超过 5 秒未响应。",
                        )
                        .with_resource(leaf_id.as_str()),
                    ),
                },
            }
        }));
    }

    let mut items = Vec::with_capacity(handles.len());
    for handle in handles {
        if let Ok(item) = handle.await {
            items.push(item);
        }
    }

    Json(UpstreamTestResult {
        upstream_name: upstream_name.to_owned(),
        qname: qname_raw.to_owned(),
        qtype: qtype_str,
        tested_at_ms: unix_millis_now(),
        items,
    })
    .into_response()
}

/// 手动按需刷新 Hosts / 规则集资源；复用 `ActiveRuntime::refresh_resource` 单资源防重入锁。
async fn post_resources_refresh(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    payload: Result<Json<ResourceRefreshRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Some(response) =
        validate_v2_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    let Ok(Json(req)) = payload else {
        return v2_error_response(ErrorCode::InvalidArgument, &request_id);
    };
    let Some(queries) = &services.queries else {
        return v2_error_response(ErrorCode::ServiceUnavailable, &request_id);
    };

    let runtime = queries.coordinator().load();
    let config = runtime.snapshot().config();
    let worker_ids: BTreeSet<String> = runtime
        .resource_worker_ids()
        .into_iter()
        .map(|id| id.as_str().to_owned())
        .collect();

    let candidates: Vec<ConfigId> = match req.module {
        RefreshModule::Hosts => config
            .hosts
            .iter()
            .map(hosts_id)
            .filter(|id| worker_ids.contains(id.as_str()))
            .collect(),
        RefreshModule::RuleSet => config
            .rule_sets
            .iter()
            .map(rule_set_id)
            .filter(|id| worker_ids.contains(id.as_str()))
            .collect(),
    };

    let targets: Vec<ConfigId> = match req.name.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        Some(target) => {
            let Some(found) = candidates.into_iter().find(|id| id.as_str() == target) else {
                return v2_error_response(ErrorCode::NotFound, &request_id);
            };
            vec![found]
        }
        None => candidates,
    };

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut items = Vec::with_capacity(targets.len());
    for id in targets {
        let started = Instant::now();
        let deadline = Deadline::new(Instant::now() + RESOURCE_REFRESH_TIMEOUT);
        let result = runtime
            .refresh_resource(&id, now_secs, deadline, Cancellation::new())
            .await;
        let duration_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let current_cond = runtime.snapshot().resources().lookup(&id).map_or(
            ResourceCondition::Unavailable,
            |snap| match snap.stale_status() {
                ResourceStaleStatus::Fresh => ResourceCondition::Ready,
                ResourceStaleStatus::Stale => ResourceCondition::Stale,
            },
        );
        match result {
            Ok(_) => items.push(ResourceRefreshItem {
                name: id.as_str().to_owned(),
                condition: ResourceCondition::Ready,
                refreshed: true,
                busy: false,
                duration_ms,
                diagnostic: None,
            }),
            Err(error) => {
                let diag = error.diagnostic();
                let busy = diag.code == "RESOURCE_REFRESH_BUSY" || diag.code == "OPERATION_BUSY";
                items.push(ResourceRefreshItem {
                    name: id.as_str().to_owned(),
                    condition: current_cond,
                    refreshed: false,
                    busy,
                    duration_ms,
                    diagnostic: Some(diag),
                });
            }
        }
    }

    Json(ResourceRefreshResult {
        module: req.module,
        items,
    })
    .into_response()
}

fn describe_upstream(
    config: &crate::config::resolve::ResolvedConfig,
    id: &ConfigId,
) -> (String, Vec<String>) {
    let Some(upstream) = config.upstreams.iter().find(|u| match u {
        ResolvedUpstream::Hosts { id: u_id, .. }
        | ResolvedUpstream::Doh { id: u_id, .. }
        | ResolvedUpstream::Group { id: u_id, .. } => u_id == id,
    }) else {
        return ("unknown".to_owned(), Vec::new());
    };
    match upstream {
        ResolvedUpstream::Hosts { .. } => ("hosts".to_owned(), Vec::new()),
        ResolvedUpstream::Doh { .. } => ("doh".to_owned(), Vec::new()),
        ResolvedUpstream::Group {
            upstreams,
            fallbacks,
            ..
        } => {
            let mut members: Vec<String> = upstreams
                .iter()
                .map(|m| m.name.as_str().to_owned())
                .collect();
            for m in fallbacks {
                members.push(format!("{} (fallback)", m.name.as_str()));
            }
            ("group".to_owned(), members)
        }
    }
}

fn collect_probe_leaves(
    config: &crate::config::resolve::ResolvedConfig,
    root: &ConfigId,
) -> Vec<(ConfigId, String)> {
    let mut visited = BTreeSet::new();
    let mut output = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(id) = stack.pop() {
        if output.len() >= MAX_PROBE_LEAVES || !visited.insert(id.as_str().to_owned()) {
            continue;
        }
        let Some(upstream) = config.upstreams.iter().find(|u| match u {
            ResolvedUpstream::Hosts { id: u_id, .. }
            | ResolvedUpstream::Doh { id: u_id, .. }
            | ResolvedUpstream::Group { id: u_id, .. } => u_id == &id,
        }) else {
            continue;
        };
        match upstream {
            ResolvedUpstream::Doh { .. } => output.push((id, "doh".to_owned())),
            ResolvedUpstream::Hosts { .. } => output.push((id, "hosts".to_owned())),
            ResolvedUpstream::Group {
                upstreams,
                fallbacks,
                ..
            } => {
                for m in fallbacks.iter().rev() {
                    stack.push(m.name.clone());
                }
                for m in upstreams.iter().rev() {
                    stack.push(m.name.clone());
                }
            }
        }
    }
    output
}

fn listener_id(listener: &ResolvedListener) -> &ConfigId {
    match listener {
        ResolvedListener::Udp { id, .. }
        | ResolvedListener::Tcp { id, .. }
        | ResolvedListener::Doh { id, .. } => id,
    }
}

fn hosts_id(resource: &ResolvedHostsResource) -> ConfigId {
    match resource {
        ResolvedHostsResource::Const { id, .. } | ResolvedHostsResource::File { id, .. } => {
            id.clone()
        }
    }
}

fn rule_set_id(resource: &ResolvedRuleSet) -> ConfigId {
    match resource {
        ResolvedRuleSet::Const { id, .. }
        | ResolvedRuleSet::File { id, .. }
        | ResolvedRuleSet::Remote { id, .. } => id.clone(),
    }
}

fn transport_failure_diagnostic(resource: &str, class: TransportFailureClass) -> Diagnostic {
    let (code, message) = match class {
        TransportFailureClass::Timeout => ("UPSTREAM_TIMEOUT", "上游连接或应答超时。"),
        TransportFailureClass::Tls => ("UPSTREAM_TLS_ERROR", "上游 TLS 握手失败。"),
        TransportFailureClass::Proxy => ("UPSTREAM_PROXY_ERROR", "上游出站代理连接失败。"),
        TransportFailureClass::DnsBootstrap => {
            ("UPSTREAM_BOOTSTRAP_ERROR", "上游 Bootstrap 解析失败。")
        }
        TransportFailureClass::HttpStatus => {
            ("UPSTREAM_HTTP_STATUS", "上游 DoH 返回非 2xx 状态码。")
        }
        TransportFailureClass::Connect => ("UPSTREAM_CONNECT_ERROR", "无法建立到上游的网络连接。"),
        _ => ("UPSTREAM_EXCHANGE_FAILED", "上游探测未能完成。"),
    };
    Diagnostic::new("upstream_probe", code, message).with_resource(resource)
}

fn parse_record_type(raw: &str) -> Option<RecordType> {
    if let Some(rest) = raw.strip_prefix("TYPE") {
        let code: u16 = rest.parse().ok()?;
        return Some(RecordType::from(code));
    }
    match raw {
        "A" => Some(RecordType::A),
        "AAAA" => Some(RecordType::AAAA),
        "CNAME" => Some(RecordType::CNAME),
        "HTTPS" => Some(RecordType::HTTPS),
        "SVCB" => Some(RecordType::SVCB),
        "TXT" => Some(RecordType::TXT),
        "MX" => Some(RecordType::MX),
        "NS" => Some(RecordType::NS),
        "SRV" => Some(RecordType::SRV),
        "PTR" => Some(RecordType::PTR),
        "SOA" => Some(RecordType::SOA),
        "CAA" => Some(RecordType::CAA),
        _ => None,
    }
}

fn rcode_label(code: u8) -> &'static str {
    match ResponseCode::from_low(code) {
        ResponseCode::NoError => "NOERROR",
        ResponseCode::FormErr => "FORMERR",
        ResponseCode::ServFail => "SERVFAIL",
        ResponseCode::NXDomain => "NXDOMAIN",
        ResponseCode::NotImp => "NOTIMP",
        ResponseCode::Refused => "REFUSED",
        _ => "OTHER",
    }
}

fn map_value_origin(source: ValueSource) -> ValueOrigin {
    match source {
        ValueSource::Default => ValueOrigin::Default,
        ValueSource::Global => ValueOrigin::Global,
        ValueSource::Strategy => ValueOrigin::Strategy,
        ValueSource::Client => ValueOrigin::Client,
        ValueSource::Upstream | ValueSource::Rule => ValueOrigin::Explicit,
    }
}

fn map_ecs_mode(mode: EcsMode) -> EcsPolicyMode {
    match mode {
        EcsMode::Disabled => EcsPolicyMode::Disabled,
        EcsMode::Client => EcsPolicyMode::Client,
        EcsMode::Custom => EcsPolicyMode::Custom,
        EcsMode::ClientOrCustom => EcsPolicyMode::ClientOrCustom,
    }
}

fn map_ecs_source(source: ValueSource) -> EcsPolicySource {
    match source {
        ValueSource::Default => EcsPolicySource::Default,
        ValueSource::Global => EcsPolicySource::Global,
        ValueSource::Upstream => EcsPolicySource::Upstream,
        ValueSource::Client => EcsPolicySource::Client,
        ValueSource::Strategy => EcsPolicySource::Strategy,
        ValueSource::Rule => EcsPolicySource::Rule,
    }
}

fn unix_millis_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}
