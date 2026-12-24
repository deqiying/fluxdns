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

export const overviewKey = (window: "1h" | "24h" = "24h") => ["api", "v2", "service", "overview", window] as const;

export function fetchServiceOverview(window: "1h" | "24h" = "24h", signal?: AbortSignal): Promise<ServiceOverview> {
  return apiV2Request(`/service/overview?window=${window}`, { signal });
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
