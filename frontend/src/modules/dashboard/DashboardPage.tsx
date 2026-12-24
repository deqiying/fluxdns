import { useState } from "react";
import { Alert, Button, Segmented } from "antd";
import { Activity, Cpu, Gauge, Play, Users, Zap, type LucideIcon } from "lucide-react";
import { PageFrame } from "@/shared/components/PageFrame";
import { PageState, InlineUnavailable } from "@/shared/components/PageState";
import { RouteSimulateModal, UpstreamTestModal } from "@/shared/components/DiagnosticModals";
import { formatBytes, formatCount, formatEpochMillis } from "@/shared/formatters";
import { useServerTimeZone } from "@/shared/time/TimeZoneContext";
import type { ServiceOverview } from "@/shared/api/diagnostics";
import type { ConfigSummary } from "@/shared/config/api";
import type { ServiceMetrics } from "./api";
import { MetricsTrendChart } from "./MetricsTrendChart";
import { useDashboardSummary, useServiceMetrics, useServiceOverview } from "./hooks";
import { latestReadouts, useRateTrend, type RateMeasurement } from "./rateTrend";

type Measurement = ServiceMetrics["qps"] | ServiceMetrics["online_clients"] | ServiceMetrics["rss_bytes"];

interface AverageMetric {
  name: string;
  measurement: RateMeasurement;
}

/** 状态标识只描述指标连接，不将快照存在等同于服务健康。 */
export function DashboardPage() {
  const { timeZone } = useServerTimeZone();
  const [windowRange, setWindowRange] = useState<"1h" | "24h">("24h");
  const [simulateOpen, setSimulateOpen] = useState(false);
  const [probeOpen, setProbeOpen] = useState(false);
  const [probeTarget, setProbeTarget] = useState<string | undefined>();
  const query = useServiceMetrics();
  const overviewQuery = useServiceOverview(windowRange);
  const summaryQuery = useDashboardSummary();
  const metrics = query.data;
  const rateTrend = useRateTrend(metrics);
  const readouts = latestReadouts(rateTrend);
  const live = !!metrics && !query.error && !query.stale && query.connectionState === "open";
  const disconnected = !!query.error || query.connectionState === "error" || query.connectionState === "closed";
  const status = disconnected ? "实时连接中断"
    : query.stale ? "指标更新延迟"
      : live ? "实时连接正常"
        : query.connectionState === "reconnecting" ? "正在重新连接" : "正在连接实时指标";

  return (
    <div className="service-status-preview">
      <PageFrame
        title="服务状态"
        actions={
          <div className="service-status-actions">
            <span role="status" className={`service-connection service-connection-${live ? "live" : disconnected ? "error" : "pending"}`}>
              <i aria-hidden="true" />
              {status}
              {metrics ? <span className="fx-mono"> · {formatEpochMillis(metrics.sampled_at_ms, timeZone).slice(11)}</span> : null}
            </span>
            <Button size="small" icon={<Play size={13} aria-hidden="true" />} onClick={() => setSimulateOpen(true)}>
              路由模拟
            </Button>
          </div>
        }
      >
        <PageState loading={query.isLoading} error={query.error} onRetry={() => void query.refetch()} />
        {metrics ? (
          <div className="service-status-content">
            {query.stale ? <Alert className="service-status-alert" type="warning" showIcon title="实时指标暂时不可用，当前显示最后一次有效快照" /> : null}
            <div className="service-status-metrics">
              <Metric label="当前内存" measurement={metrics.rss_bytes} formatter={(value) => formatBytes(String(value))} hint="RSS" icon={Cpu} />
              <Metric label="CPU 占用" measurement={metrics.cpu_percent} formatter={(value) => formatRate(Number(value))} unit="%" hint="单核 100%" icon={Gauge} />
              <Metric label="实时 QPS" measurement={realtimeReadout(readouts.qps)} formatter={(value) => formatCount(Number(value))} unit="请求/秒" hint="最近一秒" icon={Activity} tone="qps"
                average={{ name: "QPS", measurement: averageQps(metrics.rpm) }} />
              <Metric label="实时 RPM" measurement={realtimeReadout(readouts.rpm)} formatter={(value) => formatCount(Number(value))} unit="请求/分钟" hint="过去一分钟" icon={Activity} tone="rpm"
                average={{ name: "RPM", measurement: metrics.rpm }} />
              <Metric label="在线客户端" measurement={metrics.online_clients} formatter={(value) => formatCount(Number(value))} unit="个" hint="60s 活跃" icon={Users} />
            </div>

            <MetricsTrendChart metrics={metrics} rateTrend={rateTrend} />

            <DashboardAnalyticsRow
              windowRange={windowRange}
              onWindowChange={setWindowRange}
              overview={overviewQuery.data}
              summary={summaryQuery.data}
              onProbe={(name) => {
                setProbeTarget(name);
                setProbeOpen(true);
              }}
            />
          </div>
        ) : null}
      </PageFrame>
      <RouteSimulateModal open={simulateOpen} onClose={() => setSimulateOpen(false)} />
      <UpstreamTestModal open={probeOpen} defaultUpstream={probeTarget} onClose={() => setProbeOpen(false)} />
    </div>
  );
}

function DashboardAnalyticsRow({
  windowRange,
  onWindowChange,
  overview,
  summary,
  onProbe,
}: {
  windowRange: "1h" | "24h";
  onWindowChange: (value: "1h" | "24h") => void;
  overview?: ServiceOverview;
  summary?: ConfigSummary;
  onProbe: (upstreamName?: string) => void;
}) {
  const total = Number(overview?.total_queries ?? "0");
  const sources = overview
    ? [
        { key: "cache", label: "缓存", value: Number(overview.sources.cache_hit), color: "var(--fx-green)" },
        { key: "opt", label: "乐观", value: Number(overview.sources.optimistic_hit), color: "var(--fx-teal)" },
        { key: "up", label: "上游", value: Number(overview.sources.upstream), color: "var(--fx-accent)" },
        { key: "hosts", label: "Hosts", value: Number(overview.sources.hosts) + Number(overview.sources.other), color: "var(--fx-indigo)" },
      ]
    : [];
  const circ = 2 * Math.PI * 42;
  let offset = 0;

  const detailBytes = overview?.detail_bytes ? Number(overview.detail_bytes) : null;
  const refBytes = overview?.reference_size_bytes ? Number(overview.reference_size_bytes) : null;
  const storageRatio = detailBytes !== null && refBytes && refBytes > 0
    ? Math.min(100, Math.round((detailBytes / refBytes) * 1000) / 10)
    : null;

  return (
    <div className="fx-analytics-grid">
      {/* 1. 解析来源分布 */}
      <section className="fx-card" aria-label="解析来源分布">
        <div className="fx-card-head">
          <h4>来源分布</h4>
          <Segmented
            size="small"
            value={windowRange}
            options={[{ label: "1h", value: "1h" }, { label: "24h", value: "24h" }]}
            onChange={(v) => onWindowChange(v as "1h" | "24h")}
          />
        </div>
        <div className="fx-analytics-body">
          {overview && overview.available && total > 0 ? (
            <div className="fx-donut-wrap">
              <svg viewBox="0 0 112 112" className="fx-donut-svg" role="img" aria-label={`解析来源分布，共 ${formatCount(total)} 次查询`}>
                <circle cx="56" cy="56" r="42" fill="none" stroke="var(--fx-hover)" strokeWidth="10" />
                {sources.map((seg) => {
                  const len = total > 0 ? (seg.value / total) * circ : 0;
                  const dash = Math.max(0, len - 2);
                  const currentOffset = offset;
                  offset += len;
                  return dash > 0.5 ? (
                    <circle
                      key={seg.key}
                      cx="56"
                      cy="56"
                      r="42"
                      fill="none"
                      stroke={seg.color}
                      strokeWidth="10"
                      strokeDasharray={`${dash.toFixed(2)} ${circ.toFixed(2)}`}
                      strokeDashoffset={(-currentOffset).toFixed(2)}
                      transform="rotate(-90 56 56)"
                    />
                  ) : null;
                })}
                <text x="56" y="54" textAnchor="middle" fill="var(--fx-text)" fontSize="14" fontWeight="700" className="fx-mono">
                  {overview.cache_hit_rate !== null ? `${overview.cache_hit_rate}%` : formatCount(total)}
                </text>
                <text x="56" y="68" textAnchor="middle" fill="var(--fx-text-3)" fontSize="10">
                  {overview.cache_hit_rate !== null ? "缓存命中" : "总查询"}
                </text>
              </svg>
              <div className="fx-donut-legend">
                {sources.map((seg) => {
                  const pct = total > 0 ? ((seg.value / total) * 100).toFixed(1) : "0.0";
                  return (
                    <div key={seg.key} className="fx-donut-row">
                      <span><i style={{ background: seg.color }} />{seg.label}</span>
                      <strong className="fx-mono">{pct}%</strong>
                    </div>
                  );
                })}
              </div>
            </div>
          ) : (
            <div className="fx-analytics-empty">暂无详情统计样本</div>
          )}
        </div>
      </section>

      {/* 2. 上游延迟 */}
      <section className="fx-card" aria-label="上游延迟">
        <div className="fx-card-head">
          <h4>上游延迟</h4>
          <Button type="text" size="small" icon={<Zap size={13} aria-hidden="true" />} onClick={() => onProbe()}>
            测速
          </Button>
        </div>
        <div className="fx-analytics-body">
          {overview && overview.upstreams.length > 0 ? (
            <div className="fx-upstream-bars">
              {overview.upstreams.slice(0, 4).map((item) => {
                const width = Math.min(100, Math.max(6, Math.round((item.avg_duration_ms / 200) * 100)));
                const tone = item.avg_duration_ms < 50 ? "var(--fx-green)" : item.avg_duration_ms < 120 ? "var(--fx-accent)" : "var(--fx-amber)";
                return (
                  <button key={item.name} type="button" className="fx-upstream-bar-row" onClick={() => onProbe(item.name)}>
                    <div className="fx-upstream-bar-head">
                      <span className="fx-mono">{item.name}</span>
                      <span className="fx-mono" style={{ color: tone }}>
                        {item.avg_duration_ms}ms · {item.success_rate.toFixed(1)}%
                      </span>
                    </div>
                    <div className="fx-bar-track">
                      <div className="fx-bar-fill" style={{ width: `${width}%`, background: tone }} />
                    </div>
                  </button>
                );
              })}
            </div>
          ) : (
            <div className="fx-analytics-empty">暂无上游调用样本</div>
          )}
        </div>
      </section>

      {/* 3. 数据面摘要 */}
      <section className="fx-card" aria-label="数据面摘要">
        <div className="fx-card-head">
          <h4>数据面</h4>
        </div>
        <div className="fx-kv-row">
          <span className="fx-kv-k">监听绑定</span>
          <span className="fx-kv-v fx-mono">
            {summary ? `${summary.listeners_accepting}/${summary.listeners_total}` : "—"}
          </span>
        </div>
        <div className="fx-kv-row">
          <span className="fx-kv-k">规则 / Hosts</span>
          <span className="fx-kv-v fx-mono">
            {summary ? `${summary.resources_ready}/${summary.resources_total}` : "—"}
          </span>
        </div>
        <div className="fx-kv-row">
          <span className="fx-kv-k">缓存快照</span>
          <span className="fx-kv-v fx-mono">
            {summary ? `#${summary.cache_snapshot.generation}${summary.cache_snapshot.file_bytes ? ` · ${formatBytes(summary.cache_snapshot.file_bytes)}` : ""}` : "—"}
          </span>
        </div>
        <div className="fx-kv-row fx-kv-stack">
          <div className="fx-kv-stack-head">
            <span className="fx-kv-k">详情存储</span>
            <span className="fx-kv-v fx-mono">
              {detailBytes !== null && refBytes ? `${formatBytes(String(detailBytes))} / ${formatBytes(String(refBytes))}` : "—"}
            </span>
          </div>
          {storageRatio !== null ? (
            <div className="fx-bar-track">
              <div className="fx-bar-fill" style={{ width: `${storageRatio}%` }} />
            </div>
          ) : null}
        </div>
      </section>
    </div>
  );
}

function realtimeReadout(measurement: RateMeasurement | undefined): Measurement {
  return measurement ?? { state: "unavailable", reason: "warmup", observed_seconds: null };
}

function averageQps(rpm: RateMeasurement): RateMeasurement {
  return rpm.state === "available" ? { state: "available", value: rpm.value / 60 } : rpm;
}

function Metric({ label, measurement, formatter, unit, hint, icon: Icon, tone = "neutral", average }: {
  label: string;
  measurement: Measurement;
  formatter: (value: string | number) => string;
  unit?: string;
  hint: string;
  icon: LucideIcon;
  tone?: "neutral" | "qps" | "rpm";
  average?: AverageMetric;
}) {
  return (
    <div className="service-status-metric" role="group" aria-label={label}>
      <div className="service-status-metric-heading">
        <span className="metric-label">{label}</span>
        <Icon className={`metric-icon metric-icon-${tone}`} size={18} strokeWidth={1.8} aria-hidden="true" />
      </div>
      {measurement.state === "available"
        ? <div className="service-status-value"><span>{formatter(measurement.value)}</span>{unit ? <>{" "}<span className="service-status-unit">{unit}</span></> : null}</div>
        : <div className="service-status-unavailable"><InlineUnavailable reasonCode={unavailableLabel(measurement.reason, measurement.observed_seconds)} /></div>}
      <div className="service-status-foot">
        <span className="service-status-hint">{hint}</span>
        {average
          ? <span className="service-status-average">平均 {average.name}{" "}
            {average.measurement.state === "available"
              ? <strong>{formatRate(average.measurement.value)}</strong>
              : unavailableLabel(average.measurement.reason, average.measurement.observed_seconds)}
          </span>
          : null}
      </div>
    </div>
  );
}

function unavailableLabel(reason: string, observedSeconds: number | null): string {
  if (reason === "warmup") return `暖机中${observedSeconds === null ? "" : ` · ${observedSeconds}s`}`;
  if (reason === "observation_gap") return "观测存在缺口";
  if (reason === "sampling_failed") return "采样失败";
  return "平台不支持";
}

function formatRate(value: number): string {
  return new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 2 }).format(value);
}
