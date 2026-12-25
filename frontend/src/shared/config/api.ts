import { apiV2Request } from "@/shared/api/client";
import type { components } from "@/shared/api/generated-v2";

type Schemas = components["schemas"];

export type ConfigModule = Schemas["ConfigModule"];
export type ConfigRead = Schemas["ConfigRead"];
export type ConfigState = Schemas["ConfigState"];
export type ConfigSummary = Schemas["ConfigSummary"];
export type SystemConfigRead = Schemas["SystemConfigRead"];
export type HostsFileContentRead = Schemas["HostsFileContentRead"];
export type HostsFileContentWriteRequest = Schemas["HostsFileContentWriteRequest"];
export type HostsFileContentWriteResult = Schemas["HostsFileContentWriteResult"];
// OpenAPI 的默认布尔值由后端填充；生成类型将其视为已填充。
type GeneratedSaveRequest = Schemas["SaveRequest"];
export type SaveRequest = Pick<GeneratedSaveRequest, "changes"> & Partial<Omit<GeneratedSaveRequest, "changes">>;

// Runtime prepare 可能等待大体积远程规则下载，给服务端截止时间留出余量。
const PREPARE_TIMEOUT_MS = 135_000;

export function fetchConfigState(signal?: AbortSignal): Promise<ConfigState> {
  return apiV2Request("/config/state", { signal });
}

export function fetchConfigSummary(signal?: AbortSignal): Promise<ConfigSummary> {
  return apiV2Request("/config/summary", { signal });
}

export function fetchConfigModule(module: ConfigModule, signal?: AbortSignal): Promise<ConfigRead> {
  return apiV2Request(`/config/modules/${encodeURIComponent(module)}`, { signal });
}

export function fetchSystemConfig(signal?: AbortSignal): Promise<SystemConfigRead> {
  return apiV2Request("/config/system", { signal });
}

/** 同步应用变更；persisted 为 false 时已生效但未写盘。 */
export function saveConfig(request: SaveRequest): Promise<Schemas["SaveResult"]> {
  return apiV2Request("/config/save", { method: "POST", body: request, timeoutMs: PREPARE_TIMEOUT_MS });
}

/** 验证并应用磁盘配置，不发送请求体。 */
export function reloadConfig(): Promise<Schemas["ReloadResult"]> {
  return apiV2Request("/config/reload", { method: "POST", timeoutMs: PREPARE_TIMEOUT_MS });
}

/** 用运行配置覆盖磁盘，不更换 Runtime。 */
export function persistConfig(): Promise<Schemas["PersistResult"]> {
  return apiV2Request("/config/persist", { method: "POST" });
}

/** 读取已配置本地文件型 Hosts 的原文与哈希，供前端可视化编辑。 */
export function fetchHostsFileContent(name: string, signal?: AbortSignal): Promise<HostsFileContentRead> {
  return apiV2Request(`/hosts/${encodeURIComponent(name)}/content`, { signal });
}

/** 校验、原子保存本地文件型 Hosts 并立即热刷新生效。 */
export function saveHostsFileContent(
  name: string,
  request: HostsFileContentWriteRequest,
): Promise<HostsFileContentWriteResult> {
  return apiV2Request(`/hosts/${encodeURIComponent(name)}/content`, {
    method: "POST",
    body: request,
    timeoutMs: 30_000,
  });
}
