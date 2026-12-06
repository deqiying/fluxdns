import type { components } from "@/shared/api/generated-v2";
import { processMetricsFixture } from "./fixtures";

type Schemas = components["schemas"];
const available = (value: string): Schemas["BytesMeasurement"] => ({ state: "available", value });
const sampledAt = Date.parse("2026-09-09T06:03:00Z");

/** 仅供显式 DEV mock 与测试的确定性夹具；正式页面不生成模拟读数。 */
export const memoryOsFixture: Schemas["MemoryOsSample"] = {
  sampled_at_ms: sampledAt,
  rss_bytes: available("132120576"), peak_rss_bytes: available("136314880"),
  anonymous_bytes: available("113246208"), file_bytes: available("18874368"), shared_bytes: available("0"),
  pss_bytes: available("131072000"), private_dirty_bytes: available("112197632"), swap_bytes: available("0"),
};

export const memorySnapshotFixture: Schemas["MemorySnapshot"] = {
  snapshot_id: "1", sampled_at_ms: sampledAt, runtime_revision: "12",
  modules: [
    {
      id: "rules", state: "available", estimated_bytes: "5242880", estimate_version: "rule-payload-v1",
      counters: [{ key: "unique_indexes", value: "2", kind: "count" }, { key: "retained_indexes", value: "1", kind: "count" }],
      rules: [
        { resource: "fixture-blocklist", selector: "domain", rule_count: "40000", estimated_bytes: "4194304", holders: ["worker", "policy"], retained: false },
        { resource: "fixture-blocklist", selector: "domain", rule_count: "10000", estimated_bytes: "1048576", holders: ["initial"], retained: true },
      ],
    },
    {
      id: "dns_cache", state: "available", estimated_bytes: "327680", estimate_version: "cache-payload-v1", rules: [],
      counters: [
        { key: "entries", value: "1420", kind: "count" },
        { key: "fresh_entries", value: "980", kind: "count" },
        { key: "stale_entries", value: "390", kind: "count" },
        { key: "expired_retained_entries", value: "50", kind: "count" },
        { key: "weighted_size", value: "1258291", kind: "billing_bytes" },
        { key: "max_weight", value: "16777216", kind: "budget_bytes" },
        { key: "cache_hits", value: "8420", kind: "count" },
        { key: "cache_misses", value: "612", kind: "count" },
        { key: "cache_evictions", value: "14", kind: "count" },
        { key: "covering_index_keys", value: "18", kind: "count" },
      ],
    },
    {
      id: "details_ws", state: "available", estimated_bytes: null, estimate_version: null, rules: [],
      counters: [
        { key: "replay_records", value: "32", kind: "count" },
        { key: "replay_batches", value: "2", kind: "count" },
        { key: "replay_billing_bytes", value: "8192", kind: "billing_bytes" },
        { key: "ws_connections", value: "1", kind: "count" },
      ],
    },
    {
      id: "statistics_queues", state: "available", estimated_bytes: null, estimate_version: null, rules: [],
      counters: [
        { key: "active_events", value: "10", kind: "count" },
        { key: "pending_batches", value: "1", kind: "count" },
        { key: "pending_events", value: "5", kind: "count" },
        { key: "committed_batches", value: "24", kind: "count" },
        { key: "ingress_queue", value: "2", kind: "count" },
        { key: "cache_commit_queue", value: "1", kind: "count" },
        { key: "detail_projection_queue", value: "0", kind: "count" },
      ],
    },
    {
      id: "sqlite", state: "available", estimated_bytes: "2097152", estimate_version: "sqlite3-memory-v1", rules: [],
      counters: [
        { key: "sqlite_memory_used", value: "2097152", kind: "measured_bytes" },
        { key: "sqlite_memory_highwater", value: "4194304", kind: "measured_bytes" },
        { key: "stats_pool_connections", value: "2", kind: "count" },
        { key: "stats_pool_idle", value: "2", kind: "count" },
        { key: "active_leases", value: "2", kind: "count" },
        { key: "lease_budget", value: "8", kind: "count" },
        { key: "cached_detail_writer", value: "1", kind: "count" },
      ],
    },
    {
      id: "allocator", state: "available", estimated_bytes: "12582912", estimate_version: "glibc-mallinfo2-v1", rules: [],
      counters: [
        { key: "allocator_allocated_bytes", value: "12582912", kind: "measured_bytes" },
        { key: "allocator_retained_bytes", value: "6291456", kind: "measured_bytes" },
        { key: "allocator_mmap_bytes", value: "1048576", kind: "measured_bytes" },
        { key: "allocator_arena_bytes", value: "18874368", kind: "measured_bytes" },
        { key: "allocator_trim_count", value: "3", kind: "count" },
      ],
    },
    {
      id: "connections", state: "available", estimated_bytes: null, estimate_version: null, rules: [],
      counters: [
        { key: "active_tcp_sessions", value: "2", kind: "count" },
        { key: "active_doh_sessions", value: "1", kind: "count" },
        { key: "upstream_doh_clients", value: "2", kind: "count" },
        { key: "ws_connections", value: "1", kind: "count" },
        { key: "open_fds", value: "42", kind: "count" },
        { key: "threads", value: "12", kind: "count" },
      ],
    },
  ],
};

export const memoryAnalysisFixture: Schemas["MemoryAnalysis"] = {
  process_id: processMetricsFixture.host.process_id,
  started_at_ms: processMetricsFixture.started_at_ms,
  sample_interval_seconds: 30, gap_after_seconds: 75, os: memoryOsFixture,
  trend: [
    { ...memoryOsFixture, sampled_at_ms: sampledAt - 90_000, rss_bytes: available("130023424") },
    { ...memoryOsFixture, sampled_at_ms: sampledAt - 60_000, rss_bytes: available("131072000") },
    { ...memoryOsFixture, sampled_at_ms: sampledAt - 30_000 }, memoryOsFixture,
  ],
  snapshot: null, previous_snapshot: null, collection_state: "idle", last_failure: null,
};
