import { http, HttpResponse, ws } from "msw";
import type { AuthSession } from "@/shared/api/types";
import type { SaveRequest } from "@/shared/config/api";
import {
  hostsConfigReadFixture,
  configStateFixture,
  configSummaryFixture,
  clientsConfigReadFixture,
  dnsConfigReadFixture,
  logsConfigReadFixture,
  listenersConfigReadFixture,
  outboundConfigReadFixture,
  onlineClientsFixture,
  processMetricsFixture,
  ruleSetsConfigReadFixture,
  retentionStatusFixture,
  sessionFixture,
  serviceMetricsFixture,
  serviceOverviewFixture,
  setupReadyFixture,
  setupRequiredFixture,
  statisticsConfigReadFixture,
  strategiesConfigReadFixture,
  systemConfigReadFixture,
  upstreamsConfigReadFixture,
  v2QueryPageFixture,
  v2QueryRecordsFixture,
} from "./fixtures";
import { memoryAnalysisFixture, memorySnapshotFixture } from "./memory-fixtures";

let memoryAnalysis = structuredClone(memoryAnalysisFixture);

let authenticated = false;
let setupRequired = false;
let authenticatedName = sessionFixture.user.name;
const MOCK_ACCESS_TOKEN = "A".repeat(43);
const eventSocket = ws.link("ws://localhost:3000/api/v2/events");
const eventSocketHandler = eventSocket.addEventListener("connection", ({ client }) => {
  client.send(JSON.stringify({ type: "ready", protocol_version: 1, epoch: "mock-epoch" }));
  client.addEventListener("message", (event) => {
    if (typeof event.data !== "string") return;
    const message = JSON.parse(event.data) as { type?: string; subscription_id?: string };
    if (message.type === "subscribe_metrics" && message.subscription_id) {
      client.send(JSON.stringify({ type: "metrics", subscription_id: message.subscription_id, data: serviceMetricsFixture }));
    }
  });
});

function authorized(request: Request): boolean {
  return authenticated && request.headers.get("authorization") === `Bearer ${MOCK_ACCESS_TOKEN}`;
}

function authSession(): AuthSession {
  return {
    session: { ...sessionFixture, user: { name: authenticatedName } },
    access_token: MOCK_ACCESS_TOKEN,
    token_type: "Bearer",
    access_expires_at_ms: Date.now() + 300_000,
  };
}

export function setMockAuthenticated(value: boolean) {
  authenticated = value;
}

export function setMockSetupRequired(value: boolean) {
  setupRequired = value;
  if (value) authenticated = false;
}

export function resetMockState() {
  authenticated = false;
  setupRequired = false;
  authenticatedName = sessionFixture.user.name;
  memoryAnalysis = structuredClone(memoryAnalysisFixture);
}

function unauthorized() {
  return HttpResponse.json(
    { code: "AUTH_REQUIRED", message: "session required", request_id: "mock-auth-401", retryable: false, field_errors: [] },
    { status: 401, headers: { "X-Request-Id": "mock-auth-401" } },
  );
}

function v2Error(status: 400 | 401 | 404, code: "INVALID_ARGUMENT" | "AUTH_REQUIRED" | "NOT_FOUND", message: string) {
  const requestId = `mock-v2-${status}`;
  return HttpResponse.json(
    { code, message, request_id: requestId, retryable: false, field_errors: [] },
    { status, headers: { "X-Request-Id": requestId } },
  );
}

function readOnly<T extends object>(fixture: T) {
  return ({ request }: { request: Request }) => (authorized(request) ? HttpResponse.json(fixture) : unauthorized());
}

function readOnlyV2<T extends object>(fixture: T) {
  return ({ request }: { request: Request }) => (
    authorized(request) ? HttpResponse.json(fixture) : v2Error(401, "AUTH_REQUIRED", "session required")
  );
}

export const handlers = [
  eventSocketHandler,
  http.get("/api/v2/auth/setup", () => HttpResponse.json(setupRequired ? setupRequiredFixture : setupReadyFixture)),
  http.get("/api/v2/auth/session", ({ request }) => (authorized(request) ? HttpResponse.json(authSession().session) : unauthorized())),
  // mock 的 authenticated 仅模拟浏览器刷新会话；真实 Cookie/Origin 防护由后端与浏览器联测验证。
  http.post("/api/v2/auth/refresh", () => (authenticated ? HttpResponse.json(authSession()) : unauthorized())),
  http.post("/api/v2/auth/setup", async ({ request }) => {
    if (!setupRequired) {
      return HttpResponse.json(
        { code: "SETUP_ALREADY_COMPLETED", message: "setup already completed", request_id: "mock-setup-409", retryable: false, field_errors: [] },
        { status: 409 },
      );
    }
    const body = (await request.json()) as { username?: string; password?: string };
    if (!body.username || !body.password || body.password.length < 12) {
      return HttpResponse.json(
        { code: "INVALID_ARGUMENT", message: "invalid setup credentials", request_id: "mock-setup-400", retryable: false, field_errors: [] },
        { status: 400 },
      );
    }
    setupRequired = false;
    authenticated = true;
    authenticatedName = body.username;
    return HttpResponse.json(authSession(), { status: 201 });
  }),
  http.post("/api/v2/auth/login", async ({ request }) => {
    const body = (await request.json()) as { username?: string; password?: string };
    if (!body.username || !body.password) {
      return HttpResponse.json(
        { code: "AUTH_INVALID_CREDENTIALS", message: "invalid credentials", request_id: "mock-login-401", retryable: false, field_errors: [] },
        { status: 401 },
      );
    }
    authenticated = true;
    authenticatedName = body.username;
    return HttpResponse.json(authSession());
  }),
  http.post("/api/v2/auth/logout", ({ request }) => {
    if (authorized(request)) authenticated = false;
    return new HttpResponse(null, { status: 204 });
  }),
  http.post("/api/v2/auth/change-password", async ({ request }) => {
    if (!authorized(request)) return unauthorized();
    const body = (await request.json()) as { current_password?: string; new_password?: string };
    if (!body.current_password || !body.new_password || body.new_password.length < 12) {
      return v2Error(400, "INVALID_ARGUMENT", "invalid password");
    }
    return HttpResponse.json(authSession());
  }),
  http.get("/api/v2/system/runtime", readOnlyV2(processMetricsFixture)),
  http.get("/api/v2/system/memory", ({ request }) => authorized(request) ? HttpResponse.json(memoryAnalysis) : unauthorized()),
  http.post("/api/v2/system/memory/snapshot", ({ request }) => {
    if (!authorized(request)) return unauthorized();
    const previous = memoryAnalysis.snapshot;
    memoryAnalysis = {
      ...memoryAnalysis,
      previous_snapshot: previous,
      snapshot: { ...structuredClone(memorySnapshotFixture), snapshot_id: (BigInt(previous?.snapshot_id ?? "0") + 1n).toString() },
    };
    return HttpResponse.json(memoryAnalysis);
  }),
  http.get("/api/v2/service/metrics", readOnlyV2(serviceMetricsFixture)),
  http.get("/api/v2/service/online-clients", ({ request }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const params = new URL(request.url).searchParams;
    const q = (params.get("q") ?? "").trim().toLowerCase();
    const page = Math.max(1, Number(params.get("page") ?? "1") || 1);
    const pageSize = Math.max(1, Math.min(50, Number(params.get("page_size") ?? "10") || 10));
    const filtered = q
      ? onlineClientsFixture.items.filter((item) =>
          item.display_name.toLowerCase().includes(q)
          || (item.client_ip?.toLowerCase().includes(q) ?? false)
          || (item.client_id?.toLowerCase().includes(q) ?? false))
      : onlineClientsFixture.items;
    const offset = (page - 1) * pageSize;
    return HttpResponse.json({
      ...onlineClientsFixture,
      filtered_total: filtered.length,
      page,
      page_size: pageSize,
      items: filtered.slice(offset, offset + pageSize),
    });
  }),
  http.get("/api/v2/service/overview", ({ request }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const params = new URL(request.url).searchParams;
    const rawWindow = params.get("window");
    const window = rawWindow === "24h" || rawWindow === "7d" || rawWindow === "30d" ? rawWindow : "1h";
    const top = Math.max(1, Math.min(50, Number(params.get("top") ?? "10") || 10));
    const clientGroup = params.get("client_group") === "ip" ? "ip" : "client";
    const domainTab = params.get("domain_tab") === "slow" ? "slow" : params.get("domain_tab") === "error" ? "error" : "all";
    const topClients = clientGroup === "ip"
      ? serviceOverviewFixture.top_clients.map((item) => ({
          ...item,
          key: item.client_ip ?? item.key,
          display_name: item.client_ip ?? item.display_name,
        }))
      : serviceOverviewFixture.top_clients;
    const topDomains = [...serviceOverviewFixture.top_domains]
      .filter((item) => (domainTab === "error" ? Number(item.error_queries) > 0 : true))
      .sort((a, b) => (
        domainTab === "slow"
          ? b.avg_duration_ms - a.avg_duration_ms
          : domainTab === "error"
            ? Number(b.error_queries) - Number(a.error_queries)
            : Number(b.queries) - Number(a.queries)
      ))
      .slice(0, top);
    return HttpResponse.json({
      ...serviceOverviewFixture,
      window,
      top_clients: topClients.slice(0, top),
      top_domains: topDomains,
    });
  }),
  http.post("/api/v2/diagnostics/route-simulate", async ({ request }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const body = (await request.json()) as { qname?: string; qtype?: string; listener?: string; client_ip?: string; client_id?: string };
    return HttpResponse.json({
      qname: (body.qname ?? "example.com").toLowerCase(),
      qtype: (body.qtype ?? "A").toUpperCase(),
      listener: body.listener ?? "local",
      client: { source: body.client_id ? "id" : body.client_ip ? "ip" : "none", name: body.client_id || body.client_ip ? "desktop" : null, client_id: body.client_id ?? null },
      strategy: "default",
      matched_rule: { kind: "default", ordinal: null, resource: null, matcher: null },
      target_upstream: "default-group",
      target_kind: "group",
      target_members: ["secure-dns", "local"],
      effective_cache: { enabled: true, optimistic: true },
      effective_ttl: { enabled: true, min: "30s", max: "1h", source: "strategy" },
      effective_ecs: { mode: "disabled", custom_ip: null, source: "strategy" },
      duration_us: 42,
    });
  }),
  http.post("/api/v2/diagnostics/upstream-test", async ({ request }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const body = (await request.json()) as { upstream_name?: string; qname?: string; qtype?: string };
    return HttpResponse.json({
      upstream_name: body.upstream_name ?? "secure-dns",
      qname: body.qname ?? "example.com",
      qtype: body.qtype ?? "A",
      tested_at_ms: Date.now(),
      items: [
        { name: body.upstream_name ?? "secure-dns", kind: "doh", status: "ok", rtt_ms: 28, rcode: "NOERROR", answers: [{ name: `${body.qname ?? "example.com"}.`, type: body.qtype ?? "A", ttl_seconds: 300, data: "93.184.216.34" }] },
      ],
    });
  }),
  http.post("/api/v2/diagnostics/outbound-test", async ({ request }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const body = (await request.json()) as { outbound_names?: string[]; target?: "cloudflare_204" | "gstatic_204" | "cloudflare_doh" };
    const names = body.outbound_names && body.outbound_names.length > 0
      ? body.outbound_names
      : outboundConfigReadFixture.values.flatMap((v) => (v.module === "outbound" ? [v.value.name] : []));
    return HttpResponse.json({
      target: body.target ?? "cloudflare_204",
      tested_at_ms: Date.now(),
      items: names.map((name, idx) => ({
        name,
        status: "ok",
        rtt_ms: 42 + idx * 35,
        http_status: 204,
      })),
    });
  }),
  http.post("/api/v2/resources/refresh", async ({ request }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const body = (await request.json()) as { module: "hosts" | "rule_set"; name?: string };
    return HttpResponse.json({
      module: body.module,
      items: [{ name: body.name ?? (body.module === "hosts" ? "office" : "domains"), condition: "ready", refreshed: true, busy: false, duration_ms: 120 }],
    });
  }),
  http.get("/api/v2/resources/refresh-logs", ({ request }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const url = new URL(request.url);
    const mod = url.searchParams.get("module") === "hosts" ? "hosts" : "rule_set";
    const statusFilter = url.searchParams.get("status");
    const nameFilter = url.searchParams.get("name");
    const allItems = mod === "rule_set"
      ? [
          { id: "2", name: "domains", source_type: "remote", trigger: "scheduled", status: "succeeded", occurred_at_ms: Date.now() - 60_000, duration_ms: 340, condition_after: "ready", item_count: 1200 },
          { id: "1", name: "ads", source_type: "remote", trigger: "scheduled", status: "failed", occurred_at_ms: Date.now() - 180_000, duration_ms: 5002, condition_after: "stale", item_count: null, diagnostic: { stage: "resource_fetch", code: "RESOURCE_TIMEOUT", message: "远程拉取超时。" } },
        ]
      : [];
    const filtered = allItems.filter((item) => {
      if (nameFilter && item.name !== nameFilter) return false;
      if (statusFilter === "failed" && item.status !== "failed" && item.status !== "fallback") return false;
      return true;
    });
    return HttpResponse.json({
      module: mod,
      total_succeeded: allItems.filter((i) => i.status === "succeeded" || i.status === "not_modified").length,
      total_failed: allItems.filter((i) => i.status === "failed" || i.status === "fallback").length,
      items: filtered,
    });
  }),
  http.post("/api/v2/events/ticket", ({ request }) => authorized(request)
    ? HttpResponse.json({ ticket: "T".repeat(43), expires_at_ms: Date.now() + 30_000 }, { status: 201 })
    : v2Error(401, "AUTH_REQUIRED", "session required")),
  http.get("/api/v2/config/state", readOnlyV2(configStateFixture)),
  http.get("/api/v2/config/summary", readOnlyV2(configSummaryFixture)),
  http.get("/api/v2/config/system", readOnlyV2(systemConfigReadFixture)),
  http.get("/api/v2/config/modules/:module", ({ request, params }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const fixture = {
      dns: dnsConfigReadFixture,
      clients: clientsConfigReadFixture,
      hosts: hostsConfigReadFixture,
      listener: listenersConfigReadFixture,
      statistics: statisticsConfigReadFixture,
      strategy: strategiesConfigReadFixture,
      logs: logsConfigReadFixture,
      outbound: outboundConfigReadFixture,
      rule_set: ruleSetsConfigReadFixture,
      upstreams: upstreamsConfigReadFixture,
    }[String(params.module)];
    return fixture
      ? HttpResponse.json(fixture)
      : v2Error(404, "NOT_FOUND", "module fixture not found");
  }),
  http.post("/api/v2/config/save", async ({ request }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const body = await request.json() as Partial<SaveRequest> | null;
    if (!Array.isArray(body?.changes) || body.changes.length < 1 || body.changes.length > 128) {
      return v2Error(400, "INVALID_ARGUMENT", "invalid changes length");
    }
    const shortensHistory = body.changes.some(({ module, change }) => module === "statistics"
      && (change.retention?.days ?? 7) < statisticsConfigReadFixture.values[0].value.retention.days);
    if (shortensHistory && !body.confirm_retention_shortening) {
      return HttpResponse.json({ code: "CONFIRMATION_REQUIRED", message: "retention shortening", request_id: "mock-v2-409", retryable: false, field_errors: [] }, { status: 409 });
    }
    return HttpResponse.json({ state: configStateFixture, persisted: true });
  }),
  http.post("/api/v2/config/reload", readOnlyV2({ state: configStateFixture })),
  http.post("/api/v2/config/persist", readOnlyV2({ state: configStateFixture })),
  http.get("/api/v2/retention", readOnlyV2(retentionStatusFixture)),
  http.post("/api/v2/retention/preview", async ({ request }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const body = await request.json() as { policy: { retention: { days?: number } } };
    return HttpResponse.json({ sampled_at_ms: Date.now(), detail_bytes: "805306368", proposed_cutoff_utc_date: "2026-09-01", shortens_history: (body.policy.retention.days ?? 7) < 7 });
  }),
  http.post("/api/v2/queries/search", async ({ request }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const body = await request.json() as { filter?: { from_ms?: number; to_ms?: number }; page_size?: number };
    if (!body.filter || !Number.isSafeInteger(body.filter.from_ms) || !Number.isSafeInteger(body.filter.to_ms)) {
      return v2Error(400, "INVALID_ARGUMENT", "query time range is required");
    }
    if (!Number.isSafeInteger(body.page_size) || Number(body.page_size) < 1 || Number(body.page_size) > 100) {
      return v2Error(400, "INVALID_ARGUMENT", "page size outside contract");
    }
    return HttpResponse.json({ ...v2QueryPageFixture, items: v2QueryPageFixture.items.slice(0, Number(body.page_size)) });
  }),
  http.get("/api/v2/queries/:recordId", ({ request, params }) => {
    if (!authorized(request)) return v2Error(401, "AUTH_REQUIRED", "session required");
    const record = v2QueryRecordsFixture.find(({ id }) => id === params.recordId);
    return record
      ? HttpResponse.json({ record, directory_revision: v2QueryPageFixture.directory_revision })
      : v2Error(404, "NOT_FOUND", "record fixture not found");
  }),
];
