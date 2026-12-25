use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use hickory_proto::op::{Message, MessageType, OpCode, Query};
use hickory_proto::rr::rdata::opt::{EdnsCode, EdnsOption};
use hickory_proto::rr::rdata::{A, HTTPS, SVCB};
use hickory_proto::rr::{Name, RData, Record, RecordType};

use crate::cache::{CacheCommitOutcome, CacheLookup};
use crate::config::resolve::ResolvedUpstream;
use crate::config::{ConfigV2Loader, LoadOptions};
use crate::dns::{
    CacheCompatibilityKey, Cancellation, CanonicalQuery, CanonicalResponse, ClientId, CoreOutcome,
    Deadline, DnsCore, DnsRequest, ListenerId, RequestContext, RequestId, RequestMeta,
    RuntimeRevision, TransportCapabilities, TransportClass,
};
use crate::ports::cache::{CacheCondition, CacheWriteOutcome};
use crate::ports::exchange::{ConnectorId, UpstreamOutcome};
use crate::ports::storage::StatsSource;
use crate::ports::telemetry::CacheStatus;
use crate::ports::{PortError, PortFuture};
use crate::resource::CanonicalDomain;
use crate::upstream::{
    DohHttpRequest, DohHttpResponseOwned, DohHttpTransport, UpstreamAttempt, UpstreamRegistry,
};

use super::*;

const GLOBAL_ECS: &str = "203.0.113.0/24";
const MEMBER_ECS: &str = "198.51.100.0/24";

#[derive(Clone, Debug)]
struct WireObservation {
    query: Message,
}

struct RecordingDohTransport {
    calls: AtomicUsize,
    wires: Mutex<Vec<WireObservation>>,
    answer_octet: u8,
}

impl RecordingDohTransport {
    fn new(answer_octet: u8) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            wires: Mutex::new(Vec::new()),
            answer_octet,
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::Acquire)
    }

    fn wires(&self) -> Vec<WireObservation> {
        self.wires.lock().unwrap().clone()
    }
}

impl DohHttpTransport for RecordingDohTransport {
    fn post<'a>(
        &'a self,
        request: DohHttpRequest,
        _deadline: Deadline,
        _cancellation: &'a Cancellation,
    ) -> PortFuture<'a, Result<DohHttpResponseOwned, PortError>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        let message = Message::from_vec(request.body()).expect("recorded DoH request must be DNS");
        self.wires.lock().unwrap().push(WireObservation {
            query: message.clone(),
        });
        let query = CanonicalQuery::from_message(message.clone()).unwrap();
        let data = match query.question().query_type() {
            RecordType::A => RData::A(A(std::net::Ipv4Addr::new(192, 0, 2, self.answer_octet))),
            RecordType::HTTPS => RData::HTTPS(HTTPS(SVCB::new(1, Name::root(), Vec::new()))),
            other => panic!("unsupported regression-test qtype: {other:?}"),
        };
        let mut response = CanonicalResponse::response_with_answers(
            &query,
            [Record::from_rdata(
                query.question().name().clone(),
                30,
                data,
            )],
        )
        .unwrap()
        .as_message()
        .clone();
        response.metadata.id = message.metadata.id;
        let body = response.to_vec().unwrap();
        Box::pin(async move {
            Ok(DohHttpResponseOwned {
                status: 200,
                content_type: Some("application/dns-message".to_owned()),
                body,
            })
        })
    }
}

#[derive(Clone, Copy)]
enum EcsSpec<'a> {
    Inherit,
    Disabled,
    Client,
    Custom(&'a str),
    ClientOrCustom(&'a str),
}

impl EcsSpec<'_> {
    fn yaml(self, indent: &str) -> String {
        match self {
            Self::Inherit => String::new(),
            Self::Disabled => format!("{indent}edns_client_subnet:\n{indent}  mode: disabled\n"),
            Self::Client => format!("{indent}edns_client_subnet:\n{indent}  mode: client\n"),
            Self::Custom(cidr) => format!(
                "{indent}edns_client_subnet:\n{indent}  mode: custom\n{indent}  custom_ip: {cidr}\n"
            ),
            Self::ClientOrCustom(cidr) => format!(
                "{indent}edns_client_subnet:\n{indent}  mode: client_or_custom\n{indent}  custom_ip: {cidr}\n"
            ),
        }
    }
}

struct Fixture<'a> {
    name: &'a str,
    global_ecs: EcsSpec<'a>,
    upstreams: String,
    default_upstream: &'a str,
    strategy_ecs: EcsSpec<'a>,
    rules: String,
    rule_sets: String,
    clients: String,
}

fn doh(name: &str, host: &str, ecs: EcsSpec<'_>) -> String {
    format!(
        "  - type: doh\n    name: {name}\n    address: http://{host}/dns-query\n    connect_ip: 192.0.2.44\n{}",
        ecs.yaml("    ")
    )
}

fn group(name: &str, upstreams: &[&str], fallbacks: &[&str], mode: &str) -> String {
    let members = upstreams
        .iter()
        .map(|name| format!("      - name: {name}\n        weight: 1\n"))
        .collect::<String>();
    let fallback = if fallbacks.is_empty() {
        String::new()
    } else {
        let members = fallbacks
            .iter()
            .map(|name| format!("      - name: {name}\n        weight: 1\n"))
            .collect::<String>();
        format!(
            "    fallbacks:\n{members}    fallback_upstream_mode: failover\n    fallback_timeout: 1s\n"
        )
    };
    format!(
        "  - type: group\n    name: {name}\n    upstreams:\n{members}    upstream_mode: {mode}\n    timeout: 1s\n{fallback}"
    )
}

fn load_fixture(fixture: Fixture<'_>) -> Arc<crate::config::ResolvedConfig> {
    let work_path = crate::config::test_support::absolute_path(fixture.name);
    let global_ecs = fixture.global_ecs.yaml("  ");
    let strategy_ecs = fixture.strategy_ecs.yaml("    ");
    let rules = if fixture.rules.is_empty() {
        "      - hosts: unused-hosts\n".to_owned()
    } else {
        fixture.rules
    };
    let rule_sets = if fixture.rule_sets.is_empty() {
        "rule_set: []\n".to_owned()
    } else {
        format!("rule_set:\n{}", fixture.rule_sets)
    };
    let clients = if fixture.clients.is_empty() {
        "clients: []\n".to_owned()
    } else {
        format!("clients:\n{}", fixture.clients)
    };
    let source = format!(
        r#"version: 2
work:
  path: {work_path}
  rules_path: ./rules
database:
  type: sqlite
  path: ./data.sqlite
  records_path: ./queries
logs:
  enable: false
  level: info
  path: ./fluxdns.log
webui:
  enable: false
  address: 127.0.0.1
  port: 8080
  users: []
dns:
  cache:
    enabled: true
    memory:
      max_size_bytes: 67108864
    failure_ttl: 5s
    optimistic:
      enabled: true
      answer_ttl: 7s
      max_age: 1h
{global_ecs}listener:
  - type: udp
    name: dns
    addresses: [127.0.0.1]
    port: 5302
    strategy: default
upstreams:
{upstreams}hosts:
  - type: const
    name: unused-hosts
    format: hosts
    hosts: "192.0.2.99 unused.example"
{rule_sets}strategy:
  - name: default
    rules:
{rules}    default_upstream: {default_upstream}
{strategy_ecs}{clients}"#,
        upstreams = fixture.upstreams,
        default_upstream = fixture.default_upstream,
    );
    ConfigV2Loader::new(LoadOptions::default().without_snapshot())
        .load_str(&source)
        .unwrap_or_else(|error| panic!("{} fixture must load: {error:?}", fixture.name))
        .resolved
}

fn direct_upstreams(config: &crate::config::ResolvedConfig) -> Vec<ResolvedUpstream> {
    config
        .upstreams
        .iter()
        .filter(|upstream| {
            matches!(
                upstream,
                ResolvedUpstream::Doh { .. } | ResolvedUpstream::Hosts { .. }
            )
        })
        .cloned()
        .collect()
}

fn core_with_transport(
    config: &crate::config::ResolvedConfig,
    transport: Arc<RecordingDohTransport>,
) -> Arc<PolicyDnsCore> {
    let registry =
        UpstreamRegistry::from_resolved_with_doh_transport(&direct_upstreams(config), transport)
            .unwrap();
    Arc::new(PolicyDnsCore::from_config_with_registry(config, 42, registry).unwrap())
}

fn request(name: &str, record_type: RecordType) -> DnsRequest {
    let mut message = Message::new(7, MessageType::Query, OpCode::Query);
    message.add_query(Query::query(Name::from_str(name).unwrap(), record_type));
    let query = CanonicalQuery::from_message(message).unwrap();
    let now = Instant::now();
    DnsRequest {
        query,
        context: RequestContext {
            meta: RequestMeta {
                completion: Default::default(),
                request_id: RequestId(1),
                trace_id: None,
                received_at: now,
                received_at_utc: SystemTime::now(),
                deadline: Deadline::new(now + Duration::from_secs(30)),
                cancellation: Cancellation::new(),
                connection_id: None,
                stream_id: None,
                listener_id: ListenerId::from("dns"),
                route_id: None,
                original_dns_id: Some(7),
            },
            client: crate::dns::ClientIdentity {
                peer_addr: Some(SocketAddr::from(([192, 0, 2, 10], 5300))),
                client_addr: Some(IpAddr::from([192, 0, 2, 10])),
                client_id: None,
            },
            transport: TransportCapabilities {
                class: TransportClass::Datagram,
                cache_compatibility: CacheCompatibilityKey(1),
            },
            runtime_revision: RuntimeRevision(1),
        },
    }
}

fn request_with_ecs(name: &str, subnet: &str) -> DnsRequest {
    let mut request = request(name, RecordType::A);
    let network: ipnet::IpNet = subnet.parse().unwrap();
    let prefix = network.prefix_len();
    request.query = request.query.with_edns_client_subnet(Some(
        hickory_proto::rr::rdata::opt::ClientSubnet::new(network.addr(), prefix, 0),
    ));
    request
}

fn plan_for(core: &PolicyDnsCore, request: &DnsRequest) -> crate::policy::ResolutionPlan {
    let qname = CanonicalDomain::parse(&request.query.question().name().to_ascii()).unwrap();
    core.policy()
        .evaluate(crate::policy::PolicyRequest {
            listener_id: &ConfigId::new("dns").unwrap(),
            doh_route_id: None,
            client_id: request
                .context
                .client
                .client_id
                .as_ref()
                .map(|value| value.as_str()),
            client_addr: request.context.client.client_addr,
            client_digest: None,
            qname: Some(&qname),
        })
        .unwrap()
}

async fn resolve_and_commit(
    core: &PolicyDnsCore,
    request: &DnsRequest,
) -> crate::dns::DnsResolutionObservation {
    let mut completion = core.resolve_with_completion(request).await;
    let CoreOutcome::Response(response) = completion.result.unwrap() else {
        panic!("expected DNS response");
    };
    assert!(
        response
            .ttl()
            .min_ttl
            .is_some_and(|ttl| ttl > 0 && ttl <= 30)
    );
    if let Some(candidate) = completion.cache_commit.take() {
        assert_eq!(
            candidate.commit(Duration::from_secs(1)).await,
            CacheCommitOutcome::Stored
        );
    }
    completion
        .observation
        .expect("policy observation is required")
}

fn assert_upstream(observation: &crate::dns::DnsResolutionObservation, status: CacheStatus) {
    assert_eq!(observation.source, StatsSource::Upstream);
    assert_eq!(observation.cache_status, status);
}

fn assert_fresh(observation: &crate::dns::DnsResolutionObservation) {
    assert_eq!(observation.source, StatsSource::Cache);
    assert_eq!(observation.cache_status, CacheStatus::Fresh);
}

fn wire_ecs(message: &Message) -> Option<(IpAddr, u8)> {
    match message
        .edns
        .as_ref()
        .and_then(|edns| edns.option(EdnsCode::Subnet))
    {
        Some(EdnsOption::Subnet(subnet)) => Some((subnet.addr(), subnet.source_prefix())),
        _ => None,
    }
}

async fn cache_record(
    core: &PolicyDnsCore,
    key: &crate::ports::cache::CacheKey,
) -> crate::ports::cache::CacheRecord {
    match core
        .cache()
        .lookup(key, Deadline::new(Instant::now() + Duration::from_secs(1)))
        .await
        .unwrap()
    {
        CacheLookup::Fresh(record)
        | CacheLookup::Stale { record, .. }
        | CacheLookup::Expired(record) => record,
        other => panic!("expected cache record, got {other:?}"),
    }
}

async fn force_stale(
    core: &PolicyDnsCore,
    key: &crate::ports::cache::CacheKey,
) -> crate::ports::cache::CacheRecord {
    let record = cache_record(core, key).await;
    let now = Instant::now();
    let stale = Arc::new(crate::ports::cache::CacheEntry {
        response: record.entry.response.clone(),
        upstream: record.entry.upstream.clone(),
        inserted_at: now - Duration::from_secs(31),
        expires_at: now - Duration::from_millis(1),
        stale_until: Some(now + Duration::from_secs(30)),
        response_class: record.entry.response_class,
        producer_revision: record.entry.producer_revision,
        quality: record.entry.quality,
        checksum: record.entry.checksum,
        format_version: record.entry.format_version,
    });
    let version = match core
        .cache()
        .store()
        .compare_and_swap(
            key.clone(),
            CacheCondition::Version(record.version),
            stale,
            Deadline::new(Instant::now() + Duration::from_secs(1)),
        )
        .await
        .unwrap()
    {
        CacheWriteOutcome::Replaced(version) => version,
        other => panic!("forcing stale entry must replace the record: {other:?}"),
    };
    let updated = cache_record(core, key).await;
    assert_eq!(updated.version, version);
    updated
}

/// 把现有条目改成「TTL 已过期且不可乐观返回」，用于验证 `Expired` 分支。
///
/// `stale_until` 保持 `None`，等价于乐观缓存未启用时准入的条目；调用方必须用关闭 optimistic 的
/// 配置构造 core，否则该状态与准入规则不一致（乐观开启时准入必然写入 stale 窗口）。
async fn force_expired(
    core: &PolicyDnsCore,
    key: &crate::ports::cache::CacheKey,
) -> crate::ports::cache::CacheRecord {
    let record = cache_record(core, key).await;
    let now = Instant::now();
    let expired = Arc::new(crate::ports::cache::CacheEntry {
        response: record.entry.response.clone(),
        upstream: record.entry.upstream.clone(),
        inserted_at: now - Duration::from_secs(31),
        expires_at: now - Duration::from_millis(1),
        stale_until: None,
        response_class: record.entry.response_class,
        producer_revision: record.entry.producer_revision,
        quality: record.entry.quality,
        checksum: record.entry.checksum,
        format_version: record.entry.format_version,
    });
    let version = match core
        .cache()
        .store()
        .compare_and_swap(
            key.clone(),
            CacheCondition::Version(record.version),
            expired,
            Deadline::new(Instant::now() + Duration::from_secs(1)),
        )
        .await
        .unwrap()
    {
        CacheWriteOutcome::Replaced(version) => version,
        other => panic!("forcing expired entry must replace the record: {other:?}"),
    };
    let updated = cache_record(core, key).await;
    assert_eq!(updated.version, version);
    updated
}

fn publish_current(core: &Arc<PolicyDnsCore>, revision: u64) -> Arc<RuntimeCoreCell> {
    let cell = Arc::new(RuntimeCoreCell::default());
    core.attach_runtime_cell(Arc::clone(&cell));
    cell.publish(Some(Arc::new(RuntimeCoreTarget {
        core: Arc::clone(core),
        revision: RuntimeRevision(revision),
    })));
    cell
}

async fn drain(core: &PolicyDnsCore) {
    tokio::time::timeout(
        Duration::from_secs(5),
        core.finalizer_owner().wait_idle_for_test(),
    )
    .await
    .expect("finalizer drain must stay bounded");
}

fn positive_response(request: &DnsRequest, octet: u8) -> CanonicalResponse {
    CanonicalResponse::response_with_answers(
        &request.query,
        [Record::from_rdata(
            request.query.question().name().clone(),
            30,
            RData::A(A(std::net::Ipv4Addr::new(192, 0, 2, octet))),
        )],
    )
    .unwrap()
}

fn equivalent_group_fixture(
    name: &'static str,
    global: &str,
    member: &str,
) -> Arc<crate::config::ResolvedConfig> {
    let fallback_ecs = if global == member {
        EcsSpec::Inherit
    } else {
        EcsSpec::Custom(member)
    };
    let upstreams = [
        doh("primary", "primary.example.test", EcsSpec::Custom(member)),
        doh("inherited", "inherited.example.test", fallback_ecs),
        group("inner-a", &["primary"], &[], "failover"),
        group("inner-b", &["primary"], &[], "failover"),
        group("group", &["inner-a", "inner-b"], &["inherited"], "failover"),
    ]
    .concat();
    load_fixture(Fixture {
        name,
        global_ecs: EcsSpec::Custom(global),
        upstreams,
        default_upstream: "group",
        strategy_ecs: EcsSpec::Inherit,
        rules: String::new(),
        rule_sets: String::new(),
        clients: String::new(),
    })
}

#[tokio::test]
async fn equivalent_group_ecs_is_cached_for_a_and_https_through_nested_duplicate_members() {
    let config = equivalent_group_fixture("policy-cache-equivalent", GLOBAL_ECS, GLOBAL_ECS);
    let transport = Arc::new(RecordingDohTransport::new(11));
    let core = core_with_transport(&config, Arc::clone(&transport));

    for (index, qtype) in [RecordType::A, RecordType::HTTPS].into_iter().enumerate() {
        let request = request("equivalent.example.", qtype);
        let first = resolve_and_commit(&core, &request).await;
        assert_upstream(&first, CacheStatus::Miss);
        let second = resolve_and_commit(&core, &request).await;
        assert_fresh(&second);
        assert_eq!(transport.calls(), index + 1);
        let CoreOutcome::Response(response) = core.resolve(&request).await.unwrap() else {
            panic!("cached answer must remain a response");
        };
        assert!(matches!(response.ttl().min_ttl, Some(29 | 30)));
    }

    assert_eq!(transport.calls(), 2);
    assert!(
        transport
            .wires()
            .iter()
            .all(|wire| wire_ecs(&wire.query) == Some((IpAddr::from([203, 0, 113, 0]), 24)))
    );
}

#[tokio::test]
async fn uniform_member_ecs_different_from_global_drives_wire_and_cache_key() {
    let config = equivalent_group_fixture("policy-cache-member-key", GLOBAL_ECS, MEMBER_ECS);
    let transport = Arc::new(RecordingDohTransport::new(12));
    let core = core_with_transport(&config, Arc::clone(&transport));
    let request = request("member-key.example.", RecordType::A);
    let plan = plan_for(&core, &request);
    let key = cache_key(&core, &plan, &request).expect("uniform member query must have a key");

    assert_upstream(
        &resolve_and_commit(&core, &request).await,
        CacheStatus::Miss,
    );
    assert_fresh(&resolve_and_commit(&core, &request).await);
    assert!(matches!(
        core.cache()
            .lookup(&key, request.context.meta.deadline)
            .await
            .unwrap(),
        CacheLookup::Fresh(_)
    ));
    assert_eq!(transport.calls(), 1);
    assert_eq!(
        wire_ecs(&transport.wires()[0].query),
        Some((IpAddr::from([198, 51, 100, 0]), 24))
    );
}

#[tokio::test]
async fn heterogeneous_fallback_and_normalized_client_ecs_are_cached() {
    for (label, fallback) in [
        ("custom", EcsSpec::Custom("192.0.2.0/24")),
        ("disabled", EcsSpec::Disabled),
    ] {
        let upstreams = [
            doh(
                "primary",
                "primary.example.test",
                EcsSpec::Custom(MEMBER_ECS),
            ),
            doh("fallback", "fallback.example.test", fallback),
            group("group", &["primary"], &["fallback"], "failover"),
        ]
        .concat();
        let config = load_fixture(Fixture {
            name: if label == "custom" {
                "policy-cache-fallback-custom"
            } else {
                "policy-cache-fallback-disabled"
            },
            global_ecs: EcsSpec::Custom(GLOBAL_ECS),
            upstreams,
            default_upstream: "group",
            strategy_ecs: EcsSpec::Inherit,
            rules: String::new(),
            rule_sets: String::new(),
            clients: String::new(),
        });
        let transport = Arc::new(RecordingDohTransport::new(13));
        let core = core_with_transport(&config, Arc::clone(&transport));
        let request = request("heterogeneous.example.", RecordType::A);
        let mut first = core.resolve_with_completion(&request).await;
        assert_upstream(first.observation.as_ref().unwrap(), CacheStatus::Miss);
        let follower = core.resolve_with_completion(&request);
        tokio::pin!(follower);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut follower)
                .await
                .is_err()
        );
        assert_eq!(
            first
                .cache_commit
                .take()
                .unwrap()
                .commit(Duration::from_secs(1))
                .await,
            CacheCommitOutcome::Stored
        );
        assert_fresh(follower.await.observation.as_ref().unwrap());
        assert_fresh(&resolve_and_commit(&core, &request).await);
        assert_eq!(transport.calls(), 1, "fallback mode {label}");
    }

    for (label, request_ecs) in [
        ("same", Some("198.51.100.42/24")),
        ("different", Some("203.0.113.42/24")),
        ("absent", None),
    ] {
        let upstreams = [
            doh(
                "primary",
                "primary.example.test",
                EcsSpec::Custom(MEMBER_ECS),
            ),
            doh("fallback", "fallback.example.test", EcsSpec::Client),
            group("group", &["primary"], &["fallback"], "failover"),
        ]
        .concat();
        let config = load_fixture(Fixture {
            name: match label {
                "same" => "policy-cache-client-equivalent",
                "different" => "policy-cache-client-different",
                _ => "policy-cache-client-absent",
            },
            global_ecs: EcsSpec::Custom(GLOBAL_ECS),
            upstreams,
            default_upstream: "group",
            strategy_ecs: EcsSpec::Inherit,
            rules: String::new(),
            rule_sets: String::new(),
            clients: String::new(),
        });
        let transport = Arc::new(RecordingDohTransport::new(14));
        let core = core_with_transport(&config, Arc::clone(&transport));
        let request = request_ecs.map_or_else(
            || request("client-fallback.example.", RecordType::A),
            |ecs| request_with_ecs("client-fallback.example.", ecs),
        );
        let first = resolve_and_commit(&core, &request).await;
        let second = resolve_and_commit(&core, &request).await;
        assert_upstream(&first, CacheStatus::Miss);
        assert_fresh(&second);
        assert_eq!(transport.calls(), 1, "client case {label}");
    }
}

#[tokio::test]
async fn rule_strategy_and_client_ecs_precedence_remains_stable() {
    let upstreams = [
        doh(
            "primary",
            "primary.example.test",
            EcsSpec::Custom("192.0.2.0/24"),
        ),
        group("group", &["primary"], &[], "failover"),
    ]
    .concat();
    let rules = "      - rule_set: routed\n        upstream: group\n        edns_client_subnet:\n          mode: custom\n          custom_ip: 198.18.0.0/15\n      - hosts: unused-hosts\n".to_owned();
    let rule_sets = "  - type: const\n    name: routed\n    format: clash\n    rule: \"DOMAIN-SUFFIX,rule.example\\n\"\n".to_owned();
    let clients = "  - name: client\n    client_id: client-id\n    match:\n      ips: [192.0.2.0/24]\n    edns_client_subnet:\n      mode: custom\n      custom_ip: 100.64.0.0/10\n".to_owned();
    let config = load_fixture(Fixture {
        name: "policy-cache-precedence",
        global_ecs: EcsSpec::Custom(GLOBAL_ECS),
        upstreams,
        default_upstream: "group",
        strategy_ecs: EcsSpec::Custom("198.19.0.0/16"),
        rules,
        rule_sets,
        clients,
    });
    let transport = Arc::new(RecordingDohTransport::new(15));
    let core = core_with_transport(&config, Arc::clone(&transport));

    let mut rule_request = request("www.rule.example.", RecordType::A);
    rule_request.context.client.client_id = Some(ClientId::from("client-id"));
    resolve_and_commit(&core, &rule_request).await;
    let mut strategy_request = request("strategy.example.", RecordType::A);
    strategy_request.context.client.client_id = Some(ClientId::from("client-id"));
    resolve_and_commit(&core, &strategy_request).await;
    let wires = transport.wires();
    assert_eq!(
        wire_ecs(&wires[0].query),
        Some((IpAddr::from([198, 18, 0, 0]), 15))
    );
    assert_eq!(
        wire_ecs(&wires[1].query),
        Some((IpAddr::from([198, 19, 0, 0]), 16))
    );

    let config = load_fixture(Fixture {
        name: "policy-cache-client-precedence",
        global_ecs: EcsSpec::Custom(GLOBAL_ECS),
        upstreams: [
            doh("primary", "primary.example.test", EcsSpec::Custom("192.0.2.0/24")),
            group("group", &["primary"], &[], "failover"),
        ]
        .concat(),
        default_upstream: "group",
        strategy_ecs: EcsSpec::Inherit,
        rules: String::new(),
        rule_sets: String::new(),
        clients: "  - name: client\n    client_id: client-id\n    match:\n      ips: [192.0.2.0/24]\n    edns_client_subnet:\n      mode: custom\n      custom_ip: 100.64.0.0/10\n".to_owned(),
    });
    let transport = Arc::new(RecordingDohTransport::new(16));
    let core = core_with_transport(&config, Arc::clone(&transport));
    let mut client_request = request("client.example.", RecordType::A);
    client_request.context.client.client_id = Some(ClientId::from("client-id"));
    resolve_and_commit(&core, &client_request).await;
    assert_eq!(
        wire_ecs(&transport.wires()[0].query),
        Some((IpAddr::from([100, 64, 0, 0]), 10))
    );

    let config = load_fixture(Fixture {
        name: "policy-cache-disabled-precedence",
        global_ecs: EcsSpec::Custom(GLOBAL_ECS),
        upstreams: doh(
            "remote",
            "remote.example.test",
            EcsSpec::Custom("192.0.2.0/24"),
        ),
        default_upstream: "remote",
        strategy_ecs: EcsSpec::Disabled,
        rules: String::new(),
        rule_sets: String::new(),
        clients: "  - name: client\n    client_id: client-id\n    match:\n      ips: [192.0.2.0/24]\n    edns_client_subnet:\n      mode: custom\n      custom_ip: 100.64.0.0/10\n".to_owned(),
    });
    let transport = Arc::new(RecordingDohTransport::new(17));
    let core = core_with_transport(&config, Arc::clone(&transport));
    let mut disabled_request = request("disabled.example.", RecordType::A);
    disabled_request.context.client.client_id = Some(ClientId::from("client-id"));
    resolve_and_commit(&core, &disabled_request).await;
    assert_eq!(wire_ecs(&transport.wires()[0].query), None);
}

async fn steady_state_refresh_case(resolved: bool) {
    let config = if resolved {
        equivalent_group_fixture("policy-cache-steady-resolved", GLOBAL_ECS, MEMBER_ECS)
    } else {
        load_fixture(Fixture {
            name: "policy-cache-steady-fast",
            global_ecs: EcsSpec::Disabled,
            upstreams: doh("remote", "remote.example.test", EcsSpec::Inherit),
            default_upstream: "remote",
            strategy_ecs: EcsSpec::Inherit,
            rules: String::new(),
            rule_sets: String::new(),
            clients: String::new(),
        })
    };
    let transport = Arc::new(RecordingDohTransport::new(if resolved { 18 } else { 17 }));
    let core = core_with_transport(&config, Arc::clone(&transport));
    let mut request = request(
        if resolved {
            "steady-resolved.example."
        } else {
            "steady-fast.example."
        },
        RecordType::A,
    );
    let plan = plan_for(&core, &request);
    let key = cache_key(&core, &plan, &request).unwrap();
    assert_upstream(
        &resolve_and_commit(&core, &request).await,
        CacheStatus::Miss,
    );
    let stale = force_stale(&core, &key).await;
    let stale_expiry = stale.entry.expires_at;
    let _cell = publish_current(&core, 1);

    request.context.meta.completion = crate::dns::RequestTrace::new(Instant::now());
    request
        .context
        .meta
        .completion
        .finish_response(crate::dns::ResponseDelivery::Sent, Instant::now());
    let observation = resolve_and_commit(&core, &request).await;
    assert_eq!(observation.source, StatsSource::Cache);
    assert_eq!(observation.cache_status, CacheStatus::Stale);
    drain(&core).await;
    let execution = request.context.meta.completion.settled().await;
    let activity = execution.cache_activity.unwrap();
    assert_eq!(activity.kind, crate::dns::CacheActivityKind::Refresh);
    assert_eq!(activity.outcome, crate::dns::CacheActivityOutcome::Updated);
    assert!(activity.upstream_target_name.is_some());
    assert!(activity.duration_us.is_some());

    let refreshed = cache_record(&core, &key).await;
    assert!(refreshed.version.0 > stale.version.0);
    assert!(refreshed.entry.expires_at > stale_expiry);
    assert!(refreshed.entry.expires_at > Instant::now());
    assert_eq!(transport.calls(), 2);
    assert_fresh(&resolve_and_commit(&core, &request).await);
    assert_eq!(transport.calls(), 2);
}

#[tokio::test]
async fn published_current_core_refreshes_direct_and_group_stale_entries() {
    steady_state_refresh_case(false).await;
    steady_state_refresh_case(true).await;
}

/// 条目过期后必须记为 `Expired` 并回源，而不是 `Miss`；写回要按版本 CAS 成功替换过期条目。
///
/// 这是「缓存过期」与「请求上游」在观测上可区分的关键链路：lookup 状态、观测值、写回条件三者
/// 必须一致，否则要么标签失真，要么新结果因 CAS 冲突无法入缓存。
#[tokio::test]
async fn expired_entry_is_reported_as_expired_and_replaced_by_upstream() {
    // 关闭乐观缓存：准入条目自然不带 stale 窗口，TTL 过期后只能回源。
    let mut config = Arc::try_unwrap(load_fixture(Fixture {
        name: "policy-cache-expired-fast",
        global_ecs: EcsSpec::Disabled,
        upstreams: doh("remote", "remote.example.test", EcsSpec::Inherit),
        default_upstream: "remote",
        strategy_ecs: EcsSpec::Inherit,
        rules: String::new(),
        rule_sets: String::new(),
        clients: String::new(),
    }))
    .unwrap();
    config.dns.cache.optimistic.enabled = false;
    let config = Arc::new(config);

    let transport = Arc::new(RecordingDohTransport::new(19));
    let core = core_with_transport(&config, Arc::clone(&transport));
    let request = request("expired.example.", RecordType::A);
    let plan = plan_for(&core, &request);
    let key = cache_key(&core, &plan, &request).unwrap();

    assert_upstream(
        &resolve_and_commit(&core, &request).await,
        CacheStatus::Miss,
    );
    assert_eq!(transport.calls(), 1);

    let expired = force_expired(&core, &key).await;

    let observation = resolve_and_commit(&core, &request).await;
    assert_eq!(observation.source, StatsSource::Upstream);
    assert_eq!(observation.cache_status, CacheStatus::Expired);
    assert_eq!(transport.calls(), 2);

    // 过期条目仍占用该 key，写回必须替换成功；否则缓存会一直停在过期状态并反复回源。
    let refreshed = cache_record(&core, &key).await;
    assert!(refreshed.version.0 > expired.version.0);
    assert!(refreshed.entry.expires_at > Instant::now());
    assert_fresh(&resolve_and_commit(&core, &request).await);
    assert_eq!(transport.calls(), 2);
}

async fn cross_runtime_pair(
    name: &'static str,
) -> (
    Arc<PolicyDnsCore>,
    Arc<PolicyDnsCore>,
    Arc<RecordingDohTransport>,
    Arc<RecordingDohTransport>,
    DnsRequest,
    crate::ports::cache::CacheKey,
    crate::ports::cache::CacheKey,
) {
    let old_config = equivalent_group_fixture(name, GLOBAL_ECS, MEMBER_ECS);
    let latest_config = equivalent_group_fixture(
        if name.ends_with("stale") {
            "policy-cache-cross-latest-stale"
        } else {
            "policy-cache-cross-latest-fresh"
        },
        GLOBAL_ECS,
        "198.51.100.128/25",
    );
    let old_transport = Arc::new(RecordingDohTransport::new(20));
    let latest_transport = Arc::new(RecordingDohTransport::new(21));
    let old = core_with_transport(&old_config, Arc::clone(&old_transport));
    let latest = core_with_transport(&latest_config, Arc::clone(&latest_transport));
    let request = request("cross-runtime.example.", RecordType::A);
    let old_key = cache_key(&old, &plan_for(&old, &request), &request).unwrap();
    let latest_key = cache_key(&latest, &plan_for(&latest, &request), &request).unwrap();
    assert_ne!(old_key, latest_key);
    resolve_and_commit(&old, &request).await;
    resolve_and_commit(&latest, &request).await;
    force_stale(&old, &old_key).await;
    let cell = Arc::new(RuntimeCoreCell::default());
    old.attach_runtime_cell(Arc::clone(&cell));
    latest.attach_runtime_cell(Arc::clone(&cell));
    cell.publish(Some(Arc::new(RuntimeCoreTarget {
        core: Arc::clone(&latest),
        revision: RuntimeRevision(2),
    })));
    (
        old,
        latest,
        old_transport,
        latest_transport,
        request,
        old_key,
        latest_key,
    )
}

#[tokio::test]
async fn cross_runtime_refresh_uses_latest_ecs_and_preserves_fresh_target() {
    let (old, latest, old_transport, latest_transport, request, _, latest_key) =
        cross_runtime_pair("policy-cache-cross-fresh").await;
    let before = cache_record(&latest, &latest_key).await;

    let observation = resolve_and_commit(&old, &request).await;
    assert_eq!(observation.source, StatsSource::Cache);
    assert_eq!(observation.cache_status, CacheStatus::Stale);
    drain(&latest).await;

    let after = cache_record(&latest, &latest_key).await;
    assert_eq!(after.version, before.version);
    assert_eq!(old_transport.calls(), 1);
    assert_eq!(latest_transport.calls(), 1);
}

#[tokio::test]
async fn cross_runtime_refresh_safely_replaces_target_stale_with_latest_query() {
    let (old, latest, old_transport, latest_transport, request, _, latest_key) =
        cross_runtime_pair("policy-cache-cross-stale").await;
    let target_stale = force_stale(&latest, &latest_key).await;

    let observation = resolve_and_commit(&old, &request).await;
    assert_eq!(observation.source, StatsSource::Cache);
    assert_eq!(observation.cache_status, CacheStatus::Stale);
    drain(&latest).await;

    let refreshed = cache_record(&latest, &latest_key).await;
    assert!(refreshed.version.0 > target_stale.version.0);
    assert!(refreshed.entry.expires_at > target_stale.entry.expires_at);
    assert_eq!(old_transport.calls(), 1);
    assert_eq!(latest_transport.calls(), 2);
    assert_eq!(
        wire_ecs(&latest_transport.wires().last().unwrap().query),
        Some((IpAddr::from([198, 51, 100, 128]), 25))
    );
}

/// 以旧 runtime 当时的答案 key 提交一条 late 正向应答。
async fn submit_late(old: &PolicyDnsCore, request: &DnsRequest, octet: u8) {
    let plan = plan_for(old, request);
    let answer = answer_key(old, request).unwrap();
    old.late_result_sink(&answer, request, &plan.upstream)
        .submit(
            request.query.clone(),
            request.context.clone(),
            UpstreamAttempt {
                attempt_index: 1,
                connector: ConnectorId::new("remote").unwrap(),
                outcome: UpstreamOutcome::Response(positive_response(request, octet)),
                selected_leaf: None,
            },
        );
}

#[tokio::test]
async fn late_result_cross_store_accepts_same_semantics_and_rejects_changed_upstream() {
    let same_config = load_fixture(Fixture {
        name: "policy-cache-late-same",
        global_ecs: EcsSpec::Disabled,
        upstreams: doh("remote", "same.example.test", EcsSpec::Inherit),
        default_upstream: "remote",
        strategy_ecs: EcsSpec::Inherit,
        rules: String::new(),
        rule_sets: String::new(),
        clients: String::new(),
    });
    let old = core_with_transport(&same_config, Arc::new(RecordingDohTransport::new(22)));
    let same_latest = core_with_transport(&same_config, Arc::new(RecordingDohTransport::new(23)));
    let request = request("late-semantics.example.", RecordType::A);
    let old_key = cache_key(&old, &plan_for(&old, &request), &request).unwrap();
    let same_key = cache_key(&same_latest, &plan_for(&same_latest, &request), &request).unwrap();
    assert_eq!(old_key, same_key);
    let cell = Arc::new(RuntimeCoreCell::default());
    old.attach_runtime_cell(Arc::clone(&cell));
    same_latest.attach_runtime_cell(Arc::clone(&cell));
    cell.publish(Some(Arc::new(RuntimeCoreTarget {
        core: Arc::clone(&same_latest),
        revision: RuntimeRevision(2),
    })));
    submit_late(&old, &request, 24).await;
    drain(&same_latest).await;
    assert!(matches!(
        same_latest
            .cache()
            .lookup(&same_key, request.context.meta.deadline)
            .await
            .unwrap(),
        CacheLookup::Fresh(_)
    ));

    for (index, endpoint) in [
        "http://changed.example.test/dns-query",
        "http://same.example.test/other/dns-query",
        "http://same.example.test/dns-query?route=other",
    ]
    .into_iter()
    .enumerate()
    {
        // SafeUrl 的 Debug 会隐藏后两个差异，必须使用完整端点摘要隔离缓存。
        let upstreams = doh("remote", "same.example.test", EcsSpec::Inherit)
            .replace("http://same.example.test/dns-query", endpoint);
        let changed_config = load_fixture(Fixture {
            name: "policy-cache-late-changed",
            global_ecs: EcsSpec::Disabled,
            upstreams,
            default_upstream: "remote",
            strategy_ecs: EcsSpec::Inherit,
            rules: String::new(),
            rule_sets: String::new(),
            clients: String::new(),
        });
        let changed_latest =
            core_with_transport(&changed_config, Arc::new(RecordingDohTransport::new(25)));
        let changed_key = cache_key(
            &changed_latest,
            &plan_for(&changed_latest, &request),
            &request,
        )
        .unwrap();
        assert_ne!(old_key, changed_key);
        changed_latest.attach_runtime_cell(Arc::clone(&cell));
        cell.publish(Some(Arc::new(RuntimeCoreTarget {
            core: Arc::clone(&changed_latest),
            revision: RuntimeRevision(3 + index as u64),
        })));
        submit_late(&old, &request, 26).await;
        drain(&changed_latest).await;
        for key in [&old_key, &changed_key] {
            assert!(matches!(
                changed_latest
                    .cache()
                    .lookup(key, request.context.meta.deadline)
                    .await
                    .unwrap(),
                CacheLookup::Miss
            ));
        }
    }
}

/// 可配置空响应的返回码与可选 SOA；发布后返回 A 记录，验证短缓存到期回源。
struct SwitchableDohTransport {
    calls: AtomicUsize,
    positive: std::sync::atomic::AtomicBool,
    soa_ttl: Option<u32>,
    code: hickory_proto::op::ResponseCode,
}

impl SwitchableDohTransport {
    fn new(soa_ttl: u32) -> Self {
        Self::empty(hickory_proto::op::ResponseCode::NoError, Some(soa_ttl))
    }

    fn empty(code: hickory_proto::op::ResponseCode, soa_ttl: Option<u32>) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            positive: std::sync::atomic::AtomicBool::new(false),
            soa_ttl,
            code,
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::Acquire)
    }

    fn publish_record(&self) {
        self.positive.store(true, Ordering::Release);
    }
}

impl DohHttpTransport for SwitchableDohTransport {
    fn post<'a>(
        &'a self,
        request: DohHttpRequest,
        _deadline: Deadline,
        _cancellation: &'a Cancellation,
    ) -> PortFuture<'a, Result<DohHttpResponseOwned, PortError>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        let message = Message::from_vec(request.body()).unwrap();
        let query = CanonicalQuery::from_message(message.clone()).unwrap();
        let mut response = if self.positive.load(Ordering::Acquire) {
            CanonicalResponse::response_with_answers(
                &query,
                [Record::from_rdata(
                    query.question().name().clone(),
                    30,
                    RData::A(A(std::net::Ipv4Addr::new(192, 0, 2, 30))),
                )],
            )
            .unwrap()
            .into_message()
        } else {
            let mut nodata = CanonicalResponse::empty_response(&query, self.code)
                .unwrap()
                .into_message();
            if let Some(soa_ttl) = self.soa_ttl {
                nodata.add_authority(Record::from_rdata(
                    Name::from_str("example.").unwrap(),
                    soa_ttl,
                    RData::SOA(hickory_proto::rr::rdata::SOA::new(
                        Name::from_str("ns.example.").unwrap(),
                        Name::from_str("dns.example.").unwrap(),
                        1,
                        10_000,
                        2_400,
                        604_800,
                        soa_ttl,
                    )),
                ));
            }
            nodata
        };
        response.metadata.id = message.metadata.id;
        let body = response.to_vec().unwrap();
        Box::pin(async move {
            Ok(DohHttpResponseOwned {
                status: 200,
                content_type: Some("application/dns-message".to_owned()),
                body,
            })
        })
    }
}

/// 保留长负缓存窗口并设置放大的 TTL override，验证短期响应不受它们影响。
fn negative_core(
    name: &str,
    transport: Arc<SwitchableDohTransport>,
    resolved: bool,
) -> Arc<PolicyDnsCore> {
    let mut config = load_fixture(Fixture {
        name,
        global_ecs: EcsSpec::Disabled,
        upstreams: doh(
            "remote",
            "remote.example.test",
            if resolved {
                EcsSpec::Custom(MEMBER_ECS)
            } else {
                EcsSpec::Inherit
            },
        ),
        default_upstream: "remote",
        strategy_ecs: EcsSpec::Inherit,
        rules: String::new(),
        rule_sets: String::new(),
        clients: String::new(),
    });
    assert_eq!(config.dns.cache.negative_ttl_max, Duration::from_secs(300));
    assert_eq!(
        config.dns.cache.optimistic.negative_max_age,
        Duration::from_secs(300)
    );
    let ttl_override = &mut Arc::get_mut(&mut config).unwrap().strategies[0].ttl_override;
    ttl_override.enabled = true;
    ttl_override.min = Some(Duration::from_secs(300));
    ttl_override.max = Some(Duration::from_secs(600));
    let registry =
        UpstreamRegistry::from_resolved_with_doh_transport(&direct_upstreams(&config), transport)
            .unwrap();
    Arc::new(PolicyDnsCore::from_config_with_registry(&config, 42, registry).unwrap())
}

/// 解析并同步完成缓存提交，返回客户端响应与观测。
async fn resolve_committed(
    core: &PolicyDnsCore,
    request: &DnsRequest,
) -> (Arc<CanonicalResponse>, crate::dns::DnsResolutionObservation) {
    let mut completion = core.resolve_with_completion(request).await;
    let CoreOutcome::Response(response) = completion.result.unwrap() else {
        panic!("expected DNS response");
    };
    if let Some(candidate) = completion.cache_commit.take() {
        candidate.commit(Duration::from_secs(1)).await;
    }
    (
        response,
        completion
            .observation
            .expect("policy observation is required"),
    )
}

/// 把条目改为已过期 `expired_for`，stale 窗口延长到 1 天，模拟按旧规则写入或快照恢复的长窗口。
async fn age_entry(
    core: &PolicyDnsCore,
    key: &crate::ports::cache::CacheKey,
    expired_for: Duration,
) {
    let record = cache_record(core, key).await;
    let now = Instant::now();
    let aged = Arc::new(crate::ports::cache::CacheEntry {
        response: record.entry.response.clone(),
        upstream: record.entry.upstream.clone(),
        inserted_at: now - expired_for - Duration::from_secs(10),
        expires_at: now - expired_for,
        stale_until: Some(now + Duration::from_secs(86_400)),
        response_class: record.entry.response_class,
        producer_revision: record.entry.producer_revision,
        quality: record.entry.quality,
        checksum: record.entry.checksum,
        format_version: record.entry.format_version,
    });
    assert!(matches!(
        core.cache()
            .store()
            .compare_and_swap(
                key.clone(),
                CacheCondition::Version(record.version),
                aged,
                Deadline::new(Instant::now() + Duration::from_secs(1)),
            )
            .await
            .unwrap(),
        CacheWriteOutcome::Replaced(_)
    ));
}

fn soa_ttl(response: &CanonicalResponse) -> u32 {
    response.as_message().authorities[0].ttl
}

/// 首答、fresh 命中与 stale 乐观返回均同步改写 RR TTL 和 SOA.MINIMUM；缓存仍保留上游原文。
#[tokio::test]
async fn nodata_soa_and_client_ttl_use_ten_seconds_with_optimistic_stale() {
    let transport = Arc::new(SwitchableDohTransport::new(1800));
    let core = negative_core("policy-cache-negative-short", Arc::clone(&transport), false);
    let _cell = publish_current(&core, 1);
    let mut request = request("negative-short.example.", RecordType::AAAA);
    let key = cache_key(&core, &plan_for(&core, &request), &request).unwrap();
    let (first, observation) = resolve_committed(&core, &request).await;
    assert_upstream(&observation, CacheStatus::Miss);
    assert_eq!(soa_ttl(&first), 10);
    assert_eq!(first.ttl().negative_ttl, Some(10));
    let record = cache_record(&core, &key).await;
    assert_eq!(
        record.entry.expires_at - record.entry.inserted_at,
        Duration::from_secs(10)
    );
    assert_eq!(
        record.entry.stale_until,
        Some(record.entry.expires_at + Duration::from_secs(300))
    );
    assert_eq!(record.entry.response.ttl().negative_ttl, Some(1800));
    let (fresh, observation) = resolve_committed(&core, &request).await;
    assert_fresh(&observation);
    assert!(soa_ttl(&fresh) <= 10);
    assert_eq!(fresh.ttl().negative_ttl, Some(soa_ttl(&fresh)));
    assert_eq!(transport.calls(), 1);

    // 过期但在 negative_max_age 窗口内：立即返回乐观缓存（同步改写 SOA.MINIMUM 为 7s），后台刷新更新缓存。
    age_entry(&core, &key, Duration::from_secs(60)).await;
    transport.publish_record();
    request.context.meta.completion = crate::dns::RequestTrace::new(Instant::now());
    request
        .context
        .meta
        .completion
        .finish_response(crate::dns::ResponseDelivery::Sent, Instant::now());
    let (stale, observation) = resolve_committed(&core, &request).await;
    assert_eq!(observation.source, StatsSource::Cache);
    assert_eq!(observation.cache_status, CacheStatus::Stale);
    assert_eq!(stale.class(), crate::dns::ResponseClass::NoData);
    assert_eq!(soa_ttl(&stale), 7);
    assert_eq!(stale.ttl().negative_ttl, Some(7));
    drain(&core).await;
    let execution = request.context.meta.completion.settled().await;
    let activity = execution.cache_activity.unwrap();
    assert_eq!(activity.kind, crate::dns::CacheActivityKind::Refresh);
    assert_eq!(activity.outcome, crate::dns::CacheActivityOutcome::Updated);
    assert_eq!(
        activity.response_class,
        Some(crate::dns::CacheActivityResponseClass::Positive)
    );
    assert_eq!(activity.ttl_secs, Some(30));
    assert!(activity.duration_us.is_some());
    assert_eq!(transport.calls(), 2);

    let (refreshed, observation) = resolve_committed(&core, &request).await;
    assert_fresh(&observation);
    assert_eq!(refreshed.class(), crate::dns::ResponseClass::Positive);
    assert_eq!(refreshed.ttl().min_ttl, Some(300));
    assert_eq!(transport.calls(), 2);
}

/// direct/group、A/AAAA、无 SOA/零 TTL/长 TTL：10s 内 fresh、窗口内 stale + 后台刷新、超窗口后同步回源。
#[tokio::test]
async fn short_responses_hit_age_stale_and_expire_without_changing_rcode() {
    use hickory_proto::op::ResponseCode;
    for resolved in [false, true] {
        for qtype in [RecordType::A, RecordType::AAAA] {
            for code in [
                ResponseCode::NoError,
                ResponseCode::NXDomain,
                ResponseCode::Refused,
                ResponseCode::ServFail,
                ResponseCode::FormErr,
                ResponseCode::NotImp,
            ] {
                for soa in [None, Some(0), Some(1800)] {
                    let transport = Arc::new(SwitchableDohTransport::empty(code, soa));
                    let core = negative_core(
                        "policy-cache-short-matrix",
                        Arc::clone(&transport),
                        resolved,
                    );
                    let _cell = publish_current(&core, 1);
                    let request = request("short-matrix.example.", qtype);
                    let key = cache_key(&core, &plan_for(&core, &request), &request).unwrap();
                    let (first, observation) = resolve_committed(&core, &request).await;
                    assert_upstream(&observation, CacheStatus::Miss);
                    assert_eq!(first.as_message().metadata.response_code, code);
                    assert!(first.as_message().answers.is_empty());
                    assert_eq!(first.ttl().min_ttl, soa.map(|_| 10));
                    let record = cache_record(&core, &key).await;
                    assert_eq!(
                        record.entry.expires_at - record.entry.inserted_at,
                        Duration::from_secs(10)
                    );
                    assert_eq!(
                        record.entry.stale_until,
                        Some(record.entry.expires_at + Duration::from_secs(300))
                    );
                    let now = Instant::now();
                    let aged = crate::ports::cache::CacheEntry {
                        response: record.entry.response.clone(),
                        upstream: record.entry.upstream.clone(),
                        inserted_at: now - Duration::from_secs(4),
                        expires_at: now + Duration::from_secs(6),
                        stale_until: Some(now + Duration::from_secs(306)),
                        response_class: record.entry.response_class,
                        producer_revision: record.entry.producer_revision,
                        quality: record.entry.quality,
                        checksum: record.entry.checksum,
                        format_version: record.entry.format_version,
                    };
                    assert!(matches!(
                        core.cache()
                            .store()
                            .compare_and_swap(
                                key.clone(),
                                CacheCondition::Version(record.version),
                                Arc::new(aged),
                                request.context.meta.deadline
                            )
                            .await
                            .unwrap(),
                        CacheWriteOutcome::Replaced(_)
                    ));
                    let (fresh, observation) = resolve_committed(&core, &request).await;
                    assert_fresh(&observation);
                    assert_eq!(fresh.as_message().metadata.response_code, code);
                    if soa.is_some() {
                        assert!((1..=6).contains(&soa_ttl(&fresh)));
                        let RData::SOA(value) = &fresh.as_message().authorities[0].data else {
                            panic!("expected SOA");
                        };
                        assert_eq!(value.minimum, soa_ttl(&fresh));
                    } else {
                        assert!(fresh.as_message().authorities.is_empty());
                        assert_eq!(fresh.ttl().min_ttl, None);
                    }
                    assert_eq!(transport.calls(), 1);

                    // 过期 10s（仍在 300s 负乐观窗口内）：立即返回 stale 并在后台刷新为最新短响应。
                    age_entry(&core, &key, Duration::from_secs(10)).await;
                    let (stale, observation) = resolve_committed(&core, &request).await;
                    assert_eq!(observation.source, StatsSource::Cache);
                    assert_eq!(observation.cache_status, CacheStatus::Stale);
                    assert_eq!(stale.as_message().metadata.response_code, code);
                    assert!(stale.as_message().answers.is_empty());
                    if soa.is_some() {
                        assert_eq!(soa_ttl(&stale), 7);
                        let RData::SOA(value) = &stale.as_message().authorities[0].data else {
                            panic!("expected SOA");
                        };
                        assert_eq!(value.minimum, 7);
                    } else {
                        assert!(stale.as_message().authorities.is_empty());
                        assert_eq!(stale.ttl().min_ttl, None);
                    }
                    drain(&core).await;
                    assert_eq!(transport.calls(), 2);
                    let refreshed_short = cache_record(&core, &key).await;
                    assert_eq!(
                        refreshed_short.entry.expires_at - refreshed_short.entry.inserted_at,
                        Duration::from_secs(10)
                    );
                    assert_eq!(
                        refreshed_short.entry.stale_until,
                        Some(refreshed_short.entry.expires_at + Duration::from_secs(300))
                    );

                    // 超出当前池 300s negative_max_age 后，即使条目保留旧的 1 天 stale_until 也必须同步回源。
                    age_entry(&core, &key, Duration::from_secs(301)).await;
                    transport.publish_record();
                    let (answer, observation) = resolve_committed(&core, &request).await;
                    assert_upstream(&observation, CacheStatus::Expired);
                    assert_eq!(answer.class(), crate::dns::ResponseClass::Positive);
                    assert_eq!(
                        answer.ttl().min_ttl,
                        Some(300),
                        "正常答案仍应用 TTL override"
                    );
                    assert_eq!(transport.calls(), 3);
                    let positive = cache_record(&core, &key).await;
                    assert_eq!(
                        positive.entry.expires_at - positive.entry.inserted_at,
                        Duration::from_secs(30)
                    );
                    assert!(positive.entry.stale_until.is_some());
                }
            }
        }
    }
}

/// 将 `optimistic.negative_max_age` 设为 0s 时，短响应到期立即同步回源，不走乐观缓存。
#[tokio::test]
async fn short_responses_disable_stale_when_negative_max_age_is_zero() {
    use hickory_proto::op::ResponseCode;
    for code in [
        ResponseCode::NoError,
        ResponseCode::NXDomain,
        ResponseCode::Refused,
        ResponseCode::ServFail,
    ] {
        let mut config = Arc::try_unwrap(load_fixture(Fixture {
            name: "policy-cache-short-zero-stale",
            global_ecs: EcsSpec::Disabled,
            upstreams: doh("remote", "remote.example.test", EcsSpec::Inherit),
            default_upstream: "remote",
            strategy_ecs: EcsSpec::Inherit,
            rules: String::new(),
            rule_sets: String::new(),
            clients: String::new(),
        }))
        .unwrap();
        config.dns.cache.optimistic.negative_max_age = Duration::ZERO;
        let config = Arc::new(config);
        let transport = Arc::new(SwitchableDohTransport::empty(code, Some(1800)));
        let registry = UpstreamRegistry::from_resolved_with_doh_transport(
            &direct_upstreams(&config),
            Arc::clone(&transport),
        )
        .unwrap();
        let core =
            Arc::new(PolicyDnsCore::from_config_with_registry(&config, 42, registry).unwrap());
        let request = request("zero-stale.example.", RecordType::AAAA);
        let key = cache_key(&core, &plan_for(&core, &request), &request).unwrap();

        let (_, first) = resolve_committed(&core, &request).await;
        assert_upstream(&first, CacheStatus::Miss);
        let record = cache_record(&core, &key).await;
        assert_eq!(
            record.entry.expires_at - record.entry.inserted_at,
            Duration::from_secs(10)
        );
        assert_eq!(record.entry.stale_until, None);

        age_entry(&core, &key, Duration::from_secs(1)).await;
        transport.publish_record();
        let (answer, second) = resolve_committed(&core, &request).await;
        assert_upstream(&second, CacheStatus::Expired);
        assert_eq!(answer.class(), crate::dns::ResponseClass::Positive);
        assert_eq!(transport.calls(), 2);
    }
}

/// 乐观刷新失败时应记录实际回源耗时与路由，未发起回源的 `Skipped` 与 `Coalesced` 不伪造耗时。
#[tokio::test]
async fn optimistic_refresh_duration_records_failure_and_omits_unfetched() {
    struct FailAfterFirstDohTransport {
        calls: AtomicUsize,
    }

    impl DohHttpTransport for FailAfterFirstDohTransport {
        fn post<'a>(
            &'a self,
            request: DohHttpRequest,
            _deadline: Deadline,
            _cancellation: &'a Cancellation,
        ) -> PortFuture<'a, Result<DohHttpResponseOwned, PortError>> {
            let attempt = self.calls.fetch_add(1, Ordering::AcqRel);
            if attempt == 0 {
                let message = Message::from_vec(request.body()).unwrap();
                let query = CanonicalQuery::from_message(message.clone()).unwrap();
                let mut response = CanonicalResponse::response_with_answers(
                    &query,
                    [Record::from_rdata(
                        query.question().name().clone(),
                        30,
                        RData::A(A(std::net::Ipv4Addr::new(192, 0, 2, 77))),
                    )],
                )
                .unwrap()
                .as_message()
                .clone();
                response.metadata.id = message.metadata.id;
                let body = response.to_vec().unwrap();
                return Box::pin(async move {
                    Ok(DohHttpResponseOwned {
                        status: 200,
                        content_type: Some("application/dns-message".to_owned()),
                        body,
                    })
                });
            }
            Box::pin(async move {
                Err(PortError::new(
                    crate::ports::PortErrorClass::Unavailable,
                    "simulated refresh failure",
                ))
            })
        }
    }

    let config = load_fixture(Fixture {
        name: "policy-cache-refresh-duration",
        global_ecs: EcsSpec::Disabled,
        upstreams: doh("remote", "remote.example.test", EcsSpec::Inherit),
        default_upstream: "remote",
        strategy_ecs: EcsSpec::Inherit,
        rules: String::new(),
        rule_sets: String::new(),
        clients: String::new(),
    });
    let transport = Arc::new(FailAfterFirstDohTransport {
        calls: AtomicUsize::new(0),
    });
    let registry = UpstreamRegistry::from_resolved_with_doh_transport(
        &direct_upstreams(&config),
        Arc::clone(&transport),
    )
    .unwrap();
    let core = Arc::new(PolicyDnsCore::from_config_with_registry(&config, 1, registry).unwrap());
    let base_request = request("refresh-duration.example.", RecordType::A);
    let key = cache_key(&core, &plan_for(&core, &base_request), &base_request).unwrap();

    assert_upstream(
        &resolve_and_commit(&core, &base_request).await,
        CacheStatus::Miss,
    );
    let _ = force_stale(&core, &key).await;

    let mut failing = base_request.clone();
    failing.context.meta.completion = crate::dns::RequestTrace::new(Instant::now());
    failing
        .context
        .meta
        .completion
        .finish_response(crate::dns::ResponseDelivery::Sent, Instant::now());
    let failing_obs = resolve_and_commit(&core, &failing).await;
    assert_eq!(failing_obs.cache_status, CacheStatus::Stale);
    drain(&core).await;

    let failed_activity = failing
        .context
        .meta
        .completion
        .settled()
        .await
        .cache_activity
        .unwrap();
    assert_eq!(failed_activity.kind, crate::dns::CacheActivityKind::Refresh);
    assert_eq!(
        failed_activity.outcome,
        crate::dns::CacheActivityOutcome::Failed
    );
    assert_eq!(
        failed_activity.upstream_target_name.as_deref(),
        Some("remote")
    );
    assert!(failed_activity.duration_us.is_some());

    // 切到已有 fresh 答案的新 runtime 时，刷新跳过不发起回源，duration_us 保持为空。
    let fresh_transport = Arc::new(RecordingDohTransport::new(88));
    let new_core = core_with_transport(&config, Arc::clone(&fresh_transport));
    assert_upstream(
        &resolve_and_commit(&new_core, &base_request).await,
        CacheStatus::Miss,
    );
    let cell = Arc::new(RuntimeCoreCell::default());
    core.attach_runtime_cell(Arc::clone(&cell));
    cell.publish(Some(Arc::new(RuntimeCoreTarget {
        core: Arc::clone(&new_core),
        revision: RuntimeRevision(2),
    })));

    let mut skipped = base_request.clone();
    skipped.context.meta.completion = crate::dns::RequestTrace::new(Instant::now());
    skipped
        .context
        .meta
        .completion
        .finish_response(crate::dns::ResponseDelivery::Sent, Instant::now());
    let skipped_obs = resolve_and_commit(&core, &skipped).await;
    assert_eq!(skipped_obs.cache_status, CacheStatus::Stale);
    drain(&new_core).await;

    let skipped_activity = skipped
        .context
        .meta
        .completion
        .settled()
        .await
        .cache_activity
        .unwrap();
    assert_eq!(
        skipped_activity.kind,
        crate::dns::CacheActivityKind::Refresh
    );
    assert_eq!(
        skipped_activity.outcome,
        crate::dns::CacheActivityOutcome::Skipped
    );
    assert_eq!(skipped_activity.duration_us, None);

    // 合并刷新不执行独立回源，duration_us 保持为空。
    let coalesced_trace = crate::dns::RequestTrace::new(Instant::now());
    coalesced_trace.finish_response(crate::dns::ResponseDelivery::Sent, Instant::now());
    coalesced_trace
        .begin_cache(crate::dns::CacheActivityKind::Refresh)
        .finish(crate::dns::CacheActivityOutcome::Coalesced);
    let coalesced_activity = coalesced_trace.settled().await.cache_activity.unwrap();
    assert_eq!(
        coalesced_activity.outcome,
        crate::dns::CacheActivityOutcome::Coalesced
    );
    assert_eq!(coalesced_activity.duration_us, None);
}

#[path = "policy_scope_tests.rs"]
mod scope_tests;

#[path = "policy_ecs_tests.rs"]
mod ecs_tests;
