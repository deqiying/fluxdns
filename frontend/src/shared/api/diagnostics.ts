import { apiV2Request } from "./client";
import type { components } from "./generated-v2";

type Schemas = components["schemas"];

export type ServiceOverview = Schemas["ServiceOverview"];
export type RouteSimulateRequest = Schemas["RouteSimulateRequest"];
export type RouteSimulateResult = Schemas["RouteSimulateResult"];
export type UpstreamTestRequest = Schemas["UpstreamTestRequest"];
export type UpstreamTestResult = Schemas["UpstreamTestResult"];
export type ResourceRefreshRequest = Schemas["ResourceRefreshRequest"];
export type ResourceRefreshResult = Schemas["ResourceRefreshResult"];

export type OverviewWindow = ServiceOverview["window"];
export type OverviewClientGroup = "client" | "ip";
export type OverviewDomainTab = "all" | "slow" | "error";

export interface ServiceOverviewParams {
  window?: OverviewWindow;
  top?: number;
  clientGroup?: OverviewClientGroup;
  domainTab?: OverviewDomainTab;
}

export const overviewKey = (params: ServiceOverviewParams = {}) => [
  "api",
  "v2",
  "service",
  "overview",
  params.window ?? "24h",
  params.top ?? 10,
  params.clientGroup ?? "client",
  params.domainTab ?? "all",
] as const;

export function fetchServiceOverview(params: ServiceOverviewParams = {}, signal?: AbortSignal): Promise<ServiceOverview> {
  const search = new URLSearchParams();
  search.set("window", params.window ?? "24h");
  if (params.top !== undefined) search.set("top", String(params.top));
  if (params.clientGroup) search.set("client_group", params.clientGroup);
  if (params.domainTab) search.set("domain_tab", params.domainTab);
  return apiV2Request(`/service/overview?${search.toString()}`, { signal });
}

export function simulateRoute(request: RouteSimulateRequest): Promise<RouteSimulateResult> {
  return apiV2Request("/diagnostics/route-simulate", { method: "POST", body: request });
}

export function testUpstream(request: UpstreamTestRequest): Promise<UpstreamTestResult> {
  return apiV2Request("/diagnostics/upstream-test", { method: "POST", body: request, timeoutMs: 12_000 });
}

export function refreshResources(request: ResourceRefreshRequest): Promise<ResourceRefreshResult> {
  return apiV2Request("/resources/refresh", { method: "POST", body: request, timeoutMs: 20_000 });
}
