import { useMemo, useState } from "react";
import { useInRouterContext, useNavigate } from "react-router-dom";
import { Alert, Button, Input, Segmented, Tooltip } from "antd";
import {
  Activity,
  AlertTriangle,
  ChevronDown,
  Clock,
  Cpu,
  Gauge,
  Play,
  RotateCw,
  Search,
  Server,
  Users,
  Zap,
  type LucideIcon,
} from "lucide-react";
import { OnlineClientsPopover } from "@/shared/components/OnlineClientsPopover";
import { PageFrame } from "@/shared/components/PageFrame";
import { PageState, InlineUnavailable } from "@/shared/components/PageState";
import { RouteSimulateModal, UpstreamTestModal } from "@/shared/components/DiagnosticModals";
import { formatBytes, formatCount, formatEpochMillis } from "@/shared/formatters";
import { useServerTimeZone } from "@/shared/time/TimeZoneContext";
import { formatTimeParts } from "@/shared/time/time-zone";
import type {
  OverviewClientGroup,
  OverviewDomainTab,
  OverviewWindow,
  ServiceOverview,
} from "@/shared/api/diagnostics";
import type { ConfigSummary } from "@/shared/config/api";
import type { ServiceMetrics } from "./api";
import { MetricsTrendChart } from "./MetricsTrendChart";
import { useDashboardSummary, useServiceMetrics, useServiceOverview } from "./hooks";
import { latestReadouts, useRateTrend, type RateMeasurement } from "./rateTrend";

type Measurement = ServiceMetrics["qps"] | ServiceMetrics["online_clients"] | ServiceMetrics["rss_bytes"];
type TopLimit = 10 | 20 | 50;

interface FooterMetric {
  label: string;
  measurement?: RateMeasurement;
  text?: string;
}

/** 状态标识只描述指标连接，不将快照存在等同于服务健康。 */
export function DashboardPage() {
  const inRouter = useInRouterContext();
  if (inRouter) return <DashboardPageInRouter />;
  return <DashboardContent navigate={() => {}} />;
}

function DashboardPageInRouter() {
  const navigate = useNavigate();
  return <DashboardContent navigate={(path) => void navigate(path)} />;
}

function DashboardContent({ navigate }: { navigate: (path: string) => void }) {
  const { timeZone } = useServerTimeZone();
  const [windowRange, setWindowRange] = useState<OverviewWindow>("1h");
  const [clientGroup, setClientGroup] = useState<OverviewClientGroup>("client");
  const [domainTab, setDomainTab] = useState<OverviewDomainTab>("all");
  const [clientTop, setClientTop] = useState<TopLimit>(10);
  const [domainTop, setDomainTop] = useState<TopLimit>(10);
  const [clientKeyword, setClientKeyword] = useState("");
  const [domainKeyword, setDomainKeyword] = useState("");
  const [simulateOpen, setSimulateOpen] = useState(false);
  const [probeOpen, setProbeOpen] = useState(false);
  const [probeTarget, setProbeTarget] = useState<string | undefined>();

  const query = useServiceMetrics();
  const effectiveTop = Math.max(clientTop, domainTop);
  const overviewQuery = useServiceOverview({
    window: windowRange,
    top: effectiveTop,
    clientGroup,
    domainTab,
  });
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

  const upstreamFooterText = metrics
    ? metrics.upstream_requests_60s > 0
      ? `${formatCount(metrics.upstream_requests_60s)} 次${metrics.upstream_success_rate_60s !== null ? ` · ${metrics.upstream_success_rate_60s.toFixed(1)}%` : ""}`
      : `近 10m ${formatCount(metrics.upstream_requests_10m)} 次`
    : undefined;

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

            {/* 4 张核心实时 DNS KPI 卡 */}
            <div className="service-status-metrics">
              <Metric
                label="实时 QPS"
                measurement={realtimeReadout(readouts.qps)}
                formatter={(value) => formatCount(Number(value))}
                unit="请求/秒"
                hint="最近一秒"
                icon={Zap}
                tone="qps"
                footer={{ label: "平均 QPS", measurement: averageQps(metrics.rpm) }}
              />
              <Metric
                label="实时 RPM"
                measurement={realtimeReadout(readouts.rpm)}
                formatter={(value) => formatCount(Number(value))}
                unit="请求/分钟"
                hint="过去一分钟"
                icon={Activity}
                tone="rpm"
                footer={{ label: "平均 RPM", measurement: metrics.rpm }}
              />
              <Metric
                label="平均响应时间"
                measurement={metrics.client_avg_response_ms}
                formatter={(value) => formatLatencyNumber(Number(value))}
                unit="ms"
                hint="响应客户端 · 60s"
                icon={Clock}
                tone="client-latency"
                footer={{ label: "近 10m", measurement: metrics.client_avg_response_10m_ms }}
                footerUnit="ms"
              />
              <Metric
                label="上游平均响应"
                measurement={metrics.upstream_avg_response_ms}
                formatter={(value) => formatLatencyNumber(Number(value))}
                unit="ms"
                hint="请求上游 · 60s"
                icon={Server}
                tone="upstream-latency"
                footer={{ label: "", text: upstreamFooterText }}
              />
            </div>

            {/* 3 格紧凑系统条 */}
            <div className="fx-system-strip">
              <OnlineClientsPopover
                available={metrics.online_clients.state === "available"}
                count={metrics.online_clients.state === "available" ? Number(metrics.online_clients.value) : undefined}
                unavailableText={
                  metrics.online_clients.state === "unavailable"
                    ? unavailableLabel(metrics.online_clients.reason, metrics.online_clients.observed_seconds)
                    : undefined
                }
                onSelectPath={navigate}
                className="fx-system-cell-btn"
                ariaLabel="查看在线客户端"
              >
                <SystemStripCell
                  label="在线客户端"
                  measurement={metrics.online_clients}
                  formatter={(value) => formatCount(Number(value))}
                  unit="个"
                  hint="60s 活跃"
                  icon={Users}
                  tone="green"
                  interactive
                  trailing={<ChevronDown size={14} className="fx-system-cell-caret" aria-hidden="true" />}
                />
              </OnlineClientsPopover>
              <Tooltip title="查看系统运行状态与内存分析">
                <button
                  type="button"
                  className="fx-system-cell-btn"
                  onClick={() => navigate("/system-runtime")}
                >
                  <SystemStripCell
                    label="当前内存"
                    measurement={metrics.rss_bytes}
                    formatter={(value) => formatBytes(String(value))}
                    hint="RSS"
                    icon={Cpu}
                    tone="blue"
                    interactive
                  />
                </button>
              </Tooltip>
              <Tooltip title="查看系统运行状态">
                <button
                  type="button"
                  className="fx-system-cell-btn"
                  onClick={() => navigate("/system-runtime")}
                >
                  <SystemStripCell
                    label="CPU 占用"
                    measurement={metrics.cpu_percent}
                    formatter={(value) => formatRate(Number(value))}
                    unit="%"
                    hint="单核 100%"
                    icon={Gauge}
                    tone="indigo"
                    interactive
                  />
                </button>
              </Tooltip>
            </div>

            {/* 双模式实时趋势图 */}
            <MetricsTrendChart metrics={metrics} rateTrend={rateTrend} />

            {/* 同页统计报表区 */}
            <section className="fx-report-section" aria-label="统计报表">
              <div className="fx-report-head">
                <h3>统计报表</h3>
                <div className="fx-report-controls">
                  <Segmented<OverviewWindow>
                    size="small"
                    value={windowRange}
                    options={[
                      { label: "1h", value: "1h" },
                      { label: "24h", value: "24h" },
                      { label: "7d", value: "7d" },
                      { label: "30d", value: "30d" },
                    ]}
                    onChange={(value) => setWindowRange(value)}
                  />
                  <Button
                    size="small"
                    icon={<RotateCw size={13} aria-hidden="true" />}
                    loading={overviewQuery.isFetching && !overviewQuery.isLoading}
                    onClick={() => void overviewQuery.refetch()}
                  >
                    刷新
                  </Button>
                </div>
              </div>

              {overviewQuery.error ? (
                <Alert
                  className="fx-report-alert"
                  type="error"
                  showIcon
                  title="统计报表加载失败"
                  description="获取聚合数据时发生错误，可点击重试或检查后端详情存储日志。"
                  action={
                    <Button size="small" onClick={() => void overviewQuery.refetch()}>
                      重试
                    </Button>
                  }
                />
              ) : null}

              {overviewQuery.data ? (
                <DetailFallbackNotice
                  overview={overviewQuery.data}
                  onOpenDnsSettings={() => navigate("/dns-settings")}
                />
              ) : null}

              <DashboardAnalyticsRow
                overview={overviewQuery.data}
                summary={summaryQuery.data}
                onProbe={(name) => {
                  setProbeTarget(name);
                  setProbeOpen(true);
                }}
              />

              <div className="fx-rank-grid">
                <ClientRankingCard
                  overview={overviewQuery.data}
                  group={clientGroup}
                  onGroupChange={setClientGroup}
                  topLimit={clientTop}
                  onTopLimitChange={setClientTop}
                  keyword={clientKeyword}
                  onKeywordChange={setClientKeyword}
                  onSelectClient={(client) => {
                    const params = new URLSearchParams();
                    if (clientGroup === "client" && client.configured && client.display_name) {
                      params.set("client_name", client.display_name);
                    } else if (client.client_ip) {
                      params.set("client_ip", client.client_ip);
                    } else if (client.matched_client_id) {
                      params.set("matched_client_id", client.matched_client_id);
                    }
                    navigate(`/queries?${params.toString()}`);
                  }}
                />
                <DomainRankingCard
                  overview={overviewQuery.data}
                  tab={domainTab}
                  onTabChange={setDomainTab}
                  topLimit={domainTop}
                  onTopLimitChange={setDomainTop}
                  keyword={domainKeyword}
                  onKeywordChange={setDomainKeyword}
                  onSelectDomain={(qname) => {
                    const params = new URLSearchParams({ qname });
                    navigate(`/queries?${params.toString()}`);
                  }}
                />
              </div>

              <div className="fx-bottom-reports-grid">
                <TimelineDistributionCard overview={overviewQuery.data} timeZone={timeZone} />
                <ProtocolBreakdownCard overview={overviewQuery.data} />
              </div>
            </section>
          </div>
        ) : null}
      </PageFrame>
      <RouteSimulateModal open={simulateOpen} onClose={() => setSimulateOpen(false)} />
      <UpstreamTestModal open={probeOpen} defaultUpstream={probeTarget} onClose={() => setProbeOpen(false)} />
    </div>
  );
}

function DetailFallbackNotice({
  overview,
  onOpenDnsSettings,
}: {
  overview: ServiceOverview;
  onOpenDnsSettings: () => void;
}) {
  if (overview.data_source !== "memory_fallback" && overview.detail_status === "ready") {
    return null;
  }
  const message = overview.detail_status === "disabled"
    ? "解析详情记录（dns.resolve_log）未开启，当前报表已自动回退到进程内存实时统计（最多保留最近 24 小时，重启后清空）。"
    : overview.detail_status === "timeout"
      ? "统计报表聚合超时（历史分片可能仍在后台整理），已临时回退到进程内存实时统计；请稍后刷新重试。"
      : overview.detail_status === "degraded"
        ? "详情存储当前不可读写，已自动回退到进程内存实时统计；请检查挂载目录权限或后端日志。"
        : "详情库当前窗口暂无落盘记录，已自动展示进程内存实时统计。";

  return (
    <div className="fx-fallback-banner" role="note">
      <span className="fx-fallback-banner-text">
        <AlertTriangle size={14} aria-hidden="true" />
        <span>{message}</span>
      </span>
      <Button type="link" size="small" onClick={onOpenDnsSettings}>
        前往 DNS 配置
      </Button>
    </div>
  );
}

function DashboardAnalyticsRow({
  overview,
  summary,
  onProbe,
}: {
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

  const dataSourceBadge = overview
    ? overview.data_source === "detail_store"
      ? { label: "详情库", className: "fx-pill fx-pill-green" }
      : overview.data_source === "memory_fallback"
        ? { label: "内存实时", className: "fx-pill fx-pill-amber" }
        : { label: "无样本", className: "fx-pill fx-pill-blue" }
    : null;

  const upstreamItems = overview?.upstreams.slice(0, 5) ?? [];
  const totalUpstreamQueries = Math.max(
    1,
    Number(overview?.upstream_total_queries ?? "0")
      || upstreamItems.reduce((sum, item) => sum + Number(item.queries), 0),
  );
  const maxUpstreamQueries = Math.max(
    1,
    ...upstreamItems.map((item) => Number(item.queries)),
  );

  return (
    <div className="fx-analytics-grid">
      {/* 1. 解析来源分布 */}
      <section className="fx-card" aria-label="解析来源分布">
        <div className="fx-card-head">
          <h4>来源分布</h4>
          {overview && total > 0 ? (
            <span className="fx-card-meta fx-mono">{formatCount(total)} 次</span>
          ) : null}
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
                      <span className="fx-donut-label"><i style={{ background: seg.color }} />{seg.label}</span>
                      <span className="fx-donut-vals fx-mono">
                        <span className="fx-donut-count">{formatCount(seg.value)}</span>
                        <strong>{pct}%</strong>
                      </span>
                    </div>
                  );
                })}
              </div>
            </div>
          ) : (
            <div className="fx-analytics-empty">暂无统计样本</div>
          )}
        </div>
      </section>

      {/* 2. 上游响应 */}
      <section className="fx-card" aria-label="上游响应">
        <div className="fx-card-head">
          <h4>上游响应</h4>
          <Button type="text" size="small" icon={<Zap size={13} aria-hidden="true" />} onClick={() => onProbe()}>
            测速
          </Button>
        </div>
        <div className="fx-analytics-body fx-upstream-body">
          {upstreamItems.length > 0 ? (
            <div className="fx-upstream-table">
              <div className="fx-upstream-header" aria-hidden="true">
                <span>上游</span>
                <span>请求量 / 占比</span>
                <span className="fx-col-right">均耗 / 成功率</span>
              </div>
              <div className="fx-upstream-bars">
                {upstreamItems.map((item) => {
                  const queries = Number(item.queries);
                  const sharePct = Math.min(100, (queries / totalUpstreamQueries) * 100);
                  const barWidth = Math.min(100, Math.max(4, Math.round((queries / maxUpstreamQueries) * 100)));
                  const latencyTone = item.avg_duration_ms < 50
                    ? "var(--fx-green)"
                    : item.avg_duration_ms < 120
                      ? "var(--fx-accent)"
                      : "var(--fx-amber)";
                  const successTone = item.success_rate >= 99
                    ? "var(--fx-text-3)"
                    : item.success_rate >= 95
                      ? "var(--fx-amber)"
                      : "var(--fx-rose)";
                  return (
                    <button key={item.name} type="button" className="fx-upstream-grid-row" onClick={() => onProbe(item.name)}>
                      <span className="fx-mono fx-upstream-name" title={item.name}>{item.name}</span>
                      <div className="fx-upstream-share-cell">
                        <div className="fx-upstream-share-top fx-mono">
                          <strong>{formatCount(queries)} 次</strong>
                          <span>{sharePct.toFixed(1)}%</span>
                        </div>
                        <div className="fx-bar-track fx-bar-track-sm">
                          <div className="fx-bar-fill" style={{ width: `${barWidth}%` }} />
                        </div>
                      </div>
                      <div className="fx-upstream-perf-cell fx-mono">
                        <strong style={{ color: latencyTone }}>{formatMs(item.avg_duration_ms)}</strong>
                        <span style={{ color: successTone }}>{item.success_rate.toFixed(1)}%</span>
                      </div>
                    </button>
                  );
                })}
              </div>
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
          {dataSourceBadge ? <span className={dataSourceBadge.className}>{dataSourceBadge.label}</span> : null}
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
        <div className="fx-kv-row">
          <span className="fx-kv-k">窗口平均响应</span>
          <span className="fx-kv-v fx-mono">
            {overview?.avg_client_response_ms !== null && overview?.avg_client_response_ms !== undefined
              ? formatMs(overview.avg_client_response_ms)
              : "—"}
          </span>
        </div>
        <div className="fx-kv-row fx-kv-stack">
          <div className="fx-kv-stack-head">
            <span className="fx-kv-k">详情存储</span>
            <span className="fx-kv-v fx-mono">
              {overview?.detail_status === "disabled"
                ? "未启用"
                : detailBytes !== null && refBytes
                  ? `${formatBytes(String(detailBytes))} / ${formatBytes(String(refBytes))}`
                  : detailBytes !== null
                    ? formatBytes(String(detailBytes))
                    : "—"}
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

function ClientRankingCard({
  overview,
  group,
  onGroupChange,
  topLimit,
  onTopLimitChange,
  keyword,
  onKeywordChange,
  onSelectClient,
}: {
  overview?: ServiceOverview;
  group: OverviewClientGroup;
  onGroupChange: (value: OverviewClientGroup) => void;
  topLimit: TopLimit;
  onTopLimitChange: (value: TopLimit) => void;
  keyword: string;
  onKeywordChange: (value: string) => void;
  onSelectClient: (client: ServiceOverview["top_clients"][number]) => void;
}) {
  const rows = useMemo(() => {
    const list = overview?.top_clients ?? [];
    const normalized = keyword.trim().toLowerCase();
    const filtered = normalized
      ? list.filter((item) =>
          item.display_name.toLowerCase().includes(normalized)
          || item.key.toLowerCase().includes(normalized)
          || (item.client_ip?.toLowerCase().includes(normalized) ?? false))
      : list;
    return filtered.slice(0, topLimit);
  }, [overview?.top_clients, keyword, topLimit]);

  const maxCount = Math.max(1, ...rows.map((item) => Number(item.queries)));

  return (
    <section className="fx-card fx-rank-card" aria-label="客户端请求数排行">
      <div className="fx-card-head">
        <h4>客户端请求数排行</h4>
        <Segmented<OverviewClientGroup>
          size="small"
          value={group}
          options={[
            { label: "按客户端", value: "client" },
            { label: "按源 IP", value: "ip" },
          ]}
          onChange={onGroupChange}
        />
      </div>
      <div className="fx-rank-toolbar">
        <Input
          size="small"
          allowClear
          className="fx-rank-search"
          prefix={<Search size={13} aria-hidden="true" />}
          placeholder="筛选客户端或 IP..."
          value={keyword}
          onChange={(event) => onKeywordChange(event.target.value)}
        />
        <Segmented<TopLimit>
          size="small"
          value={topLimit}
          options={[
            { label: "Top 10", value: 10 },
            { label: "Top 20", value: 20 },
            { label: "Top 50", value: 50 },
          ]}
          onChange={onTopLimitChange}
        />
      </div>
      {rows.length > 0 ? (
        <div className="fx-rank-table-wrap">
          <table className="fx-rank-table">
            <colgroup>
              <col className="fx-col-rank" />
              <col className="fx-col-main" />
              <col className="fx-col-count" />
              <col className="fx-col-stat" />
            </colgroup>
            <thead>
              <tr>
                <th>#</th>
                <th>{group === "client" ? "客户端" : "源 IP"}</th>
                <th>请求数 / 占比</th>
                <th className="fx-col-right">均耗 / 命中</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((item, index) => {
                const count = Number(item.queries);
                const barWidth = Math.max(4, Math.round((count / maxCount) * 100));
                const subParts = [
                  item.client_ip && item.client_ip !== item.display_name ? item.client_ip : null,
                  item.transports.length > 0 ? item.transports.map((t) => t.toUpperCase()).join(" / ") : null,
                ].filter(Boolean);
                return (
                  <tr
                    key={item.key}
                    className="fx-rank-row"
                    tabIndex={0}
                    onClick={() => onSelectClient(item)}
                    onKeyDown={(event) => {
                      if (event.key === "Enter" || event.key === " ") {
                        event.preventDefault();
                        onSelectClient(item);
                      }
                    }}
                  >
                    <td>
                      <span className={`fx-rank-num${index < 3 ? ` fx-rank-num-${index + 1}` : ""}`}>
                        {index + 1}
                      </span>
                    </td>
                    <td>
                      <div className="fx-rank-main">
                        <div className="fx-rank-title-line">
                          <span className="fx-rank-name" title={item.display_name}>{item.display_name}</span>
                          {item.configured && group === "client" ? (
                            <span className="fx-rank-tag">已配置</span>
                          ) : null}
                        </div>
                        <span className="fx-rank-sub fx-mono">
                          {subParts.length > 0 ? subParts.join(" · ") : "未配置客户端"}
                        </span>
                      </div>
                    </td>
                    <td>
                      <div className="fx-rank-count-cell">
                        <div className="fx-rank-count-top fx-mono">
                          <strong>{formatCount(count)}</strong>
                          <span>{item.share_percent.toFixed(1)}%</span>
                        </div>
                        <div className="fx-bar-track fx-bar-track-sm">
                          <div className="fx-bar-fill" style={{ width: `${barWidth}%` }} />
                        </div>
                      </div>
                    </td>
                    <td className="fx-col-right">
                      <div className="fx-rank-stat-cell fx-mono">
                        <strong>{formatMs(item.avg_duration_ms)}</strong>
                        <span>命中 {item.cache_hit_rate.toFixed(0)}%</span>
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : (
        <div className="fx-analytics-empty">暂无客户端排行样本</div>
      )}
    </section>
  );
}

function DomainRankingCard({
  overview,
  tab,
  onTabChange,
  topLimit,
  onTopLimitChange,
  keyword,
  onKeywordChange,
  onSelectDomain,
}: {
  overview?: ServiceOverview;
  tab: OverviewDomainTab;
  onTabChange: (value: OverviewDomainTab) => void;
  topLimit: TopLimit;
  onTopLimitChange: (value: TopLimit) => void;
  keyword: string;
  onKeywordChange: (value: string) => void;
  onSelectDomain: (qname: string) => void;
}) {
  const rows = useMemo(() => {
    const list = overview?.top_domains ?? [];
    const normalized = keyword.trim().toLowerCase();
    const filtered = normalized
      ? list.filter((item) => item.qname.toLowerCase().includes(normalized))
      : list;
    return filtered.slice(0, topLimit);
  }, [overview?.top_domains, keyword, topLimit]);

  const maxCount = Math.max(1, ...rows.map((item) => Number(item.queries)));

  return (
    <section className="fx-card fx-rank-card" aria-label="域名查询排行">
      <div className="fx-card-head">
        <h4>域名查询排行</h4>
        <Segmented<OverviewDomainTab>
          size="small"
          value={tab}
          options={[
            { label: "最热门", value: "all" },
            { label: "慢查询", value: "slow" },
            { label: "异常 / NX", value: "error" },
          ]}
          onChange={onTabChange}
        />
      </div>
      <div className="fx-rank-toolbar">
        <Input
          size="small"
          allowClear
          className="fx-rank-search"
          prefix={<Search size={13} aria-hidden="true" />}
          placeholder="筛选域名..."
          value={keyword}
          onChange={(event) => onKeywordChange(event.target.value)}
        />
        <Segmented<TopLimit>
          size="small"
          value={topLimit}
          options={[
            { label: "Top 10", value: 10 },
            { label: "Top 20", value: 20 },
            { label: "Top 50", value: 50 },
          ]}
          onChange={onTopLimitChange}
        />
      </div>
      {rows.length > 0 ? (
        <div className="fx-rank-table-wrap">
          <table className="fx-rank-table">
            <colgroup>
              <col className="fx-col-rank" />
              <col className="fx-col-main" />
              <col className="fx-col-count" />
              <col className="fx-col-stat" />
            </colgroup>
            <thead>
              <tr>
                <th>#</th>
                <th>域名</th>
                <th>查询数 / 占比</th>
                <th className="fx-col-right">{tab === "error" ? "异常 / 均耗" : "均耗 / 回源"}</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((item, index) => {
                const count = Number(item.queries);
                const upstreamCount = Number(item.upstream_queries);
                const errorCount = Number(item.error_queries);
                const barWidth = Math.max(4, Math.round((count / maxCount) * 100));
                return (
                  <tr
                    key={item.qname}
                    className="fx-rank-row"
                    tabIndex={0}
                    onClick={() => onSelectDomain(item.qname)}
                    onKeyDown={(event) => {
                      if (event.key === "Enter" || event.key === " ") {
                        event.preventDefault();
                        onSelectDomain(item.qname);
                      }
                    }}
                  >
                    <td>
                      <span className={`fx-rank-num${index < 3 ? ` fx-rank-num-${index + 1}` : ""}`}>
                        {index + 1}
                      </span>
                    </td>
                    <td>
                      <div className="fx-rank-main">
                        <div className="fx-rank-title-line">
                          <span className="fx-rank-name fx-mono" title={item.qname}>{item.qname}</span>
                        </div>
                        <span className="fx-rank-sub fx-mono">
                          {item.primary_qtype}
                          {item.top_error_rcode ? ` · ${item.top_error_rcode}` : ""}
                        </span>
                      </div>
                    </td>
                    <td>
                      <div className="fx-rank-count-cell">
                        <div className="fx-rank-count-top fx-mono">
                          <strong>{formatCount(count)}</strong>
                          <span>{item.share_percent.toFixed(1)}%</span>
                        </div>
                        <div className="fx-bar-track fx-bar-track-sm">
                          <div
                            className="fx-bar-fill"
                            style={{
                              width: `${barWidth}%`,
                              background: tab === "error" ? "var(--fx-rose)" : "var(--fx-teal)",
                            }}
                          />
                        </div>
                      </div>
                    </td>
                    <td className="fx-col-right">
                      {tab === "error" ? (
                        <div className="fx-rank-stat-cell fx-mono">
                          <strong className="fx-text-rose">{formatCount(errorCount)} 次</strong>
                          <span>{formatMs(item.avg_duration_ms)}</span>
                        </div>
                      ) : (
                        <div className="fx-rank-stat-cell fx-mono">
                          <strong>{formatMs(item.avg_duration_ms)}</strong>
                          <span>回源 {formatCount(upstreamCount)}</span>
                        </div>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : (
        <div className="fx-analytics-empty">暂无域名排行样本</div>
      )}
    </section>
  );
}

function TimelineDistributionCard({ overview, timeZone }: { overview?: ServiceOverview; timeZone: string }) {
  const buckets = overview?.timeline ?? [];
  const totals = buckets.map((bucket) =>
    Number(bucket.cache_hit) + Number(bucket.optimistic_hit) + Number(bucket.upstream) + Number(bucket.hosts) + Number(bucket.other),
  );
  const peak = Math.max(1, ...totals);
  const labelStep = Math.max(1, Math.ceil(buckets.length / 6));

  return (
    <section className="fx-card" aria-label="查询量时段分布">
      <div className="fx-card-head">
        <h4>查询量时段分布</h4>
        <div className="fx-timeline-legend">
          <span><i style={{ background: "var(--fx-green)" }} />缓存</span>
          <span><i style={{ background: "var(--fx-teal)" }} />乐观</span>
          <span><i style={{ background: "var(--fx-accent)" }} />上游</span>
          <span><i style={{ background: "var(--fx-indigo)" }} />Hosts</span>
        </div>
      </div>
      <div className="fx-analytics-body">
        {buckets.length > 0 && totals.some((value) => value > 0) ? (
          <div className="fx-timeline-chart">
            <div className="fx-timeline-bars">
              {buckets.map((bucket, index) => {
                const total = totals[index] ?? 0;
                const cache = Number(bucket.cache_hit);
                const opt = Number(bucket.optimistic_hit);
                const up = Number(bucket.upstream);
                const hosts = Number(bucket.hosts) + Number(bucket.other);
                const heightPct = total > 0 ? Math.max(4, Math.round((total / peak) * 100)) : 0;
                const parts = formatTimeParts(bucket.bucket_start_ms, timeZone);
                const title = `${parts.date} ${parts.time.slice(0, 5)} · 共 ${formatCount(total)} 次（缓存 ${formatCount(cache)} / 乐观 ${formatCount(opt)} / 上游 ${formatCount(up)} / Hosts ${formatCount(hosts)}）`;
                return (
                  <div key={bucket.bucket_start_ms} className="fx-timeline-col" title={title}>
                    <div className="fx-timeline-stack" style={{ height: `${heightPct}%` }}>
                      {hosts > 0 ? <span style={{ flexGrow: hosts, background: "var(--fx-indigo)" }} /> : null}
                      {up > 0 ? <span style={{ flexGrow: up, background: "var(--fx-accent)" }} /> : null}
                      {opt > 0 ? <span style={{ flexGrow: opt, background: "var(--fx-teal)" }} /> : null}
                      {cache > 0 ? <span style={{ flexGrow: cache, background: "var(--fx-green)" }} /> : null}
                    </div>
                  </div>
                );
              })}
            </div>
            <div className="fx-timeline-axis fx-mono">
              {buckets.map((bucket, index) => {
                const show = index === 0 || index === buckets.length - 1 || index % labelStep === 0;
                const parts = formatTimeParts(bucket.bucket_start_ms, timeZone);
                const text = overview?.window === "7d" || overview?.window === "30d"
                  ? parts.date.slice(5)
                  : parts.time.slice(0, 5);
                return (
                  <span key={bucket.bucket_start_ms} className={show ? "" : "fx-timeline-tick-hidden"}>
                    {show ? text : ""}
                  </span>
                );
              })}
            </div>
          </div>
        ) : (
          <div className="fx-analytics-empty">暂无时段分布样本</div>
        )}
      </div>
    </section>
  );
}

function ProtocolBreakdownCard({ overview }: { overview?: ServiceOverview }) {
  const qtypes = overview?.qtypes.slice(0, 6) ?? [];
  const rcodes = overview?.rcodes.slice(0, 6) ?? [];
  const maxQtype = Math.max(1, ...qtypes.map((item) => Number(item.count)));
  const maxRcode = Math.max(1, ...rcodes.map((item) => Number(item.count)));
  const total = Number(overview?.total_queries ?? "0");
  const transports = overview
    ? [
        { label: "DoH", count: Number(overview.transports.doh), className: "fx-pill fx-pill-blue" },
        { label: "UDP", count: Number(overview.transports.udp), className: "fx-pill fx-pill-teal" },
        { label: "TCP", count: Number(overview.transports.tcp), className: "fx-pill fx-pill-green" },
      ]
    : [];

  return (
    <section className="fx-card" aria-label="类型响应码与协议分布">
      <div className="fx-card-head">
        <h4>类型、响应码与协议</h4>
        {overview && total > 0 ? (
          <div className="fx-transport-pills">
            {transports.map((item) => (
              <span key={item.label} className={`${item.className} fx-mono`}>
                {item.label} {total > 0 ? `${Math.round((item.count / total) * 100)}%` : "0%"}
              </span>
            ))}
          </div>
        ) : null}
      </div>
      <div className="fx-analytics-body">
        {qtypes.length > 0 || rcodes.length > 0 ? (
          <div className="fx-dist-grid">
            <div className="fx-dist-col">
              <div className="fx-dist-heading">记录类型 (QTYPE)</div>
              {qtypes.map((item) => {
                const count = Number(item.count);
                const width = Math.max(6, Math.round((count / maxQtype) * 100));
                return (
                  <div key={item.qtype} className="fx-dist-row">
                    <div className="fx-dist-row-head fx-mono">
                      <span>{item.qtype}</span>
                      <strong>{formatCount(count)}</strong>
                    </div>
                    <div className="fx-bar-track fx-bar-track-sm">
                      <div className="fx-bar-fill" style={{ width: `${width}%`, background: "var(--fx-accent)" }} />
                    </div>
                  </div>
                );
              })}
            </div>
            <div className="fx-dist-col">
              <div className="fx-dist-heading">响应码 (RCODE)</div>
              {rcodes.map((item) => {
                const count = Number(item.count);
                const width = Math.max(6, Math.round((count / maxRcode) * 100));
                const tone = item.rcode === "NOERROR"
                  ? "var(--fx-green)"
                  : item.rcode === "NXDOMAIN"
                    ? "var(--fx-amber)"
                    : "var(--fx-rose)";
                return (
                  <div key={item.rcode} className="fx-dist-row">
                    <div className="fx-dist-row-head fx-mono">
                      <span>{item.rcode}</span>
                      <strong>{formatCount(count)}</strong>
                    </div>
                    <div className="fx-bar-track fx-bar-track-sm">
                      <div className="fx-bar-fill" style={{ width: `${width}%`, background: tone }} />
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        ) : (
          <div className="fx-analytics-empty">暂无类型与响应码样本</div>
        )}
      </div>
    </section>
  );
}

function SystemStripCell({
  label,
  measurement,
  formatter,
  unit,
  hint,
  icon: Icon,
  tone = "neutral",
  interactive = false,
  trailing,
}: {
  label: string;
  measurement: Measurement;
  formatter: (value: string | number) => string;
  unit?: string;
  hint: string;
  icon: LucideIcon;
  tone?: "neutral" | "green" | "blue" | "indigo";
  interactive?: boolean;
  trailing?: React.ReactNode;
}) {
  return (
    <div
      className={`fx-system-cell${interactive ? " fx-system-cell-interactive" : ""}`}
      role="group"
      aria-label={label}
    >
      <div className="fx-system-cell-left">
        <span className={`fx-system-cell-icon-wrap fx-system-cell-icon-${tone}`} aria-hidden="true">
          <Icon size={14} strokeWidth={1.9} />
        </span>
        <span className="fx-system-cell-label">{label}</span>
        <span className="fx-system-cell-hint">{hint}</span>
      </div>
      <div className="fx-system-cell-right">
        {measurement.state === "available" ? (
          <span className="fx-system-cell-value fx-mono">
            <span>{formatter(measurement.value)}</span>
            {unit ? <>{" "}<span className="fx-system-cell-unit">{unit}</span></> : null}
          </span>
        ) : (
          <InlineUnavailable reasonCode={unavailableLabel(measurement.reason, measurement.observed_seconds)} />
        )}
        {trailing}
      </div>
    </div>
  );
}

function realtimeReadout(measurement: RateMeasurement | undefined): Measurement {
  return measurement ?? { state: "unavailable", reason: "warmup", observed_seconds: null };
}

function averageQps(rpm: RateMeasurement): RateMeasurement {
  return rpm.state === "available" ? { state: "available", value: rpm.value / 60 } : rpm;
}

function Metric({
  label,
  measurement,
  formatter,
  unit,
  hint,
  icon: Icon,
  tone = "neutral",
  footer,
  footerUnit,
}: {
  label: string;
  measurement: Measurement;
  formatter: (value: string | number) => string;
  unit?: string;
  hint: string;
  icon: LucideIcon;
  tone?: "neutral" | "qps" | "rpm" | "client-latency" | "upstream-latency";
  footer?: FooterMetric;
  footerUnit?: string;
}) {
  return (
    <div className={`service-status-metric service-status-metric-${tone}`} role="group" aria-label={label}>
      <div className="service-status-metric-heading">
        <span className="metric-label">{label}</span>
        <span className={`metric-icon-badge metric-icon-badge-${tone}`} aria-hidden="true">
          <Icon className={`metric-icon metric-icon-${tone}`} size={16} strokeWidth={1.9} />
        </span>
      </div>
      {measurement.state === "available" ? (
        <div className="service-status-value fx-mono">
          <span>{formatter(measurement.value)}</span>
          {unit ? <>{" "}<span className="service-status-unit">{unit}</span></> : null}
        </div>
      ) : (
        <div className="service-status-unavailable">
          <InlineUnavailable reasonCode={unavailableLabel(measurement.reason, measurement.observed_seconds)} />
        </div>
      )}
      <div className="service-status-foot">
        <span className="service-status-hint">{hint}</span>
        {footer ? (
          <span className="service-status-average fx-mono">
            {footer.label ? `${footer.label} ` : null}
            {footer.text !== undefined ? (
              <strong>{footer.text}</strong>
            ) : footer.measurement?.state === "available" ? (
              <strong>
                {footerUnit === "ms"
                  ? `${formatLatencyNumber(footer.measurement.value)} ms`
                  : formatRate(footer.measurement.value)}
              </strong>
            ) : footer.measurement ? (
              unavailableLabel(footer.measurement.reason, footer.measurement.observed_seconds)
            ) : null}
          </span>
        ) : null}
      </div>
    </div>
  );
}

function unavailableLabel(reason: string, observedSeconds: number | null): string {
  if (reason === "warmup") return `暖机中${observedSeconds === null ? "" : ` · ${observedSeconds}s`}`;
  if (reason === "no_samples") return "暂无样本";
  if (reason === "observation_gap") return "观测存在缺口";
  if (reason === "sampling_failed") return "采样失败";
  return "平台不支持";
}

function formatRate(value: number): string {
  return new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 2 }).format(value);
}

function formatLatencyNumber(value: number): string {
  return new Intl.NumberFormat("zh-CN", {
    maximumFractionDigits: value < 10 ? 2 : 1,
  }).format(value);
}

function formatMs(value: number): string {
  return `${formatLatencyNumber(value)} ms`;
}
