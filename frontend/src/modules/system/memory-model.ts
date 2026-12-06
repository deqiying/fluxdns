import type { components } from "@/shared/api/generated-v2";
import type { MemoryAnalysis } from "./api";

type Schemas = components["schemas"];
export type MemoryModule = Schemas["MemoryModule"];
export type MemoryOsSample = Schemas["MemoryOsSample"];
export type BytesMeasurement = Schemas["BytesMeasurement"];
export const moduleLabels: Record<MemoryModule["id"], string> = {
  rules: "规则索引",
  dns_cache: "DNS 响应缓存",
  details_ws: "解析记录 / WebSocket",
  statistics_queues: "统计与队列",
  sqlite: "SQLite 工作内存",
  allocator: "分配器保留空间",
  connections: "连接与运行时句柄",
};
export const counterLabels: Record<string, string> = {
  unique_indexes: "唯一索引",
  retained_indexes: "保留索引",
  entries: "总条目数",
  fresh_entries: "有效条目",
  stale_entries: "乐观缓存（过期可用）",
  expired_retained_entries: "待清理过期条目",
  weighted_size: "淘汰权重",
  max_weight: "权重上限",
  cache_hits: "累计命中",
  cache_misses: "累计未命中",
  cache_evictions: "累计淘汰",
  covering_index_keys: "ECS 覆盖索引键",
  replay_records: "回放记录",
  replay_batches: "回放批次",
  replay_billing_bytes: "回放计费",
  ws_connections: "WS 连接",
  active_events: "活跃事件",
  pending_batches: "待处理批次",
  pending_events: "待处理事件",
  committed_batches: "已提交批次台账",
  ingress_queue: "入口队列",
  cache_commit_queue: "缓存提交队列",
  detail_projection_queue: "明细投影队列",
  sqlite_memory_used: "SQLite 当前实占",
  sqlite_memory_highwater: "SQLite 历史峰值",
  stats_pool_connections: "统计库连接池",
  stats_pool_idle: "统计库空闲连接",
  active_leases: "明细活跃租约",
  lease_budget: "明细租约预算",
  cached_detail_writer: "复用当日写入连接",
  allocator_allocated_bytes: "分配器活跃堆",
  allocator_retained_bytes: "未归还空闲堆",
  allocator_mmap_bytes: "mmap 独立映射",
  allocator_arena_bytes: "Arena 总量",
  allocator_trim_count: "已触发归还次数",
  active_tcp_sessions: "活跃 TCP 会话",
  active_doh_sessions: "活跃 DoH 会话",
  upstream_doh_clients: "上游 DoH 客户端池",
  open_fds: "打开文件描述符",
  threads: "进程线程数",
};

const measuredEstimateVersions = new Set(["sqlite3-memory-v1", "glibc-mallinfo2-v1"]);

export function counterKindLabel(kind: MemoryModule["counters"][number]["kind"]): string {
  switch (kind) {
    case "measured_bytes":
      return "实测字节";
    case "billing_bytes":
      return "计费字节，非内存";
    case "budget_bytes":
      return "预算，非实占";
    case "count":
      return "计数";
  }
}

export function moduleBasisBadge(
  module: MemoryModule | undefined,
  bytes: bigint | null,
): { label: string; kind: "measured" | "estimated" | "count" | "muted" } {
  if (bytes !== null && module?.state === "available") {
    if (module.estimate_version && measuredEstimateVersions.has(module.estimate_version)) {
      return { label: "实测字节 · 引擎探针", kind: "measured" };
    }
    return { label: "已知载荷 · 非完整内存", kind: "estimated" };
  }
  if (module?.state === "available") return { label: "仅运行时计数", kind: "count" };
  if (module?.state === "busy") return { label: "采集忙碌", kind: "muted" };
  return { label: "未接入字节探针", kind: "muted" };
}

function findCounterBytes(module: MemoryModule | undefined, key: string): bigint | null {
  const counter = module?.counters.find((item) => item.key === key);
  return counter ? parseMemoryBytes(counter.value) : null;
}

/** 仅基于当前快照的真实读数生成诊断提示，绝不推算或拼凑未归因差额。 */
export function memoryDiagnosticHints(data: MemoryAnalysis): string[] {
  const hints: string[] = [];
  const swap = measuredBytes(data.os.swap_bytes);
  if (swap !== null && swap > 0n) {
    hints.push(`当前有 ${formatMemoryBytes(swap)} 匿名页位于 Swap，建议关注容器内存配额或负载峰值。`);
  }
  const snapshot = data.snapshot;
  if (!snapshot) return hints;
  const allocator = snapshot.modules.find((item) => item.id === "allocator");
  const retained = findCounterBytes(allocator, "allocator_retained_bytes");
  if (retained !== null && retained >= 8n * 1_048_576n) {
    hints.push(`分配器未归还空闲堆 ${formatMemoryBytes(retained)}，多为 glibc arena 复用缓存而非泄漏；后台会按周期尝试归还 OS。`);
  }
  const rules = snapshot.modules.find((item) => item.id === "rules");
  const retainedIndexes = findCounterBytes(rules, "retained_indexes");
  if (retainedIndexes !== null && retainedIndexes > 0n) {
    hints.push(`规则索引存在 ${retainedIndexes.toLocaleString("zh-CN")} 个保留旧索引，待旧引用释放后回收。`);
  }
  const cache = snapshot.modules.find((item) => item.id === "dns_cache");
  const fresh = findCounterBytes(cache, "fresh_entries");
  const stale = findCounterBytes(cache, "stale_entries");
  const expired = findCounterBytes(cache, "expired_retained_entries");
  if (fresh !== null && stale !== null && expired !== null && (stale > 0n || expired > 0n)) {
    hints.push(
      `DNS 缓存分布：有效 ${fresh.toLocaleString("zh-CN")} / 乐观可用 ${stale.toLocaleString("zh-CN")} / 待清理过期 ${expired.toLocaleString("zh-CN")}。`,
    );
  }
  return hints;
}

/** API 字节必须是无损十进制 u64；非法值不能作为 0 使用。 */
export function parseMemoryBytes(value: string | null | undefined): bigint | null {
  if (typeof value !== "string" || !/^(0|[1-9][0-9]{0,19})$/.test(value)) return null;
  const bytes = BigInt(value);
  return bytes <= 18_446_744_073_709_551_615n ? bytes : null;
}

export function measuredBytes(value: BytesMeasurement): bigint | null {
  return value.state === "available" ? parseMemoryBytes(value.value) : null;
}

/** 内存分析统一 MiB，四舍五入在 BigInt 上完成，不丢失大整数精度。 */
export function formatMemoryBytes(bytes: bigint | null): string {
  if (bytes === null) return "未采集";
  const negative = bytes < 0n;
  const abs = negative ? -bytes : bytes;
  const tenths = (abs * 10n + 524_288n) / 1_048_576n;
  return `${negative ? "−" : ""}${tenths / 10n}.${tenths % 10n} MiB`;
}

/** 非原子 OS 读数必须逐字节一致才画分项，绝不按比例修正或补差额。 */
export function rssComposition(os: MemoryOsSample): { values: bigint[]; reason: string | null } {
  const rss = measuredBytes(os.rss_bytes);
  const parts = [os.anonymous_bytes, os.file_bytes, os.shared_bytes].map(measuredBytes);
  if (rss === null || parts.some((part) => part === null)) return { values: [], reason: "分项不完整，无法绘制 RSS 构成。" };
  const values = parts as bigint[];
  if (rss <= 0n) return { values: [], reason: "RSS 总量非正，无法绘制构成。" };
  if (values.reduce((sum, value) => sum + value, 0n) !== rss) return { values: [], reason: "分项总和与 RSS 不一致；OS 采样不是原子快照，保留原始读数，不修正分项。" };
  return { values, reason: null };
}

/** previous_snapshot 由服务端保证同进程；只消费同一响应，绝不引用上一轮客户端缓存。 */
export function moduleDelta(data: MemoryAnalysis, module: MemoryModule): bigint | null {
  const current = data.snapshot;
  const previous = data.previous_snapshot;
  if (!current || !previous || current.snapshot_id === previous.snapshot_id || current.runtime_revision !== previous.runtime_revision) return null;
  const before = previous.modules.find((item) => item.id === module.id);
  if (!before || module.state !== "available" || before.state !== "available"
      || !module.estimate_version || module.estimate_version !== before.estimate_version) return null;
  const nowBytes = parseMemoryBytes(module.estimated_bytes);
  const oldBytes = parseMemoryBytes(before.estimated_bytes);
  return nowBytes === null || oldBytes === null ? null : nowBytes - oldBytes;
}

export type TrendKey = "rss_bytes" | "anonymous_bytes" | "file_bytes";
export interface MemoryPoint { at: number; bytes: bigint }

/** 保持服务端顺序；缺测、过长间隔和倒序点各自形成断点，不插值、不补样本。 */
export function memoryTrendSegments(samples: MemoryOsSample[], key: TrendKey, gapSeconds: number): MemoryPoint[][] {
  const segments: MemoryPoint[][] = [];
  let segment: MemoryPoint[] = [];
  let previousAt: number | null = null;
  for (const sample of samples) {
    const at = sample.sampled_at_ms;
    const bytes = measuredBytes(sample[key]);
    const validTime = Number.isSafeInteger(at) && at >= 0;
    const broken = previousAt !== null && (at <= previousAt || at - previousAt > gapSeconds * 1_000);
    if (!validTime || bytes === null || broken) {
      if (segment.length) segments.push(segment);
      segment = [];
    }
    if (validTime && bytes !== null) segment.push({ at, bytes });
    previousAt = validTime ? at : null;
  }
  if (segment.length) segments.push(segment);
  return segments;
}
