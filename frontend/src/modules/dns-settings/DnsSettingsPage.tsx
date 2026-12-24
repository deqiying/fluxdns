import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Button, Form, Input, InputNumber, Select, Space, Switch, Tag } from "antd";
import { Pencil } from "lucide-react";
import type { components } from "@/shared/api/generated-v2";
import { ConfigFormDrawer } from "@/shared/components/ConfigFormDrawer";
import { ByteSizeInput } from "@/shared/components/ByteSizeInput";
import { DurationInput, durationNonNegativeRequiredRules, durationOptionalRules, durationRequiredRules } from "@/shared/components/DurationInput";
import { InfoTip } from "@/shared/components/InfoTip";
import { PageFrame } from "@/shared/components/PageFrame";
import { PageState } from "@/shared/components/PageState";
import { useConfigSave, useConfigModule, useConfigState } from "@/shared/config/hooks";
import { formatDurationText, normalizeDuration } from "@/shared/config/form-values";
import { formatBytes } from "@/shared/formatters";
import { getRetentionStatus, retentionStatusKey } from "./api";

type Schemas = components["schemas"];
type Dns = Schemas["Dns"];
type Statistics = Schemas["Statistics"];

interface DnsFormValues {
  cache_enabled: boolean;
  /** 由 ByteSizeInput 写入的整数字节数；undefined 表示当前输入无法换算，交给 required 规则拦截。 */
  cache_size_bytes: number | undefined;
  failure_ttl: string;
  negative_ttl_max: string;
  optimistic_enabled: boolean;
  optimistic_answer_ttl: string;
  optimistic_max_age: string;
  optimistic_negative_max_age: string;
  snapshot_enabled: boolean;
  snapshot_path: string;
  snapshot_interval: string;
  ttl_mode: "inherit" | "enabled" | "disabled";
  ttl_min?: string;
  ttl_max?: string;
  ecs_mode: Schemas["Ecs"]["mode"];
  ecs_custom_ip?: string;
  resolve_log_enable: boolean;
}

interface RetentionFormValues {
  days: number;
  grace_days: number;
  /** 同 cache_size_bytes：undefined 由 required 规则拦截，保存前显式收窄。 */
  reference_size_bytes: number | undefined;
}

const dnsFieldAliases = {
  "cache.enabled": "cache_enabled", "cache.memory.max_size_bytes": "cache_size_bytes",
  "cache.failure_ttl": "failure_ttl", "cache.negative_ttl_max": "negative_ttl_max",
  "cache.optimistic.enabled": "optimistic_enabled", "cache.optimistic.answer_ttl": "optimistic_answer_ttl",
  "cache.optimistic.max_age": "optimistic_max_age", "cache.optimistic.negative_max_age": "optimistic_negative_max_age",
  "cache.persistence.enabled": "snapshot_enabled", "cache.persistence.path": "snapshot_path", "cache.persistence.snapshot_interval": "snapshot_interval",
  "ttl_override.enabled": "ttl_mode", "ttl_override.min": "ttl_min", "ttl_override.max": "ttl_max",
  "edns_client_subnet.mode": "ecs_mode", "edns_client_subnet.custom_ip": "ecs_custom_ip", "resolve_log.enable": "resolve_log_enable",
};
const retentionFieldAliases = { "retention.days": "days", "retention.grace_days": "grace_days", "retention.reference_size_bytes": "reference_size_bytes" };

export function DnsSettingsPage() {
  const state = useConfigState();
  const dnsQuery = useConfigModule("dns");
  const statisticsQuery = useConfigModule("statistics");
  const retentionQuery = useQuery({ queryKey: retentionStatusKey, queryFn: ({ signal }) => getRetentionStatus(signal) });
  const dnsMutation = useConfigSave();
  const statisticsMutation = useConfigSave();
  const [dnsForm] = Form.useForm<DnsFormValues>();
  const [retentionForm] = Form.useForm<RetentionFormValues>();
  const ttlMode = Form.useWatch("ttl_mode", dnsForm);
  const ecsMode = Form.useWatch("ecs_mode", dnsForm);
  const [editor, setEditor] = useState<"dns" | "retention" | null>(null);
  const [dirty, setDirty] = useState(false);
  const initializedEditor = useRef<typeof editor>(null);
  const dns = dnsQuery.data?.values.find((item) => item.module === "dns")?.value;
  const statistics = statisticsQuery.data?.values.find((item) => item.module === "statistics")?.value;

  useEffect(() => {
    if (!editor) { initializedEditor.current = null; return; }
    if (initializedEditor.current === editor) return;
    initializedEditor.current = editor;
    setDirty(false);
    if (editor === "dns") {
      dnsMutation.reset();
      dnsForm.resetFields();
      const cache = dns?.cache;
      dnsForm.setFieldsValue({
        cache_enabled: cache?.enabled ?? false,
        cache_size_bytes: cache?.memory.max_size_bytes ?? 67_108_864,
        failure_ttl: normalizeDuration(cache?.failure_ttl) ?? "5s",
        negative_ttl_max: normalizeDuration(cache?.negative_ttl_max) ?? "5m",
        optimistic_enabled: cache?.optimistic.enabled ?? false,
        optimistic_answer_ttl: normalizeDuration(cache?.optimistic.answer_ttl) ?? "10s",
        optimistic_max_age: normalizeDuration(cache?.optimistic.max_age) ?? "24h",
        optimistic_negative_max_age: normalizeDuration(cache?.optimistic.negative_max_age) ?? "5m",
        snapshot_enabled: cache?.persistence?.enabled ?? false,
        snapshot_path: cache?.persistence?.path ?? "./data/dns-cache.fdcs",
        snapshot_interval: normalizeDuration(cache?.persistence?.snapshot_interval) ?? "5m",
        ttl_mode: dns?.ttl_override ? (dns.ttl_override.enabled === false ? "disabled" : "enabled") : "inherit",
        ttl_min: normalizeDuration(dns?.ttl_override?.min),
        ttl_max: normalizeDuration(dns?.ttl_override?.max),
        ecs_mode: dns?.edns_client_subnet?.mode ?? "disabled",
        ecs_custom_ip: dns?.edns_client_subnet?.custom_ip,
        resolve_log_enable: dns?.resolve_log?.enable ?? false,
      });
    } else {
      statisticsMutation.reset();
      retentionForm.resetFields();
      retentionForm.setFieldsValue({
        days: statistics?.retention?.days ?? 7,
        grace_days: statistics?.retention?.grace_days ?? 3,
        reference_size_bytes: statistics?.retention?.reference_size_bytes ?? 1_073_741_824,
      });
    }
  }, [dns, editor, dnsForm, retentionForm, statistics]);

  const saveDns = (values: DnsFormValues) => {
    const cacheSizeBytes = values.cache_size_bytes;
    // 空值或超出 Bytes 上限的输入已由 required 规则在 validateFields 拦下，此处仅做类型收窄，不掩盖校验失败。
    if (cacheSizeBytes === undefined) return;
    const value: Dns = {
      cache: {
        enabled: values.cache_enabled,
        memory: { max_size_bytes: cacheSizeBytes },
        failure_ttl: values.failure_ttl,
        negative_ttl_max: values.negative_ttl_max,
        optimistic: { enabled: values.optimistic_enabled, answer_ttl: values.optimistic_answer_ttl, max_age: values.optimistic_max_age, negative_max_age: values.optimistic_negative_max_age },
        persistence: { enabled: values.snapshot_enabled, path: values.snapshot_path, snapshot_interval: values.snapshot_interval },
      },
      ...(values.ttl_mode === "inherit" ? {} : { ttl_override: values.ttl_mode === "disabled" ? { enabled: false } : { enabled: true, ...(values.ttl_min ? { min: values.ttl_min } : {}), ...(values.ttl_max ? { max: values.ttl_max } : {}) } }),
      edns_client_subnet: { mode: values.ecs_mode, ...((values.ecs_mode === "custom" || values.ecs_mode === "client_or_custom") && values.ecs_custom_ip ? { custom_ip: values.ecs_custom_ip } : {}) },
      resolve_log: { enable: values.resolve_log_enable },
    };
    dnsMutation.save({ module: "dns", change: value }, () => setEditor(null));
  };

  const saveRetention = (values: RetentionFormValues) => {
    const referenceSizeBytes = values.reference_size_bytes;
    // 同 saveDns：undefined 已由 required 规则拦下，这里只做类型收窄。
    if (referenceSizeBytes === undefined) return;
    const value: Statistics = { retention: { ...values, reference_size_bytes: referenceSizeBytes } };
    statisticsMutation.save({ module: "statistics", change: value }, () => { setEditor(null); void retentionQuery.refetch(); });
  };

  const loading = dnsQuery.isLoading || statisticsQuery.isLoading;
  const error = dnsQuery.error ?? statisticsQuery.error;
  const detailBytes = retentionQuery.data ? Number(retentionQuery.data.detail_bytes) : null;
  const refBytes = statistics?.retention?.reference_size_bytes ?? 1_073_741_824;
  const ratio = detailBytes !== null && refBytes > 0 ? Math.min(100, Math.round((detailBytes / refBytes) * 1000) / 10) : null;

  return (
    <PageFrame title="DNS 配置">
      <PageState loading={loading} error={error} hasData={!!dns && !!statistics} onRetry={() => { void dnsQuery.refetch(); void statisticsQuery.refetch(); void state.refetch(); }} />
      <PageState error={retentionQuery.error} hasData={!!retentionQuery.data} onRetry={() => void retentionQuery.refetch()} />
      {dns && statistics && dnsQuery.data && statisticsQuery.data ? (
        <div className="fx-card-grid">
          <section className="fx-card">
            <div className="fx-card-head">
              <h3>缓存与解析</h3>
              <Button size="small" icon={<Pencil size={14} />} onClick={() => setEditor("dns")}>编辑 DNS</Button>
            </div>
            <div className="fx-kv-row"><span className="fx-kv-k">缓存</span><span className="fx-kv-v"><Tag color={dns.cache?.enabled ? "green" : "default"}>{dns.cache?.enabled ? "启用" : "禁用"}</Tag></span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">内存上限</span><span className="fx-kv-v fx-mono">{dns.cache ? formatBytes(dns.cache.memory.max_size_bytes) : "默认"}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">乐观缓存</span><span className="fx-kv-v"><Tag color={dns.cache?.optimistic?.enabled ? "cyan" : "default"}>{dns.cache?.optimistic?.enabled ? "启用" : "禁用"}</Tag></span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">快照</span><span className="fx-kv-v fx-mono">{dns.cache?.persistence?.enabled ? dns.cache.persistence.path : "禁用"}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">全局 TTL</span><span className="fx-kv-v fx-mono">{dns.ttl_override ? (dns.ttl_override.enabled === false ? "禁用" : `${dns.ttl_override.min ? formatDurationText(dns.ttl_override.min) : "0s"} ~ ${dns.ttl_override.max ? formatDurationText(dns.ttl_override.max) : "不限"}`) : "默认"}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">全局 ECS</span><span className="fx-kv-v">{dns.edns_client_subnet?.mode ?? "disabled"}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">详情记录</span><span className="fx-kv-v"><Tag color={dns.resolve_log?.enable ? "green" : "default"}>{dns.resolve_log?.enable ? "启用" : "禁用"}</Tag></span></div>
          </section>

          <section className="fx-card">
            <div className="fx-card-head">
              <h3>数据保留</h3>
              <Space size={8}>
                {retentionQuery.data ? <Tag>详情 {formatBytes(retentionQuery.data.detail_bytes)}</Tag> : null}
                <Button size="small" icon={<Pencil size={14} />} onClick={() => setEditor("retention")}>编辑保留策略</Button>
              </Space>
            </div>
            <div className="fx-kv-row"><span className="fx-kv-k">R<InfoTip text="基础保留天数" /></span><span className="fx-kv-v fx-mono">{statistics.retention?.days ?? 7} 天</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">G<InfoTip text="超过参考容量时的宽限天数" /></span><span className="fx-kv-v fx-mono">{statistics.retention?.grace_days ?? 3} 天</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">T<InfoTip text="触发空间回收的参考容量上限" /></span><span className="fx-kv-v fx-mono">{formatBytes(refBytes)}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">已发布截止</span><span className="fx-kv-v fx-mono">{retentionQuery.data?.cutoff_utc_date ?? "尚未发布"}</span></div>
            {ratio !== null ? (
              <div className="fx-kv-row fx-kv-stack">
                <div className="fx-kv-stack-head">
                  <span className="fx-kv-k">参考容量占比</span>
                  <span className="fx-kv-v fx-mono">{ratio}%</span>
                </div>
                <div className="fx-bar-track">
                  <div className="fx-bar-fill" style={{ width: `${ratio}%`, background: ratio > 85 ? "var(--fx-amber)" : "var(--fx-accent)" }} />
                </div>
              </div>
            ) : null}
          </section>
        </div>
      ) : null}

      <ConfigFormDrawer
        open={editor === "dns"}
        title="编辑 DNS 配置"
        layout="wide"
        dirty={dirty}
        busy={dnsMutation.isPending}
        error={dnsMutation.error}
        form={dnsForm}
        module="dns"
        fieldAliases={dnsFieldAliases}
        configDigest={state.data?.config_digest}
        moduleDigest={dnsQuery.data?.state.config_digest}
        onCancel={() => setEditor(null)}
        onSubmit={() => dnsForm.submit()}
      >
        <Form form={dnsForm} layout="vertical" requiredMark="optional" onValuesChange={() => setDirty(true)} onFinish={saveDns}>
          <div className="fx-form-group">
            <div className="fx-form-group-head">内存缓存</div>
            <div className="fx-form-grid-2">
              <Form.Item name="cache_enabled" label="启用缓存" valuePropName="checked"><Switch /></Form.Item>
              <Form.Item name="cache_size_bytes" label="内存上限" rules={[{ required: true }]}><ByteSizeInput label="内存上限" /></Form.Item>
            </div>
            <Space className="paired-fields" align="start">
              <Form.Item name="failure_ttl" label="失败 TTL" rules={durationRequiredRules}><DurationInput label="失败 TTL" /></Form.Item>
              <Form.Item name="negative_ttl_max" label={<>负缓存 TTL 上限<InfoTip text="非空 Answer 的 NXDOMAIN 缓存寿命与返回给客户端的 TTL 上限（REFUSED 与空 Answer 固定缓存 10s，不受此项影响）" /></>} rules={durationRequiredRules}><DurationInput label="负缓存 TTL 上限" /></Form.Item>
            </Space>
          </div>
          <div className="fx-form-group">
            <div className="fx-form-group-head">乐观缓存与持久化快照</div>
            <Form.Item name="optimistic_enabled" label="乐观缓存" valuePropName="checked"><Switch /></Form.Item>
            <Space className="paired-fields" align="start">
              <Form.Item name="optimistic_answer_ttl" label="回答 TTL" rules={durationRequiredRules}><DurationInput label="回答 TTL" /></Form.Item>
              <Form.Item name="optimistic_max_age" label="最大陈旧时间" rules={durationRequiredRules}><DurationInput label="最大陈旧时间" /></Form.Item>
            </Space>
            <Form.Item name="optimistic_negative_max_age" label={<>空应答最大陈旧时间<InfoTip text="NODATA、REFUSED、空响应及 NXDOMAIN 过期后仍可乐观返回的最长时间；0 表示过期即回源，超过最大陈旧时间时按其截断" /></>} rules={durationNonNegativeRequiredRules}><DurationInput label="空应答最大陈旧时间" /></Form.Item>
            <Form.Item name="snapshot_enabled" label="缓存快照" valuePropName="checked"><Switch /></Form.Item>
            <div className="fx-form-grid-2">
              <Form.Item name="snapshot_path" label="快照路径" rules={[{ required: true }]}><Input /></Form.Item>
              <Form.Item name="snapshot_interval" label="快照周期" rules={durationRequiredRules}><DurationInput label="快照周期" /></Form.Item>
            </div>
          </div>
          <div className="fx-form-group">
            <div className="fx-form-group-head">全局覆盖与详情记录</div>
            <Form.Item name="ttl_mode" label="TTL 覆盖"><Select options={[{ label: "使用默认", value: "inherit" }, { label: "启用", value: "enabled" }, { label: "禁用", value: "disabled" }]} /></Form.Item>
            {ttlMode === "enabled" ? (
              <Space className="paired-fields" align="start">
                <Form.Item name="ttl_min" label="最小 TTL" rules={durationOptionalRules}><DurationInput label="最小 TTL" /></Form.Item>
                <Form.Item name="ttl_max" label="最大 TTL" rules={durationOptionalRules}><DurationInput label="最大 TTL" /></Form.Item>
              </Space>
            ) : null}
            <Form.Item name="ecs_mode" label="ECS"><Select options={[{ label: "禁用", value: "disabled" }, { label: "客户端地址", value: "client" }, { label: "自定义", value: "custom" }, { label: "请求 ECS 优先，自定义兜底", value: "client_or_custom" }]} /></Form.Item>
            {ecsMode === "custom" || ecsMode === "client_or_custom" ? <Form.Item name="ecs_custom_ip" label="自定义 ECS" rules={[{ required: true }]}><Input /></Form.Item> : null}
            <Form.Item name="resolve_log_enable" label="记录解析详情" valuePropName="checked"><Switch /></Form.Item>
          </div>
        </Form>
      </ConfigFormDrawer>

      <ConfigFormDrawer
        open={editor === "retention"}
        title="编辑数据保留"
        dirty={dirty}
        busy={statisticsMutation.isPending}
        error={statisticsMutation.error}
        form={retentionForm}
        module="statistics"
        fieldAliases={retentionFieldAliases}
        configDigest={state.data?.config_digest}
        moduleDigest={statisticsQuery.data?.state.config_digest}
        onCancel={() => setEditor(null)}
        onSubmit={() => retentionForm.submit()}
      >
        <Form form={retentionForm} layout="vertical" requiredMark="optional" onValuesChange={() => setDirty(true)} onFinish={saveRetention}>
          <Form.Item name="days" label="R：基础保留天数" rules={[{ required: true }]}><InputNumber min={1} max={3650} style={{ width: "100%" }} /></Form.Item>
          <Form.Item name="grace_days" label="G：宽限天数" rules={[{ required: true }]}><InputNumber min={0} max={3649} style={{ width: "100%" }} /></Form.Item>
          <Form.Item name="reference_size_bytes" label={<>T：参考大小<InfoTip text="保存仅更新策略，不立即清理历史数据" /></>} rules={[{ required: true }]}><ByteSizeInput label="T：参考大小" /></Form.Item>
        </Form>
      </ConfigFormDrawer>
    </PageFrame>
  );
}
