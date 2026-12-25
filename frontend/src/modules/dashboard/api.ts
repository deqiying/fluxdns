import type { components } from "@/shared/api/generated-v2";
import { apiV2Request } from "@/shared/api/client";

export type ServiceMetrics = components["schemas"]["ServiceMetrics"];
export type OnlineClientsResponse = components["schemas"]["OnlineClientsResponse"];
export type OnlineClientItem = components["schemas"]["OnlineClientItem"];

export interface OnlineClientsParams {
  q?: string;
  page?: number;
  page_size?: number;
}

export const serviceMetricsKey = ["api", "v2", "service", "metrics"] as const;

export const onlineClientsKey = (params: OnlineClientsParams = {}) => [
  "api",
  "v2",
  "service",
  "online-clients",
  params.q ?? "",
  params.page ?? 1,
  params.page_size ?? 10,
] as const;

export function getServiceMetrics(signal?: AbortSignal): Promise<ServiceMetrics> {
  return apiV2Request<ServiceMetrics>("/service/metrics", { signal });
}

export function getOnlineClients(
  params: OnlineClientsParams = {},
  signal?: AbortSignal,
): Promise<OnlineClientsResponse> {
  const search = new URLSearchParams();
  if (params.q) search.set("q", params.q);
  if (params.page !== undefined) search.set("page", String(params.page));
  if (params.page_size !== undefined) search.set("page_size", String(params.page_size));
  const qs = search.toString();
  return apiV2Request<OnlineClientsResponse>(
    qs ? `/service/online-clients?${qs}` : "/service/online-clients",
    { signal },
  );
}
