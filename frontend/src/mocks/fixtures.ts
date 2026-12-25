import type { Session, SetupStatus } from "@/shared/api/types";
import type { components as V2Components } from "@/shared/api/generated-v2";

type V2Schemas = V2Components["schemas"];

export const setupReadyFixture = { state: "ready" } satisfies SetupStatus;
export const setupRequiredFixture = { state: "required" } satisfies SetupStatus;

export const sessionFixture = {
  user: { name: "operator" },
  expires_at: "2026-09-03T12:30:00Z",
} satisfies Session;

export const processMetricsFixture = {
  version: "0.1.1",
  timezone: "UTC",
  timezone_fallback_reason: null,
  started_at_ms: 1_788_900_000_000,
  sampled_at_ms: Date.parse("2026-09-03T08:00:00Z"),
  uptime_seconds: 7_200,
  rss_bytes: { state: "available", value: "195454566" },
  cpu_percent: { state: "available", value: 1.25 },
  threads: { state: "available", value: 18 },
  host: {
    os: "Windows 11 Pro 24H2",
    kernel: "10.0.26200.5483",
    arch: "x86_64",
    logical_cores: 16,
    hostname: "fluxdns-win",
    process_id: 4_242,
  },
} satisfies V2Schemas["ProcessMetrics"];

const serviceMetricsSampledAt = Date.now();

/** 逐秒 QPS 覆盖十分钟窗口并多带 60 秒前瞻，中间保留一秒缺口用于验证断线；末秒值与既有固定契约一致。 */
const qpsTrendFixture: V2Schemas["ServiceMetrics"]["qps_trend"] = Array.from({ length: 660 }, (_, index) => {
  const at_ms = serviceMetricsSampledAt - (660 - index) * 1_000;
  if (index === 290) return { at_ms, value: { state: "unavailable", reason: "observation_gap", observed_seconds: null } };
  const value = index === 659 ? 12.75 : Math.round(8 * Math.abs(Math.sin(index / 9)) * 100) / 100;
  return { at_ms, value: { state: "available", value } };
});

/** 逐秒延迟样本覆盖最近十分钟，用于响应延迟趋势切换与断线回归测试。 */
const clientLatencyTrendFixture: V2Schemas["ServiceMetrics"]["client_latency_trend"] = Array.from({ length: 600 }, (_, index) => {
  const at_ms = serviceMetricsSampledAt - (600 - index) * 1_000;
  if (index === 290) return { at_ms, value: { state: "unavailable", reason: "warmup", observed_seconds: null } };
  const value = Math.round((1.8 + Math.abs(Math.sin(index / 11)) * 2.4) * 100) / 100;
  return { at_ms, value: { state: "available", value } };
});

const upstreamLatencyTrendFixture: V2Schemas["ServiceMetrics"]["upstream_latency_trend"] = Array.from({ length: 600 }, (_, index) => {
  const at_ms = serviceMetricsSampledAt - (600 - index) * 1_000;
  if (index === 290) return { at_ms, value: { state: "unavailable", reason: "warmup", observed_seconds: null } };
  const value = Math.round((24 + Math.abs(Math.cos(index / 13)) * 18) * 100) / 100;
  return { at_ms, value: { state: "available", value } };
});

export const serviceMetricsFixture = {
  sampled_at_ms: serviceMetricsSampledAt,
  qps: { state: "available", value: 4.25 },
  rpm: { state: "available", value: 255 },
  online_clients: { state: "available", value: 2 },
  rss_bytes: { state: "available", value: "195454566" },
  cpu_percent: { state: "available", value: 1.25 },
  client_avg_response_ms: { state: "available", value: 2.34 },
  client_avg_response_10m_ms: { state: "available", value: 2.86 },
  upstream_avg_response_ms: { state: "available", value: 28.4 },
  upstream_avg_response_10m_ms: { state: "available", value: 31.2 },
  upstream_requests_60s: 42,
  upstream_requests_10m: 386,
  upstream_success_rate_60s: 99.6,
  qps_trend: qpsTrendFixture,
  rpm_trend: [
    { at_ms: serviceMetricsSampledAt - 60_000, value: { state: "unavailable", reason: "warmup", observed_seconds: 300 } },
    { at_ms: serviceMetricsSampledAt, value: { state: "available", value: 255 } },
  ],
  client_latency_trend: clientLatencyTrendFixture,
  upstream_latency_trend: upstreamLatencyTrendFixture,
} satisfies V2Schemas["ServiceMetrics"];

export const configStateFixture: V2Schemas["ConfigState"] = {
  config_digest: "a1b2c3d4e5f6".padEnd(64, "0"),
  runtime_revision: "12",
  disk: { status: "in_sync" },
};

export const dnsConfigReadFixture = {
  state: configStateFixture,
  values: [{
    module: "dns",
    value: {
      cache: {
        enabled: true,
        memory: { max_size_bytes: 67_108_864 },
        failure_ttl: "5000000000ns",
        negative_ttl_max: "300000000000ns",
        optimistic: { enabled: true, answer_ttl: "10000000000ns", max_age: "86400000000000ns", negative_max_age: "300000000000ns" },
        persistence: { enabled: true, path: "./data/dns-cache.fdcs", snapshot_interval: "300000000000ns" },
      },
      resolve_log: { enable: true },
    },
  }],
  effective: [
    { path: "dns.cache.enabled", source: "global", value: true },
    { path: "dns.cache.memory.max_size_bytes", source: "global", value: 67_108_864 },
  ],
  references: [],
  inbound_references: [],
  runtime: [{
    module: "dns",
    snapshot: {
      state: "idle",
      owner_revision: "owner-1",
      generation: "3",
      file_bytes: "32768",
      last_success_at_ms: Date.parse("2026-09-07T00:00:00Z"),
      last_error: null,
    },
  }],
} satisfies V2Schemas["ConfigRead"];

export const statisticsConfigReadFixture = {
  state: configStateFixture,
  values: [{
    module: "statistics",
    value: { retention: { days: 7, grace_days: 3, reference_size_bytes: 1_073_741_824 } },
  }],
  effective: [
    { path: "statistics.retention.days", source: "global", value: 7 },
    { path: "statistics.retention.grace_days", source: "global", value: 3 },
  ],
  references: [],
  inbound_references: [],
  runtime: [],
} satisfies V2Schemas["ConfigRead"];

export const logsConfigReadFixture = {
  state: configStateFixture,
  values: [{ module: "logs", value: { enable: true, level: "info", path: "./logs/fluxdns.log" } }],
  effective: [],
  references: [],
  inbound_references: [],
  runtime: [],
} satisfies V2Schemas["ConfigRead"];

export const outboundConfigReadFixture = {
  state: configStateFixture,
  values: [
    { module: "outbound", value: { name: "proxy-primary", type: "socks5", proxy_url: { env: "PROXY_URL" } } },
    { module: "outbound", value: { name: "proxy-backup", type: "socks5", proxy_url: { file: "./secrets/proxy.txt" } } },
  ],
  effective: [],
  references: [],
  inbound_references: [
    { from_module: "upstreams", from_name: "secure-dns", path: "proxy", to_name: "proxy-primary" },
    { from_module: "rule_set", from_name: "domains", path: "proxy", to_name: "proxy-primary" },
  ],
  runtime: [],
} satisfies V2Schemas["ConfigRead"];

export const hostsConfigReadFixture = {
  state: configStateFixture,
  values: [
    { module: "hosts", value: { name: "local", type: "const", format: "hosts", hosts: "127.0.0.1 localhost\n192.0.2.20 printer.lan" } },
    { module: "hosts", value: { name: "office", type: "file", format: "json", path: "./rules/office-hosts.json", auto_update: true, update_interval: "300000000000ns" } },
  ],
  effective: [],
  references: [],
  inbound_references: [{ from_module: "strategy", from_name: "default", path: "rules[0].hosts", to_name: "local" }],
  runtime: [
    { module: "hosts", name: "local", condition: "ready", last_updated_at_ms: Date.parse("2026-09-08T00:00:00Z"), next_update_at_ms: null, error: null },
    { module: "hosts", name: "office", condition: "stale", last_updated_at_ms: Date.parse("2026-09-07T23:55:00Z"), next_update_at_ms: Date.parse("2026-09-08T00:05:00Z"), error: "APPLY_FAILED" },
  ],
} satisfies V2Schemas["ConfigRead"];

export const ruleSetsConfigReadFixture = {
  state: configStateFixture,
  values: [
    { module: "rule_set", value: { name: "domains", type: "remote", format: "json", url: "https://rules.example.test/domains.json", proxy: "proxy-primary", auto_update: true, update_interval: "86400000000000ns" } },
    { module: "rule_set", value: { name: "custom", type: "const", format: "clash", rule: "+.example.test\n+.example.org" } },
  ],
  effective: [],
  references: [{ from_module: "rule_set", from_name: "domains", path: "proxy", to_name: "proxy-primary" }],
  inbound_references: [{ from_module: "strategy", from_name: "default", path: "rules[1].rule_set", to_name: "domains" }],
  runtime: [
    { module: "rule_set", name: "domains", condition: "stale", last_updated_at_ms: Date.parse("2026-09-07T00:00:00Z"), next_update_at_ms: Date.parse("2026-09-09T00:00:00Z"), error: "APPLY_FAILED" },
    { module: "rule_set", name: "custom", condition: "ready", last_updated_at_ms: null, next_update_at_ms: null, error: null },
  ],
} satisfies V2Schemas["ConfigRead"];

export const upstreamsConfigReadFixture = {
  state: configStateFixture,
  values: [
    { module: "upstreams", value: { name: "local", type: "hosts", format: "hosts", hosts: "127.0.0.1 localhost" } },
    { module: "upstreams", value: { name: "secure-dns", type: "doh", address: "https://dns.example.test/dns-query", bootstrap: "local", proxy: "proxy-primary", edns_client_subnet: { mode: "disabled" } } },
    { module: "upstreams", value: { name: "default-group", type: "group", upstreams: [{ name: "secure-dns", weight: 2 }, { name: "local", weight: 1 }], upstream_mode: "load-balance", timeout: "5000000000ns", fallbacks: [{ name: "local", weight: 1 }], fallback_upstream_mode: "failover", fallback_timeout: "3000000000ns" } },
  ],
  effective: [],
  references: [],
  inbound_references: [{ from_module: "strategy", from_name: "default", path: "default_upstream", to_name: "default-group" }],
  runtime: [],
} satisfies V2Schemas["ConfigRead"];

export const strategiesConfigReadFixture = {
  state: configStateFixture,
  values: [{
    module: "strategy",
    value: {
      name: "default",
      default_upstream: "default-group",
      rules: [{ hosts: "local" }, { rule_set: "domains", upstream: "secure-dns" }],
      cache: { enabled: true },
      ttl_override: { enabled: true, min: "30000000000ns", max: "3600000000000ns" },
      edns_client_subnet: { mode: "disabled" },
    },
  }],
  effective: [{ path: "strategy.default.cache.enabled", source: "strategy", value: true }],
  references: [],
  inbound_references: [{ from_module: "listener", from_name: "local", path: "strategy", to_name: "default" }],
  runtime: [],
} satisfies V2Schemas["ConfigRead"];

export const listenersConfigReadFixture = {
  state: configStateFixture,
  values: [
    { module: "listener", value: { name: "local", type: "udp", addresses: ["127.0.0.1"], port: 15353, strategy: "default", hosts: "local" } },
    { module: "listener", value: { name: "https", type: "doh", routes: [{ path: "/dns-query", strategy: "default" }], endpoints: [{ name: "loopback", addresses: ["127.0.0.1"], port: 18443, tls: { mode: "external" }, client_ip: { source: "forwarded_header", header: "X-Forwarded-For", trusted_proxies: ["127.0.0.1/32"], on_missing: "reject", on_invalid: "reject" } }] } },
  ],
  effective: [],
  references: [],
  inbound_references: [],
  runtime: [
    { module: "listener", name: "local", bindings: [{ endpoint_name: null, address: "127.0.0.1", port: 15353, transport: "udp", accepting: true }] },
    { module: "listener", name: "https", bindings: [{ endpoint_name: "loopback", address: "127.0.0.1", port: 18443, transport: "doh", accepting: true }] },
  ],
} satisfies V2Schemas["ConfigRead"];

export const clientsConfigReadFixture = {
  state: configStateFixture,
  values: [
    { module: "clients", value: { name: "desktop", client_id: "Desktop-01", match: { ips: ["192.0.2.10", "2001:db8::/64"] }, strategy: "default", cache: { enabled: true }, edns_client_subnet: { mode: "disabled" } } },
    { module: "clients", value: { name: "mobile", client_id: "Mobile-01", match: { ips: [] } } },
  ],
  effective: [{ path: "clients.desktop.cache.enabled", source: "client", value: true }],
  references: [],
  inbound_references: [],
  runtime: [],
} satisfies V2Schemas["ConfigRead"];

export const configSummaryFixture = {
  state: configStateFixture,
  modules: [
    { module: "listener", count: 2, names: ["local", "https"] },
    { module: "upstreams", count: 3, names: ["local", "secure-dns", "default-group"] },
    { module: "strategy", count: 1, names: ["default"] },
    { module: "hosts", count: 2, names: ["local", "office"] },
    { module: "rule_set", count: 2, names: ["domains", "custom"] },
    { module: "clients", count: 2, names: ["desktop", "mobile"] },
    { module: "outbound", count: 2, names: ["proxy-primary", "proxy-backup"] },
  ],
  listeners_accepting: 2,
  listeners_total: 2,
  resources_ready: 2,
  resources_total: 4,
  cache_snapshot: {
    state: "idle",
    owner_revision: "owner-1",
    generation: "3",
    file_bytes: "32768",
    last_success_at_ms: Date.parse("2026-09-07T00:00:00Z"),
    last_error: null,
  },
  restart_required: [],
} satisfies V2Schemas["ConfigSummary"];

export const onlineClientsFixture = {
  sampled_at_ms: serviceMetricsSampledAt,
  window_seconds: 60,
  state: "available",
  unavailable_reason: null,
  observed_seconds: null,
  total: 2,
  filtered_total: 2,
  page: 1,
  page_size: 10,
  items: [
    {
      key: "a1b2c3d4e5f60708090a0b0c",
      display_name: "desktop",
      configured: true,
      client_id: "desktop-01",
      client_ip: "192.168.10.14",
      transports: ["doh", "udp"],
      last_seen_at_ms: serviceMetricsSampledAt - 2_000,
    },
    {
      key: "f1e2d3c4b5a69788796a5b4c",
      display_name: "192.168.10.22",
      configured: false,
      client_id: null,
      client_ip: "192.168.10.22",
      transports: ["udp"],
      last_seen_at_ms: serviceMetricsSampledAt - 18_000,
    },
  ],
} satisfies V2Schemas["OnlineClientsResponse"];

export const serviceOverviewFixture = {
  window: "1h",
  sampled_at_ms: serviceMetricsSampledAt,
  available: true,
  data_source: "detail_store",
  detail_status: "ready",
  total_queries: "12480",
  cache_hit_rate: 84.5,
  avg_client_response_ms: 2.4,
  avg_upstream_response_ms: 27.8,
  upstream_total_queries: "1390",
  sources: {
    cache_hit: "9100",
    optimistic_hit: "1445",
    hosts: "510",
    upstream: "1390",
    other: "35",
  },
  transports: { udp: "4200", tcp: "380", doh: "7900" },
  rcodes: [
    { rcode: "NOERROR", count: "11820" },
    { rcode: "NXDOMAIN", count: "590" },
    { rcode: "SERVFAIL", count: "70" },
  ],
  qtypes: [
    { qtype: "A", count: "7140" },
    { qtype: "AAAA", count: "2680" },
    { qtype: "HTTPS", count: "1920" },
    { qtype: "SRV", count: "420" },
    { qtype: "TXT", count: "320" },
  ],
  upstreams: [
    { name: "secure-dns", queries: "1120", success_rate: 99.6, avg_duration_ms: 34.2 },
    { name: "local", queries: "270", success_rate: 100, avg_duration_ms: 0.4 },
  ],
  top_clients: [
    {
      key: "Desktop-01",
      display_name: "desktop",
      configured: true,
      matched_client_id: "Desktop-01",
      client_ip: "192.0.2.10",
      queries: "5240",
      share_percent: 42.0,
      cache_hit_rate: 86.2,
      avg_duration_ms: 1.9,
      transports: ["doh", "udp"],
    },
    {
      key: "Mobile-01",
      display_name: "mobile",
      configured: true,
      matched_client_id: "Mobile-01",
      client_ip: "192.0.2.21",
      queries: "3120",
      share_percent: 25.0,
      cache_hit_rate: 88.4,
      avg_duration_ms: 1.4,
      transports: ["doh"],
    },
    {
      key: "192.0.2.45",
      display_name: "192.0.2.45",
      configured: false,
      matched_client_id: null,
      client_ip: "192.0.2.45",
      queries: "1860",
      share_percent: 14.9,
      cache_hit_rate: 79.1,
      avg_duration_ms: 3.6,
      transports: ["udp"],
    },
  ],
  top_domains: [
    {
      qname: "api.github.com",
      primary_qtype: "A",
      queries: "1840",
      share_percent: 14.7,
      upstream_queries: "210",
      error_queries: "4",
      top_error_rcode: "SERVFAIL",
      avg_duration_ms: 2.1,
    },
    {
      qname: "gateway.icloud.com",
      primary_qtype: "HTTPS",
      queries: "1420",
      share_percent: 11.4,
      upstream_queries: "160",
      error_queries: "0",
      top_error_rcode: null,
      avg_duration_ms: 1.5,
    },
    {
      qname: "slow.example.test",
      primary_qtype: "AAAA",
      queries: "320",
      share_percent: 2.6,
      upstream_queries: "290",
      error_queries: "48",
      top_error_rcode: "NXDOMAIN",
      avg_duration_ms: 68.4,
    },
  ],
  timeline: Array.from({ length: 12 }, (_, index) => ({
    bucket_start_ms: serviceMetricsSampledAt - (12 - index) * 7_200_000,
    cache_hit: String(650 + (index % 4) * 90),
    optimistic_hit: String(100 + (index % 3) * 25),
    upstream: String(90 + (index % 5) * 20),
    hosts: String(35 + (index % 2) * 15),
    other: "3",
  })),
  detail_bytes: "805306368",
  reference_size_bytes: "1073741824",
} satisfies V2Schemas["ServiceOverview"];

export const systemConfigReadFixture = {
  state: configStateFixture,
  restart_required: [],
  work_path: "D:/Projects/Rust/fluxdns/_fluxdns",
  rules_path: "D:/Projects/Rust/fluxdns/_fluxdns/rules",
  database_path: "D:/Projects/Rust/fluxdns/_fluxdns/statistics.db",
  records_path: "D:/Projects/Rust/fluxdns/_fluxdns/queries",
  webui_enabled: true,
  webui_address: "127.0.0.1",
  webui_port: 8080,
  public_origin: "http://127.0.0.1:8080",
} satisfies V2Schemas["SystemConfigRead"];

export const retentionStatusFixture = {
  policy: { retention: { days: 7, grace_days: 3, reference_size_bytes: 1_073_741_824 } },
  sampled_at_ms: Date.parse("2026-09-07T01:00:10Z"),
  detail_bytes: "805306368",
  cutoff_utc_date: "2026-08-28",
  last_completed_at_ms: Date.parse("2026-09-07T01:00:05Z"),
  next_scheduled_at_ms: Date.parse("2026-09-08T01:00:00Z"),
  pending_reclaim_bytes: "16777216",
} satisfies V2Schemas["RetentionStatus"];

export const v2QueryRecordsFixture = [
  {
    id: "2026-09-07.18",
    occurred_at_ms: Date.parse("2026-09-07T00:00:01Z"),
    identity: { client_id: "unknown-id", client_ip: "192.0.2.10" },
    matched: { source: "ip", matched_client_id: "Desktop-01" },
    current_client_name: "workstation",
    qname: "example.test.",
    qtype: "A",
    transport: "doh",
    rcode: "NOERROR",
    source: "upstream",
    outcome: "answered",
    cache: "miss",
    strategy_name: "default",
    upstream_target_name: "public",
    upstream_used_name: "public-1",
    cache_producer: null,
    duration_us: 123,
    dns_core_duration_us: 100,
    listener_name: 'doh-in',
    response_duration_us: 180,
    response_status: 'sent',
    cache_activity: { kind: 'write', outcome: 'inserted', upstream_target_name: null, upstream_used_name: null, response_class: 'positive', ttl_secs: 30, duration_us: null },
    answers: {
      state: "available",
      total_count: 1,
      records: [{ name: "example.test.", type: "A", ttl_seconds: 30, data: "192.0.2.1" }],
    },
  },
  {
    id: "2026-09-07.17",
    occurred_at_ms: Date.parse("2026-09-07T00:00:01Z"),
    identity: { client_id: null, client_ip: "192.0.2.20" },
    matched: { source: "none" },
    current_client_name: null,
    qname: "cached.example.test.",
    qtype: "AAAA",
    transport: "udp",
    rcode: "NOERROR",
    source: "cache",
    outcome: "answered",
    cache: "stale",
    strategy_name: "default",
    upstream_target_name: null,
    upstream_used_name: null,
    cache_producer: {
      strategy_name: "default",
      upstream_target_name: "public",
      upstream_used_name: "public-2",
    },
    duration_us: 42,
    dns_core_duration_us: 30,
    listener_name: 'udp-in',
    response_duration_us: 60,
    response_status: 'sent',
    cache_activity: { kind: 'refresh', outcome: 'updated', upstream_target_name: 'public', upstream_used_name: 'public-2', response_class: 'nodata', ttl_secs: 300, duration_us: 12_400 },
    answers: { state: "truncated", total_count: 20, records: [] },
  },
] satisfies V2Schemas["QueryRecord"][];

export const v2QueryPageFixture = {
  items: v2QueryRecordsFixture,
  previous_cursor: null,
  next_cursor: "cursor:older:2026-09-07.17",
  snapshot_cursor: { epoch: "stream-1", sequence: "42" },
  directory_revision: "clients-12",
  retention_revision: "9",
  available_from_ms: Date.parse("2026-08-28T00:00:00Z"),
} satisfies V2Schemas["QueryPage"];
