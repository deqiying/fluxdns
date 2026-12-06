import { useId, useRef, useState, type KeyboardEvent } from "react";
import { Button, Typography } from "antd";
import { Info, RefreshCw } from "lucide-react";
import { getSafeErrorMessage, safeText } from "@/shared/api/errors";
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
const colors = ["#007aff", "#19a6a0", "#b8c1cd"];

function measurementText(value: BytesMeasurement): string {
  if (value.state === "unavailable") return `${value.reason === "unsupported" ? "不支持" : "暂不可用"}（${value.reason}）`;
  const bytes = measuredBytes(value);
  return bytes === null ? "暂不可用（invalid_sample）" : formatMemoryBytes(bytes);
}

function OsSummary({ os }: { os: MemoryOsSample }) {
  const composition = rssComposition(os);
  const parts = [os.anonymous_bytes, os.file_bytes, os.shared_bytes];
  const total = composition.values.reduce((sum, bytes) => sum + bytes, 0n);
  let offset = 0;
  return (
    <div className="memory-summary">
      <div className="memory-rss-summary">
        <div className="memory-eyebrow">进程常驻内存 <span className="memory-badge">OS 实测</span></div>
        <div className="memory-rss-value">{measurementText(os.rss_bytes)}</div>
        <div className="memory-submetrics">
          <span>峰值 <b>{measurementText(os.peak_rss_bytes)}</b></span>
          <span>PSS <b>{measurementText(os.pss_bytes)}</b></span>
          <span>Private Dirty <b>{measurementText(os.private_dirty_bytes)}</b></span>
          <span>Swap <b>{measurementText(os.swap_bytes)}</b></span>
        </div>
      </div>
      <div className="memory-allocation">
        <div className="memory-allocation-heading"><span>RSS 构成</span><small>同轮非原子采样 · MiB = 1024² bytes</small></div>
        {composition.reason ? <p className="memory-composition-note">{composition.reason}</p> : (
          <svg className="memory-allocation-svg" viewBox="0 0 1000 20" preserveAspectRatio="none" role="img" aria-label={`RSS 构成：${parts.map((part, index) => `${partLabels[index]} ${measurementText(part)}`).join("，")}`}>
            <title>RSS 构成</title>
            {composition.values.map((bytes, index) => {
              const width = Number(bytes * 1_000_000n / total) / 1_000;
              const x = offset;
              offset += width;
              return <rect key={partLabels[index]} x={x} width={width} height="20" fill={colors[index]} />;
            })}
          </svg>
        )}
        <div className="memory-allocation-legend">{parts.map((part, index) => <div key={partLabels[index]}><span><i style={{ background: colors[index] }} />{partLabels[index]}</span><strong>{measurementText(part)}</strong></div>)}</div>
      </div>
    </div>
  );
}

function ModuleCounters({ module }: { module: MemoryModule }) {
  if (module.counters.length === 0) return null;
  return <div className="memory-counters">{module.counters.map((counter) => {
    const value = parseMemoryBytes(counter.value);
    const kind = counterKindLabel(counter.kind);
    const label = Object.hasOwn(counterLabels, counter.key) ? counterLabels[counter.key] : safeText(counter.key, 128) ?? "未知计数";
    return <span key={counter.key}>{label}：<b>{value === null ? "暂不可用" : counter.kind === "count" ? value.toLocaleString("zh-CN") : formatMemoryBytes(value)}</b><small>（{kind}）</small></span>;
  })}</div>;
}

const moduleNotes: Partial<Record<MemoryModule["id"], string>> = {
  dns_cache: "已知载荷为紧凑 wire 字节估算；淘汰权重是容量计费，不是真实堆占用。",
  sqlite: "实测字节来自 sqlite3_memory_used()（含页缓存与语句状态）；租约预算不等于实占，数据库文件大小不是内存。",
  allocator: "Linux glibc 通过 mallinfo2() 读取活跃堆与 arena 未归还空闲空间；未归还空间不等于泄漏，后台会按周期尝试归还 OS。",
  connections: "用于排查 TCP/DoH 失活会话、上游连接池、线程与文件描述符是否随时间累积。",
};

function RulesDetails({ module }: { module: MemoryModule }) {
  return <details className="memory-rules"><summary>展开 {module.rules.length} 个唯一索引</summary><div className="memory-rule-list">
    {module.rules.map((rule, index) => <div className="memory-rule" key={`${rule.resource}-${rule.selector}-${index}`}>
      <code>{safeText(rule.resource, 256)}{rule.selector ? ` / ${safeText(rule.selector, 256)}` : ""}</code>
      <span>{rule.rule_count} 条 · {formatMemoryBytes(parseMemoryBytes(rule.estimated_bytes))}</span>
      <span>持有者：{rule.holders.map((holder) => ({ initial: "初始快照", worker: "worker", policy: "Policy" })[holder]).join(" / ") || "—"}{rule.retained ? " · 保留旧索引" : " · 当前索引"}</span>
    </div>)}
    <p>共享索引按唯一身份去重；仅已知载荷估算，不代表完整堆内存。</p>
  </div></details>;
}

function ModuleTable({ data }: { data: MemoryAnalysis }) {
  const { timeZone } = useServerTimeZone();
  if (!data.snapshot) return <div className="memory-empty"><h3>尚未采集模块快照</h3><p>OS 样本会自动更新；模块扫描仅在点击「采集分析快照」后执行。</p></div>;
  const modules = Object.keys(moduleLabels) as MemoryModule["id"][];
  return <>
    <div className="memory-module-intro">快照 #{data.snapshot.snapshot_id} · {formatEpochMillis(data.snapshot.sampled_at_ms, timeZone)} · runtime revision {data.snapshot.runtime_revision}</div>
    <table className="memory-module-table"><thead><tr><th scope="col">内存来源</th><th scope="col">实测 / 已知载荷</th><th scope="col">较上次</th><th scope="col">采集口径 / 运行时信息</th></tr></thead><tbody>
      {modules.map((id) => {
        const module = data.snapshot!.modules.find((item) => item.id === id);
        const delta = module ? moduleDelta(data, module) : null;
        const bytes = module?.state === "available" ? parseMemoryBytes(module.estimated_bytes) : null;
        const badge = moduleBasisBadge(module, bytes);
        const note = moduleNotes[id];
        return <tr key={id}><th scope="row"><span>{moduleLabels[id]}</span>{id === "rules" && module && module.rules.length > 0 ? <RulesDetails module={module} /> : null}</th>
          <td data-label="实测 / 已知载荷" className="memory-module-value">{bytes !== null ? formatMemoryBytes(bytes) : module?.state === "busy" ? "忙碌，暂不可用" : "未采集"}</td>
          <td data-label="较上次" className="memory-module-delta">{delta === null ? "不可比" : `${delta > 0n ? "+" : ""}${formatMemoryBytes(delta)}`}</td>
          <td data-label="采集口径" className="memory-module-basis"><span className="memory-badge" data-kind={badge.kind}>{badge.label}</span>
            {module ? <ModuleCounters module={module} /> : null}
            {note ? <p>{note}</p> : null}
          </td></tr>;
      })}
    </tbody></table>
  </>;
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
  const unavailable = data ? Object.values(data.os).filter((value): value is Extract<BytesMeasurement, { state: "unavailable" }> => typeof value === "object" && value !== null && value.state === "unavailable") : [];
  const unsupported = unavailable.length === 8 && unavailable.every((value) => value.reason === "unsupported");
  const failed = !!collectionError || query.isError || data?.collection_state === "failed";
  const partial = unavailable.length > 0 || (data ? rssComposition(data.os).reason !== null : false)
    || (data?.snapshot ? Object.keys(moduleLabels).some((key) => !data.snapshot!.modules.some((module) => module.id === key && module.state === "available")) : false);
  const status = failed ? "失败" : unsupported ? "不支持" : partial ? "部分不可用" : "正常";
  const diagnosticHints = data ? memoryDiagnosticHints(data) : [];
  const onTabKey = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const next = event.key === "ArrowRight" ? (index + 1) % tabs.length : event.key === "ArrowLeft" ? (index + tabs.length - 1) % tabs.length : event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1 : null;
    if (next !== null) { event.preventDefault(); setTab(next); tabRefs.current[next]?.focus(); }
  };

  return <section className="system-runtime-card memory-card" aria-labelledby={`${id}-title`}>
    <div className="system-runtime-card-head memory-head"><div className="memory-heading"><Typography.Title id={`${id}-title`} level={4}>内存占用分析</Typography.Title>{data ? <span className="memory-status" data-state={status}>{status}</span> : null}</div>
      <div className="memory-head-actions">{pending ? <Button onClick={cancel}>取消等待</Button> : null}<Button icon={<RefreshCw size={14} />} disabled={pending || !data || data.collection_state === "collecting"} onClick={() => void collect()}>{pending || data?.collection_state === "collecting" ? "采集中…" : "采集分析快照"}</Button></div>
    </div>
    {query.isError ? <div role="alert" className="memory-notice">内存分析读取失败：{getSafeErrorMessage(query.error)}{data ? "；下方保留上次读取结果，非本次采样。" : ""}<Button size="small" onClick={() => void query.refetch()}>重试读取</Button></div> : null}
    {collectionError || data?.collection_state === "failed" ? <div role="alert" className="memory-notice">本次采集未成功：{collectionError ? getSafeErrorMessage(collectionError) : data?.last_failure}。{data?.snapshot ? "下方为历史成功快照，不代表本次采集成功。" : "不会用 0 填补缺失读数。"}</div> : null}
    {pending || data?.collection_state === "collecting" ? <p role="status" className="memory-notice">正在等待采集；已有快照仍为历史结果。取消等待不保证服务端采集停止。</p> : null}
    {data ? <>
      <OsSummary os={data.os} />
      <div className="memory-insight"><Info size={15} aria-hidden="true" /><div className="memory-insight-list">
        <span>匿名内存也可能包含线程栈与分配器保留空间，不能直接等同于规则集占用。</span>
        {diagnosticHints.map((hint) => <span key={hint}>{hint}</span>)}
      </div></div>
      <div className="memory-tabbar"><div role="tablist" aria-label="内存分析视图">{tabs.map((label, index) => <button key={label} type="button" role="tab" id={`${id}-tab-${index}`} aria-selected={tab === index} aria-controls={`${id}-panel-${index}`} tabIndex={tab === index ? 0 : -1} ref={(node) => { tabRefs.current[index] = node; }} onKeyDown={(event) => onTabKey(event, index)} onClick={() => setTab(index)}>{label}</button>)}</div><span>OS 实测与引擎/估算分层展示</span></div>
      <div role="tabpanel" id={`${id}-panel-0`} aria-labelledby={`${id}-tab-0`} hidden={tab !== 0}><ModuleTable data={data} /></div>
      <div role="tabpanel" id={`${id}-panel-1`} aria-labelledby={`${id}-tab-1`} hidden={tab !== 1}>{tab === 1 ? <MemoryTrend data={data} /> : null}</div>
      <div role="tabpanel" id={`${id}-panel-2`} aria-labelledby={`${id}-tab-2`} hidden={tab !== 2}><div className="memory-method-grid">
        <div><h3>OS 实测：进程占用了什么页</h3><p>OS 每 {data.sample_interval_seconds} 秒采样，仅读取当前 FluxDNS 进程自身指标（不读取整台宿主机或容器 cgroup）。Linux 分别读取 status 与 smaps_rollup，当 smaps_rollup 不可用时 Swap 回退读取 VmSwap；不支持的指标保留原因，不补零。</p><p>Private Dirty：{measurementText(data.os.private_dirty_bytes)} · Swap：{measurementText(data.os.swap_bytes)}</p></div>
        <div><h3>引擎实测：SQLite 与分配器</h3><p>sqlite3-memory-v1 通过 sqlite3_memory_used() 与 sqlite3_memory_highwater() 实测内嵌 SQLite 引擎内存（含页缓存、预处理语句与临时缓冲）。</p><p>glibc-mallinfo2-v1 在 Linux glibc 环境下读取活跃堆、arena 未归还空闲堆与 mmap 独立映射，并记录后台 malloc_trim 归还次数。</p></div>
        <div><h3>载荷估算：规则与 DNS 缓存</h3><p>rule-payload-v1 统计去重后的规则索引载荷，不含 BTree 内部节点与分配器元数据；cache-payload-v1 统计紧凑 wire 字节载荷，并区分有效、乐观可用与待清理过期条目。</p><p>模块仅手动只读采集，不触发清空缓存或规则重载；仅同进程、同 revision 且同版本时计算较上次增量。</p></div>
        <div><h3>连接与运行时句柄</h3><p>集中呈现活跃 TCP / DoH 入站会话、上游 DoH 客户端池、WebSocket 连接、进程线程数与 Linux 打开文件描述符数，用于判断连接或句柄是否长期滞留。</p></div>
      </div></div>
      <footer className="memory-footer"><span>未归因不等于泄漏。模块估算与引擎实测存在重叠边界，不与 RSS 合计或计算差额。</span><span>OS：{formatEpochMillis(data.os.sampled_at_ms, timeZone)}{data.previous_snapshot ? ` · 上次快照 #${data.previous_snapshot.snapshot_id}` : ""}</span></footer>
    </> : <div className="memory-empty" role="status">{processChanged ? "进程已变化，等待新进程的内存样本；旧快照不参与比较。" : query.isLoading ? "正在读取内存样本…" : "内存样本暂不可用。"}{processChanged ? <Button onClick={() => void query.refetch()}>读取新进程样本</Button> : null}</div>}
  </section>;
}
