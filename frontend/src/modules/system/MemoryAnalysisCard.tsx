import { Fragment, useId, useRef, useState, type KeyboardEvent } from "react";
import { Button, Tooltip } from "antd";
import { AlertTriangle, ChevronRight, RefreshCw } from "lucide-react";
import { getSafeErrorMessage, safeText } from "@/shared/api/errors";
import { InfoTip } from "@/shared/components/InfoTip";
import { formatEpochMillis } from "@/shared/formatters";
import { useServerTimeZone } from "@/shared/time/TimeZoneContext";
import type { MemoryAnalysis } from "./api";
import { useMemoryAnalysis } from "./memory-hooks";
import {
  counterKindLabel,
  counterLabels,
  formatMemoryBytes,
  measuredBytes,
  memoryDiagnosticHints,
  moduleBasisBadge,
  moduleDelta,
  moduleLabels,
  parseMemoryBytes,
  rssComposition,
  type BytesMeasurement,
  type MemoryModule,
  type MemoryOsSample,
} from "./memory-model";
import { MemoryTrend } from "./MemoryTrend";

const tabs = ["模块明细", "变化趋势", "采样口径"];
const partLabels = ["匿名内存", "文件映射", "共享内存"];
const partShortLabels = ["匿名", "文件", "共享"];
const colors = ["var(--fx-accent)", "var(--fx-teal)", "#94a3b8"];

/** 每个模块默认内联展示的最核心 2 个计数器键；其余计数收纳在展开区，减少视线噪音。 */
const primaryCounterKeys: Partial<Record<MemoryModule["id"], string[]>> = {
  rules: ["unique_indexes", "retained_indexes"],
  dns_cache: ["entries", "weighted_size"],
  details_ws: ["ws_connections", "replay_billing_bytes"],
  statistics_queues: ["pending_events", "committed_batches"],
  sqlite: ["sqlite_memory_highwater", "active_leases"],
  allocator: ["allocator_retained_bytes", "allocator_mmap_bytes"],
  connections: ["active_tcp_sessions", "open_fds"],
};

function measurementText(value: BytesMeasurement): string {
  if (value.state === "unavailable") return `${value.reason === "unsupported" ? "不支持" : "暂不可用"}（${value.reason}）`;
  const bytes = measuredBytes(value);
  return bytes === null ? "暂不可用（invalid_sample）" : formatMemoryBytes(bytes);
}

function formatCounterVal(counter: MemoryModule["counters"][number]): string {
  const value = parseMemoryBytes(counter.value);
  if (value === null) return "暂不可用";
  return counter.kind === "count" ? value.toLocaleString("zh-CN") : formatMemoryBytes(value);
}

function counterDisplayName(key: string): string {
  return Object.hasOwn(counterLabels, key) ? counterLabels[key] : safeText(key, 128) ?? "未知计数";
}

function OsSummaryBand({ os }: { os: MemoryOsSample }) {
  const composition = rssComposition(os);
  const parts = [os.anonymous_bytes, os.file_bytes, os.shared_bytes];
  const total = composition.values.reduce((sum, bytes) => sum + bytes, 0n);
  let offset = 0;

  return (
    <div className="fx-mem-os-band">
      <div className="fx-mem-bar-col">
        {composition.reason ? (
          <p className="fx-mem-comp-note">{composition.reason}</p>
        ) : (
          <svg
            className="fx-mem-bar-svg"
            viewBox="0 0 1000 12"
            preserveAspectRatio="none"
            role="img"
            aria-label={`RSS 构成：${parts.map((part, index) => `${partLabels[index]} ${measurementText(part)}`).join("，")}`}
          >
            <title>RSS 构成</title>
            {composition.values.map((bytes, index) => {
              const width = Number(bytes * 1_000_000n / total) / 1_000;
              const x = offset;
              offset += width;
              return <rect key={partLabels[index]} x={x} width={width} height="12" fill={colors[index]} />;
            })}
          </svg>
        )}
        <div className="fx-mem-legend">
          {parts.map((part, index) => (
            <span key={partLabels[index]} className="fx-mem-legend-item">
              <i style={{ background: colors[index] }} />
              {partShortLabels[index]}
              <strong className="fx-mono">{measurementText(part)}</strong>
            </span>
          ))}
        </div>
      </div>

      <div className="fx-mem-os-inline">
        <div className="fx-mem-os-stat">
          <span>PSS</span>
          <strong className="fx-mono">{measurementText(os.pss_bytes)}</strong>
        </div>
        <div className="fx-mem-os-stat">
          <span>Dirty</span>
          <strong className="fx-mono">{measurementText(os.private_dirty_bytes)}</strong>
        </div>
        <div className="fx-mem-os-stat">
          <span>Swap</span>
          <strong className="fx-mono">{measurementText(os.swap_bytes)}</strong>
        </div>
      </div>
    </div>
  );
}

function ModuleTable({ data }: { data: MemoryAnalysis }) {
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  if (!data.snapshot) {
    return (
      <div className="fx-mem-empty">
        <p>尚未采集模块快照</p>
      </div>
    );
  }
  const modules = Object.keys(moduleLabels) as MemoryModule["id"][];
  const toggle = (id: string) => setExpanded((prev) => ({ ...prev, [id]: !prev[id] }));

  return (
    <div className="fx-mem-table-wrap">
      <table className="fx-mem-table">
        <thead>
          <tr>
            <th scope="col" className="fx-mem-col-name">内存来源</th>
            <th scope="col" className="fx-mem-col-basis">口径</th>
            <th scope="col" className="fx-mem-col-val">占用</th>
            <th scope="col" className="fx-mem-col-delta">较上次</th>
            <th scope="col">关键指标</th>
          </tr>
        </thead>
        <tbody>
          {modules.map((id) => {
            const module = data.snapshot!.modules.find((item) => item.id === id);
            const delta = module ? moduleDelta(data, module) : null;
            const bytes = module?.state === "available" ? parseMemoryBytes(module.estimated_bytes) : null;
            const badge = moduleBasisBadge(module, bytes);
            const counters = module?.counters ?? [];
            const preferred = primaryCounterKeys[id] ?? [];
            const inlineCounters = [
              ...preferred
                .map((key) => counters.find((c) => c.key === key))
                .filter((c): c is MemoryModule["counters"][number] => Boolean(c)),
              ...counters.filter((c) => !preferred.includes(c.key)),
            ].slice(0, 2);
            const hasExtraCounters = counters.length > inlineCounters.length;
            const hasRules = id === "rules" && !!module && module.rules.length > 0;
            const expandable = hasExtraCounters || hasRules;
            const isOpen = !!expanded[id];

            return (
              <Fragment key={id}>
                <tr className={expandable ? "fx-mem-row-expandable" : undefined} onClick={expandable ? () => toggle(id) : undefined}>
                  <th scope="row">
                    <span className="fx-mem-name-cell">
                      {expandable ? (
                        <button
                          type="button"
                          className={`fx-mem-chevron-btn${isOpen ? " is-open" : ""}`}
                          aria-expanded={isOpen}
                          aria-label={`展开 ${moduleLabels[id]} 详情`}
                          onClick={(e) => {
                            e.stopPropagation();
                            toggle(id);
                          }}
                        >
                          <ChevronRight size={14} aria-hidden="true" />
                        </button>
                      ) : (
                        <span className="fx-mem-chevron-spacer" aria-hidden="true" />
                      )}
                      <span>{moduleLabels[id]}</span>
                    </span>
                  </th>
                  <td data-label="口径">
                    <Tooltip title={badge.label}>
                      <span className="fx-mem-basis-pill" data-kind={badge.kind}>
                        {badge.kind === "measured" ? "实测" : badge.kind === "estimated" ? "载荷" : badge.kind === "count" ? "计数" : badge.label === "采集忙碌" ? "忙碌" : "未采集"}
                      </span>
                    </Tooltip>
                  </td>
                  <td data-label="占用" className="memory-module-value fx-mem-col-val fx-mono">
                    {bytes !== null ? formatMemoryBytes(bytes) : module?.state === "busy" ? "忙碌，暂不可用" : "未采集"}
                  </td>
                  <td data-label="较上次" className="fx-mem-col-delta fx-mono">
                    {delta === null ? "不可比" : `${delta > 0n ? "+" : ""}${formatMemoryBytes(delta)}`}
                  </td>
                  <td data-label="关键指标">
                    <div className="fx-mem-inline-metrics fx-mono">
                      {inlineCounters.length === 0 ? (
                        <span className="fx-mem-muted">—</span>
                      ) : (
                        inlineCounters.map((counter) => (
                          <Tooltip key={counter.key} title={counterKindLabel(counter.kind)}>
                            <span className="fx-mem-inline-metric">
                              {counterDisplayName(counter.key)} <b>{formatCounterVal(counter)}</b>
                            </span>
                          </Tooltip>
                        ))
                      )}
                    </div>
                  </td>
                </tr>
                {expandable && isOpen ? (
                  <tr className="fx-mem-detail-row">
                    <td colSpan={5}>
                      <div className="fx-mem-detail-box">
                        {counters.length > 0 ? (
                          <div className="fx-mem-detail-counters fx-mono">
                            {counters.map((counter) => (
                              <span key={counter.key}>
                                {counterDisplayName(counter.key)}：<b>{formatCounterVal(counter)}</b>
                                <small>（{counterKindLabel(counter.kind)}）</small>
                              </span>
                            ))}
                          </div>
                        ) : null}
                        {hasRules && module ? (
                          <div className="fx-mem-rules-list">
                            {module.rules.map((rule, index) => (
                              <div className="fx-mem-rule-item" key={`${rule.resource}-${rule.selector}-${index}`}>
                                <code className="fx-mono">
                                  {safeText(rule.resource, 256)}
                                  {rule.selector ? ` / ${safeText(rule.selector, 256)}` : ""}
                                </code>
                                <span className="fx-mono">
                                  {rule.rule_count} 条 · {formatMemoryBytes(parseMemoryBytes(rule.estimated_bytes))}
                                </span>
                                <span className={rule.retained ? "fx-mem-rule-retained" : undefined}>
                                  {rule.holders.map((holder) => ({ initial: "初始快照", worker: "worker", policy: "Policy" })[holder]).join(" / ") || "—"}
                                  {rule.retained ? " · 保留旧索引" : " · 当前索引"}
                                </span>
                              </div>
                            ))}
                          </div>
                        ) : null}
                      </div>
                    </td>
                  </tr>
                ) : null}
              </Fragment>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

/** OS 与应用估算分层展示；父页面的进程身份用于阻止重启后的旧缓存展示与比较。 */
export function MemoryAnalysisCard({ processId, startedAtMs }: { processId: number; startedAtMs: number }) {
  const { query, pending, collect, cancel, collectionError } = useMemoryAnalysis();
  const { timeZone } = useServerTimeZone();
  const [tab, setTab] = useState(0);
  const tabRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const id = useId();
  const response = query.data;
  const processChanged = response && (response.process_id !== processId || response.started_at_ms !== startedAtMs);
  const data = processChanged ? undefined : response;
  const unavailable = data
    ? Object.values(data.os).filter(
        (value): value is Extract<BytesMeasurement, { state: "unavailable" }> =>
          typeof value === "object" && value !== null && value.state === "unavailable",
      )
    : [];
  const unsupported = unavailable.length === 8 && unavailable.every((value) => value.reason === "unsupported");
  const failed = !!collectionError || query.isError || data?.collection_state === "failed";
  const partial = unavailable.length > 0
    || (data ? rssComposition(data.os).reason !== null : false)
    || (data?.snapshot
      ? Object.keys(moduleLabels).some((key) => !data.snapshot!.modules.some((module) => module.id === key && module.state === "available"))
      : false);
  const status = failed ? "失败" : unsupported ? "不支持" : partial ? "部分不可用" : "正常";
  const diagnosticHints = data ? memoryDiagnosticHints(data) : [];

  const onTabKey = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const next = event.key === "ArrowRight"
      ? (index + 1) % tabs.length
      : event.key === "ArrowLeft"
        ? (index + tabs.length - 1) % tabs.length
        : event.key === "Home"
          ? 0
          : event.key === "End"
            ? tabs.length - 1
            : null;
    if (next !== null) {
      event.preventDefault();
      setTab(next);
      tabRefs.current[next]?.focus();
    }
  };

  return (
    <section className="fx-card fx-mem-card" aria-labelledby={`${id}-title`}>
      <div className="fx-card-head fx-mem-head">
        <div className="fx-mem-head-left">
          <h3 id={`${id}-title`}>内存分析</h3>
          {data ? <span className="memory-status" data-state={status}>{status}</span> : null}
          <InfoTip
            label="内存口径说明"
            text="OS 实测、引擎探针与已知载荷估算存在重叠边界，不与 RSS 合计或计算差额；未归因不等于泄漏。"
          />
        </div>
        <div className="fx-mem-head-right">
          {data ? (
            <div className="fx-mem-tablist" role="tablist" aria-label="内存分析视图">
              {tabs.map((label, index) => (
                <button
                  key={label}
                  type="button"
                  role="tab"
                  id={`${id}-tab-${index}`}
                  aria-selected={tab === index}
                  aria-controls={`${id}-panel-${index}`}
                  tabIndex={tab === index ? 0 : -1}
                  ref={(node) => { tabRefs.current[index] = node; }}
                  onKeyDown={(event) => onTabKey(event, index)}
                  onClick={() => setTab(index)}
                >
                  {label}
                </button>
              ))}
            </div>
          ) : null}
          {pending ? <Button size="small" onClick={cancel}>取消等待</Button> : null}
          <Button
            size="small"
            type="primary"
            icon={<RefreshCw size={13} />}
            disabled={pending || !data || data.collection_state === "collecting"}
            onClick={() => void collect()}
          >
            {pending || data?.collection_state === "collecting" ? "采集中…" : "采集分析快照"}
          </Button>
        </div>
      </div>

      {query.isError ? (
        <div role="alert" className="fx-mem-notice">
          内存分析读取失败：{getSafeErrorMessage(query.error)}
          {data ? "；下方保留上次读取结果，非本次采样。" : ""}
          <Button size="small" onClick={() => void query.refetch()}>重试读取</Button>
        </div>
      ) : null}
      {collectionError || data?.collection_state === "failed" ? (
        <div role="alert" className="fx-mem-notice">
          本次采集未成功：{collectionError ? getSafeErrorMessage(collectionError) : data?.last_failure}。
          {data?.snapshot ? "下方为历史成功快照，不代表本次采集成功。" : "不会用 0 填补缺失读数。"}
        </div>
      ) : null}
      {pending || data?.collection_state === "collecting" ? (
        <p role="status" className="fx-mem-notice">正在采集分析快照，已有快照仍为历史结果。</p>
      ) : null}

      {data ? (
        <>
          <OsSummaryBand os={data.os} />
          {diagnosticHints.length > 0 ? (
            <div className="fx-mem-anomaly">
              <AlertTriangle size={14} aria-hidden="true" />
              <span>{diagnosticHints.join("；")}</span>
            </div>
          ) : null}

          <div role="tabpanel" id={`${id}-panel-0`} aria-labelledby={`${id}-tab-0`} hidden={tab !== 0}>
            <ModuleTable data={data} />
          </div>
          <div role="tabpanel" id={`${id}-panel-1`} aria-labelledby={`${id}-tab-1`} hidden={tab !== 1}>
            {tab === 1 ? <MemoryTrend data={data} /> : null}
          </div>
          <div role="tabpanel" id={`${id}-panel-2`} aria-labelledby={`${id}-tab-2`} hidden={tab !== 2}>
            <div className="fx-mem-method-grid">
              <div>
                <h4>OS 实测</h4>
                <p>每 {data.sample_interval_seconds} 秒读取当前进程自身 status / smaps_rollup，不读宿主机总量，缺测不补零。</p>
              </div>
              <div>
                <h4>引擎实测</h4>
                <p>SQLite 经 sqlite3_memory_used()，Linux 经 jemalloc 统计与 glibc mallinfo2() 读取活跃堆与未归还空闲空间。</p>
              </div>
              <div>
                <h4>已知载荷</h4>
                <p>规则与缓存按去重索引与紧凑 wire 字节估算，不含分配器元数据，仅手动只读采集。</p>
              </div>
              <div>
                <h4>口径边界</h4>
                <p>各口径存在重叠边界，不与 RSS 合计或计算差额；未归因不等于泄漏。</p>
              </div>
            </div>
          </div>

          <footer className="fx-mem-footer fx-mono">
            <span>
              {data.snapshot
                ? `快照 #${data.snapshot.snapshot_id} · ${formatEpochMillis(data.snapshot.sampled_at_ms, timeZone)} · rev ${data.snapshot.runtime_revision}`
                : "仅 OS 自动采样"}
            </span>
            <span>OS {formatEpochMillis(data.os.sampled_at_ms, timeZone)}</span>
          </footer>
        </>
      ) : (
        <div className="fx-mem-empty" role="status">
          {processChanged
            ? "进程已变化，等待新进程的内存样本；旧快照不参与比较。"
            : query.isLoading
              ? "正在读取内存样本…"
              : "内存样本暂不可用。"}
          {processChanged ? <Button size="small" onClick={() => void query.refetch()}>读取新进程样本</Button> : null}
        </div>
      )}
    </section>
  );
}
