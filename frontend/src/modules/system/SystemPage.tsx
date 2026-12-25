import type { ReactNode } from "react";
import { useInRouterContext, useNavigate } from "react-router-dom";
import { Alert, Button, Flex, Tooltip, Typography } from "antd";
import { ChevronDown, RefreshCw } from "lucide-react";
import type { components } from "@/shared/api/generated-v2";
import { ApiError, getSafeErrorMessage } from "@/shared/api/errors";
import { ConfigSyncBadge } from "@/shared/components/ConfigStateSummary";
import { OnlineClientsPopover } from "@/shared/components/OnlineClientsPopover";
import { PageFrame } from "@/shared/components/PageFrame";
import { InlineUnavailable, PageState } from "@/shared/components/PageState";
import { useConfigModule, useConfigState } from "@/shared/config/hooks";
import {
  formatBytes,
  formatCount,
  formatEpochMillis,
  formatPercent,
  formatUptimeClock,
} from "@/shared/formatters";
import { useServerTimeZone } from "@/shared/time/TimeZoneContext";
import { useDisplayedUptime, useProcessMetrics, useServiceMetrics, useSystemConfig } from "./hooks";
import { MemoryAnalysisCard } from "./MemoryAnalysisCard";
import { useMemoryAnalysis } from "./memory-hooks";
import { formatMemoryBytes, measuredBytes, parseMemoryBytes } from "./memory-model";

type Schemas = components["schemas"];
type Unavailable = Schemas["Unavailable"];
type ModuleRuntime = Schemas["ModuleRuntime"];
type ListenerBinding = Extract<ModuleRuntime, { module: "listener" }>["bindings"][number];

const transportLabels: Record<Schemas["Transport"], string> = { udp: "UDP", tcp: "TCP", doh: "DoH" };

const restartLabels: Record<Schemas["SystemConfigRead"]["restart_required"][number], string> = {
  database: "数据库",
  webui: "WebUI 监听",
  "dns.resolve_log": "解析详情记录",
};

const cacheStateLabels: Record<Schemas["CacheSnapshotStatus"]["state"], string> = {
  disabled: "已禁用",
  idle: "空闲",
  writing: "写入中",
  restoring: "恢复中",
  failed: "失败",
};

function KpiCard({
  label,
  value,
  sub,
  tone,
  subLabel,
}: {
  label: string;
  value: ReactNode;
  sub?: ReactNode;
  tone: "blue" | "teal" | "indigo" | "amber";
  subLabel?: string;
}) {
  return (
    <div className={`fx-sys-kpi fx-sys-kpi-${tone}`} role="listitem">
      <span className="fx-sys-kpi-label">{label}</span>
      <div className="fx-sys-kpi-val fx-mono">{value}</div>
      {sub ? (
        <span className="fx-sys-kpi-sub" role={subLabel ? "group" : undefined} aria-label={subLabel}>
          {sub}
        </span>
      ) : null}
    </div>
  );
}

function KvRow({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="fx-kv-row" role="group" aria-label={label}>
      <span className="fx-kv-k">{label}</span>
      <span className="fx-kv-v">{children}</span>
    </div>
  );
}

function measurementValue<T extends number | string>(
  measurement: { state: "available"; value: T } | Unavailable,
  format: (value: T) => string,
): ReactNode {
  if (measurement.state === "unavailable") {
    return <InlineUnavailable reasonCode={measurement.reason} />;
  }
  return format(measurement.value);
}

function failureValue(isError: boolean, error: unknown): ReactNode {
  return isError
    ? <InlineUnavailable reasonCode={`${error instanceof ApiError ? `${error.code}；` : ""}${getSafeErrorMessage(error)}`} />
    : null;
}

function hostText(value: string | null | undefined): ReactNode {
  return value ? value : <InlineUnavailable />;
}

function readyFraction(runtime: ModuleRuntime[] | undefined): { ready: number; total: number } | null {
  const conditions = (runtime ?? []).flatMap((item) => ("condition" in item ? [item.condition] : []));
  if (conditions.length === 0) return null;
  return {
    ready: conditions.filter((condition) => condition === "ready").length,
    total: conditions.length,
  };
}

export function SystemPage() {
  const inRouter = useInRouterContext();
  if (inRouter) return <SystemPageInRouter />;
  return <SystemPageContent navigate={() => {}} />;
}

function SystemPageInRouter() {
  const navigate = useNavigate();
  return <SystemPageContent navigate={(path) => void navigate(path)} />;
}

function SystemPageContent({ navigate }: { navigate: (path: string) => void }) {
  const { timeZone } = useServerTimeZone();
  const metricsQuery = useProcessMetrics();
  const metrics = metricsQuery.data;
  const displayedUptime = useDisplayedUptime(metrics?.uptime_seconds, metricsQuery.dataUpdatedAt);
  const memory = useMemoryAnalysis();
  const systemQuery = useSystemConfig();
  const stateQuery = useConfigState();
  const serviceQuery = useServiceMetrics();
  const listenerQuery = useConfigModule("listener");
  const dnsQuery = useConfigModule("dns");
  const hostsQuery = useConfigModule("hosts");
  const ruleSetsQuery = useConfigModule("rule_set");

  const queries = [metricsQuery, memory.query, systemQuery, stateQuery, serviceQuery, listenerQuery, dnsQuery, hostsQuery, ruleSetsQuery];
  const refreshing = queries.some((query) => query.isFetching);
  const refresh = () => {
    void Promise.all(queries.map((query) => query.refetch()));
  };

  const host = metrics?.host;
  const bindings: ListenerBinding[] = listenerQuery.data?.runtime.flatMap(
    (runtime) => (runtime.module === "listener" ? runtime.bindings : []),
  ) ?? [];
  const cacheSnapshot = dnsQuery.data?.runtime.flatMap(
    (runtime) => (runtime.module === "dns" ? [runtime.snapshot] : []),
  )[0];
  const state = stateQuery.data;
  const restartRequired = systemQuery.data?.restart_required ?? [];
  const hostsReady = readyFraction(hostsQuery.data?.runtime);
  const rulesReady = readyFraction(ruleSetsQuery.data?.runtime);

  // 从同进程内存快照补充峰值 RSS 与 Linux FD，避免跨卡片重复展示
  const memoryData = memory.query.data
    && metrics
    && memory.query.data.process_id === metrics.host.process_id
    && memory.query.data.started_at_ms === metrics.started_at_ms
    ? memory.query.data
    : undefined;
  const peakRss = memoryData ? measuredBytes(memoryData.os.peak_rss_bytes) : null;
  const openFdsRaw = memoryData?.snapshot?.modules
    .find((m) => m.id === "connections")
    ?.counters.find((c) => c.key === "open_fds")?.value;
  const openFds = parseMemoryBytes(openFdsRaw);

  const listenerValue = failureValue(listenerQuery.isError, listenerQuery.error) ?? (
    listenerQuery.data === undefined
      ? "—"
      : bindings.length === 0
        ? "无监听绑定"
        : (
          <span className="fx-sys-pill-group">
            {bindings.slice(0, 4).map((b) => (
              <span
                key={`${b.transport}-${b.address}-${b.port}-${b.endpoint_name ?? ""}`}
                className={`fx-pill fx-mono ${b.accepting ? "fx-pill-green" : "fx-pill-amber"}`}
              >
                {transportLabels[b.transport]} {b.address}:{b.port}
              </span>
            ))}
            {bindings.length > 4 ? <span className="fx-pill fx-mono">+{bindings.length - 4}</span> : null}
          </span>
        )
  );

  const cacheValue = failureValue(dnsQuery.isError, dnsQuery.error) ?? (
    cacheSnapshot === undefined
      ? "—"
      : (
        <span className="fx-sys-inline-val">
          <span className={`fx-pill ${cacheSnapshot.state === "failed" ? "fx-pill-rose" : "fx-pill-muted"}`}>
            {cacheStateLabels[cacheSnapshot.state]}
          </span>
          <span className="fx-mono">
            第 {cacheSnapshot.generation} 代
            {cacheSnapshot.file_bytes === null ? "" : ` · ${formatBytes(cacheSnapshot.file_bytes)}`}
          </span>
        </span>
      )
  );

  const revisionValue = failureValue(stateQuery.isError, stateQuery.error) ?? (
    state === undefined ? "—" : (
      <span className="fx-sys-inline-val">
        <Typography.Text code>{state.config_digest.slice(0, 12)}</Typography.Text>
        <ConfigSyncBadge state={state} />
      </span>
    )
  );

  const resourceValue = failureValue(hostsQuery.isError || ruleSetsQuery.isError, hostsQuery.error ?? ruleSetsQuery.error) ?? (
    hostsReady === null && rulesReady === null ? "—" : (
      <span className="fx-sys-pill-group">
        {hostsReady ? (
          <Button
            size="small"
            className={hostsReady.ready < hostsReady.total ? "fx-sys-res-warn" : undefined}
            onClick={() => navigate("/hosts")}
          >
            Hosts {hostsReady.ready}/{hostsReady.total}
          </Button>
        ) : null}
        {rulesReady ? (
          <Button
            size="small"
            className={rulesReady.ready < rulesReady.total ? "fx-sys-res-warn" : undefined}
            onClick={() => navigate("/rule-sets")}
          >
            规则集 {rulesReady.ready}/{rulesReady.total}
          </Button>
        ) : null}
      </span>
    )
  );

  const onlineClientsMeasurement = serviceQuery.data?.online_clients;
  const onlineClientsValue = failureValue(serviceQuery.isError, serviceQuery.error) ?? (
    onlineClientsMeasurement === undefined
      ? "—"
      : onlineClientsMeasurement.state === "available"
        ? (
          <OnlineClientsPopover
            available
            count={onlineClientsMeasurement.value}
            onSelectPath={navigate}
            className="fx-sys-online-trigger fx-mono"
            ariaLabel={`查看在线客户端，当前 ${formatCount(onlineClientsMeasurement.value)} 个`}
          >
            <span>{formatCount(onlineClientsMeasurement.value)} 个</span>
            <ChevronDown size={13} aria-hidden="true" />
          </OnlineClientsPopover>
        )
        : <InlineUnavailable reasonCode={onlineClientsMeasurement.reason} />
  );

  const workPathValue = failureValue(systemQuery.isError, systemQuery.error) ?? (
    systemQuery.data === undefined ? "—" : <Typography.Text code>{systemQuery.data.work_path}</Typography.Text>
  );

  const acceptingCount = bindings.filter((b) => b.accepting).length;

  return (
    <PageFrame
      title="系统运行状态"
      actions={(
        <Flex align="center" gap={10} wrap>
          {metrics ? (
            <>
              <Tooltip title={`采样时间：${formatEpochMillis(metrics.sampled_at_ms, timeZone)}`}>
                <span className="fx-pill fx-pill-green fx-sys-status-dot">运行中</span>
              </Tooltip>
              <span className="fx-pill fx-pill-muted fx-mono">v{metrics.version}</span>
              <span className="fx-sys-sample-time fx-mono" role="group" aria-label="采样时间">
                {formatEpochMillis(metrics.sampled_at_ms, timeZone)}
              </span>
            </>
          ) : null}
          <Button icon={<RefreshCw size={14} />} loading={refreshing} onClick={refresh}>
            刷新
          </Button>
        </Flex>
      )}
    >
      {restartRequired.length > 0 ? (
        <Alert
          className="fx-sys-restart-alert"
          type="warning"
          showIcon
          title={`以下配置已修改，需重启 FluxDNS 后生效：${restartRequired.map((component) => restartLabels[component]).join("、")}`}
        />
      ) : null}
      <PageState
        loading={metricsQuery.isLoading}
        error={metricsQuery.error}
        hasData={!!metrics}
        onRetry={() => void refresh()}
      />
      {metrics ? (
        <div className="fx-sys-stack">
          <div className="fx-sys-kpi-grid" role="list" aria-label="进程指标">
            <KpiCard
              tone="blue"
              label="运行时长"
              value={displayedUptime === undefined
                ? <InlineUnavailable reasonCode="invalid_sample" />
                : formatUptimeClock(displayedUptime)}
              sub={formatEpochMillis(metrics.started_at_ms, timeZone)}
              subLabel="启动时间"
            />
            <KpiCard
              tone="teal"
              label="常驻内存"
              value={measurementValue(metrics.rss_bytes, formatBytes)}
              sub={peakRss !== null ? `峰值 ${formatMemoryBytes(peakRss)}` : undefined}
            />
            <KpiCard
              tone="indigo"
              label="CPU"
              value={measurementValue(metrics.cpu_percent, formatPercent)}
              sub={host ? `${formatCount(host.logical_cores)} 核` : undefined}
            />
            <KpiCard
              tone="amber"
              label="线程数"
              value={measurementValue(metrics.threads, formatCount)}
              sub={openFds !== null ? `${openFds.toLocaleString("zh-CN")} FD` : undefined}
            />
          </div>

          <MemoryAnalysisCard processId={metrics.host.process_id} startedAtMs={metrics.started_at_ms} />

          <div className="fx-card-grid">
            <section className="fx-card" aria-labelledby="system-runtime-host-title">
              <div className="fx-card-head">
                <h3 id="system-runtime-host-title">运行环境</h3>
              </div>
              <KvRow label="FluxDNS 版本"><span className="fx-pill fx-pill-blue fx-mono">v{metrics.version}</span></KvRow>
              <KvRow label="操作系统">{hostText(host?.os)}</KvRow>
              <KvRow label="内核 / 构建版本"><span className="fx-mono">{hostText(host?.kernel)}</span></KvRow>
              <KvRow label="CPU 架构">
                <span className="fx-mono">
                  {host ? `${host.arch} · ${formatCount(host.logical_cores)} 逻辑核心` : "—"}
                </span>
              </KvRow>
              <KvRow label="主机名">
                <span className="fx-sys-inline-val fx-mono">
                  {hostText(host?.hostname)}
                  {host ? <span className="fx-sys-pid" role="group" aria-label="进程 ID">PID {formatCount(host.process_id)}</span> : null}
                </span>
              </KvRow>
              <KvRow label="数据目录">{workPathValue}</KvRow>
            </section>

            <section className="fx-card" aria-labelledby="system-runtime-dataplane-title">
              <div className="fx-card-head">
                <h3 id="system-runtime-dataplane-title">数据面摘要</h3>
                {bindings.length > 0 ? (
                  <span className={`fx-pill ${acceptingCount === bindings.length ? "fx-pill-green" : "fx-pill-amber"}`}>
                    {acceptingCount}/{bindings.length} 就绪
                  </span>
                ) : null}
              </div>
              <KvRow label="监听入口">{listenerValue}</KvRow>
              <KvRow label="在线客户端"><span className="fx-mono">{onlineClientsValue}</span></KvRow>
              <KvRow label="DNS 缓存快照">{cacheValue}</KvRow>
              <KvRow label="配置版本">{revisionValue}</KvRow>
              <KvRow label="资源状态">{resourceValue}</KvRow>
            </section>
          </div>
        </div>
      ) : null}
    </PageFrame>
  );
}
