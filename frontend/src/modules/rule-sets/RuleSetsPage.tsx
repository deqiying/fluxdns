import { useEffect, useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { App, Button, Form, Input, Segmented, Select, Space, Switch, Table, Tag, Tooltip, Typography, type TableColumnsType } from "antd";
import { Pencil, Plus, RefreshCw, Search, Trash2 } from "lucide-react";
import type { components } from "@/shared/api/generated-v2";
import {
  fetchResourceRefreshLogs,
  refreshResources,
  resourceRefreshLogsKey,
  type ResourceRefreshLogEntry,
} from "@/shared/api/diagnostics";
import { ApiError, getSafeErrorMessage } from "@/shared/api/errors";
import { ConfigFormDrawer } from "@/shared/components/ConfigFormDrawer";
import { DurationInput, durationRequiredRules } from "@/shared/components/DurationInput";
import { PageFrame } from "@/shared/components/PageFrame";
import { PageState } from "@/shared/components/PageState";
import { SafeDeleteModal } from "@/shared/components/SafeDeleteModal";
import { formatDurationText, normalizeDuration } from "@/shared/config/form-values";
import { useConfigSave, useConfigModule, useConfigState } from "@/shared/config/hooks";
import { configKeys } from "@/shared/config/query-keys";
import { extractResourceFilename } from "@/shared/config/resource-location";
import { formatEpochMillis } from "@/shared/formatters";
import { useServerTimeZone } from "@/shared/time/TimeZoneContext";

type Schemas = components["schemas"];
type RuleSet = Schemas["RuleSet"];
type RuleSetRuntime = Extract<Schemas["ModuleRuntime"], { condition: unknown }>;

interface RuleSetFormValues {
  name: string;
  type: "const" | "file" | "remote";
  format: "json" | "clash" | "dat";
  content?: string;
  path?: string;
  url?: string;
  proxy?: string;
  auto_update?: boolean;
  update_interval?: string;
}

const ruleSetFieldAliases = { rule: "content" };

const conditionMeta: Record<RuleSetRuntime["condition"], { label: string; color: string }> = {
  ready: { label: "就绪", color: "success" },
  stale: { label: "陈旧", color: "warning" },
  failed: { label: "失败", color: "error" },
  unavailable: { label: "不可用", color: "default" },
};

const triggerLabels: Record<ResourceRefreshLogEntry["trigger"], string> = {
  scheduled: "定时",
  manual: "手动",
  startup: "启动",
};

const logStatusMeta: Record<ResourceRefreshLogEntry["status"], { label: string; color: string }> = {
  succeeded: { label: "成功", color: "success" },
  not_modified: { label: "无变更", color: "default" },
  failed: { label: "失败", color: "error" },
  fallback: { label: "回退缓存", color: "warning" },
};

function shortClock(ms: number | null | undefined, timeZone: string): string {
  if (ms === null || ms === undefined) return "";
  const formatted = formatEpochMillis(ms, timeZone);
  return formatted.slice(11, 16);
}

function shortDateTime(ms: number, timeZone: string): string {
  const formatted = formatEpochMillis(ms, timeZone);
  return formatted.slice(5, 19);
}

export function RuleSetsPage() {
  const { message } = App.useApp();
  const { timeZone } = useServerTimeZone();
  const queryClient = useQueryClient();
  const query = useConfigModule("rule_set");
  const proxies = useConfigModule("outbound");
  const mutation = useConfigSave();
  const state = useConfigState();
  const [form] = Form.useForm<RuleSetFormValues>();
  const sourceType = Form.useWatch("type", form);
  const [editing, setEditing] = useState<RuleSet | "create" | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [dirty, setDirty] = useState(false);
  const [search, setSearch] = useState("");
  const [refreshingNames, setRefreshingNames] = useState<Set<string>>(() => new Set());
  const [logNameFilter, setLogNameFilter] = useState<string | undefined>(undefined);
  const [logStatusFilter, setLogStatusFilter] = useState<"all" | "failed">("all");

  const items = useMemo(
    () => query.data?.values.flatMap((item) => (item.module === "rule_set" ? [item.value] : [])) ?? [],
    [query.data],
  );
  const inboundRefs = query.data?.inbound_references ?? [];
  const proxyOptions = proxies.data?.values.flatMap((item) =>
    item.module === "outbound" ? [{ label: item.value.name, value: item.value.name }] : [],
  ) ?? [];
  const visible = items.filter((item) =>
    `${item.name} ${sourceLabel(item)}`.toLocaleLowerCase().includes(search.trim().toLocaleLowerCase()),
  );

  const logsParams = {
    module: "rule_set" as const,
    name: logNameFilter,
    status: logStatusFilter,
    limit: 50,
  };
  const logsQuery = useQuery({
    queryKey: resourceRefreshLogsKey(logsParams),
    queryFn: ({ signal }) => fetchResourceRefreshLogs(logsParams, signal),
    enabled: !!query.data,
  });

  const refreshMutation = useMutation({
    mutationFn: (name?: string) => refreshResources({ module: "rule_set", ...(name ? { name } : {}) }),
    onMutate: (name) => {
      const targets = name ? [name] : items.filter((i) => i.type !== "const").map((i) => i.name);
      setRefreshingNames((prev) => {
        const next = new Set(prev);
        targets.forEach((n) => next.add(n));
        return next;
      });
    },
    onSuccess: (result) => {
      void queryClient.invalidateQueries({ queryKey: configKeys.moduleRoot("rule_set") });
      void queryClient.invalidateQueries({ queryKey: ["api", "v2", "resources", "refresh-logs"] });
      const failed = result.items.filter((i) => !i.refreshed);
      if (failed.length === 0) void message.success(`已刷新 ${result.items.length} 个规则集`);
      else void message.warning(`刷新完成：${result.items.length - failed.length} 成功，${failed.length} 失败`);
    },
    onError: (error) => {
      void message.error(getSafeErrorMessage(error));
    },
    onSettled: (_data, _error, name) => {
      const targets = name ? [name] : items.filter((i) => i.type !== "const").map((i) => i.name);
      setRefreshingNames((prev) => {
        const next = new Set(prev);
        targets.forEach((n) => next.delete(n));
        return next;
      });
    },
  });

  useEffect(() => {
    if (!editing) return;
    mutation.reset();
    setDirty(false);
    form.resetFields();
    if (editing === "create") {
      form.setFieldsValue({ name: "", type: "const", format: "json", content: "", auto_update: false });
    } else if (editing.type === "const") {
      form.setFieldsValue({ name: editing.name, type: "const", format: editing.format, content: editing.rule });
    } else if (editing.type === "file") {
      form.setFieldsValue({
        name: editing.name,
        type: "file",
        format: editing.format,
        path: editing.path,
        auto_update: editing.auto_update,
        update_interval: normalizeDuration(editing.update_interval),
      });
    } else {
      form.setFieldsValue({
        name: editing.name,
        type: "remote",
        format: editing.format,
        url: editing.url,
        proxy: editing.proxy,
        auto_update: editing.auto_update,
        update_interval: normalizeDuration(editing.update_interval),
      });
    }
  }, [editing, form]);

  const columns: TableColumnsType<RuleSet> = [
    {
      title: "名称",
      dataIndex: "name",
      width: 170,
      render: (value: string, item) => (
        <div>
          <Typography.Text strong>{value}</Typography.Text>
          {item.type === "remote" && item.proxy ? (
            <div>
              <Typography.Text type="secondary" className="fx-mono" style={{ fontSize: 11 }}>
                via {item.proxy}
              </Typography.Text>
            </div>
          ) : null}
        </div>
      ),
    },
    {
      title: "来源",
      width: 82,
      render: (_, item) => <Tag color={item.type === "remote" ? "blue" : undefined}>{sourceTypeLabel(item.type)}</Tag>,
    },
    {
      title: "格式",
      dataIndex: "format",
      width: 72,
      render: (value: string) => <Tag className="fx-mono">{value.toUpperCase()}</Tag>,
    },
    {
      title: "位置",
      width: 184,
      render: (_, item) => {
        if (item.type === "const") {
          const lines = item.rule.split(/\r?\n/).filter(Boolean).length;
          return <Typography.Text type="secondary">内联 · {lines} 行</Typography.Text>;
        }
        const full = item.type === "file" ? item.path : item.url;
        const shortName = extractResourceFilename(full, item.type);
        return (
          <Tooltip title={full}>
            <span className="fx-loc-file fx-mono">{shortName}</span>
          </Tooltip>
        );
      },
    },
    {
      title: "周期",
      width: 88,
      render: (_, item) =>
        item.type !== "const" && item.auto_update
          ? (item.update_interval ? formatDurationText(item.update_interval) : "默认")
          : "手动",
    },
    {
      title: "最近刷新",
      width: 176,
      render: (_, item) => {
        if (item.type === "const") return <Typography.Text type="secondary">—</Typography.Text>;
        if (refreshingNames.has(item.name)) {
          return <Tag color="processing">刷新中</Tag>;
        }
        const runtime = query.data?.runtime.find(
          (value): value is RuleSetRuntime => value.module === "rule_set" && value.name === item.name,
        );
        if (!runtime) return <Typography.Text type="secondary">—</Typography.Text>;

        const status = runtime.last_refresh_status;
        const atMs = runtime.last_refresh_at_ms ?? runtime.last_updated_at_ms;
        const failures = runtime.consecutive_failures ?? 0;
        const diag = runtime.last_refresh_diagnostic;
        const nextText = runtime.next_update_at_ms
          ? `下次计划：${formatEpochMillis(runtime.next_update_at_ms, timeZone)}`
          : undefined;
        const fullAt = atMs ? `最近刷新：${formatEpochMillis(atMs, timeZone)}` : undefined;

        if (status === "failed") {
          const tip = [
            diag ? `${diag.message}（${diag.code}）` : "最近一次刷新失败。",
            fullAt,
            runtime.condition === "ready" || runtime.condition === "stale" ? "当前沿用上次可用缓存" : undefined,
          ].filter(Boolean).join("\n");
          return (
            <Tooltip title={<span style={{ whiteSpace: "pre-line" }}>{tip}</span>}>
              <span className="fx-refresh-inline">
                <Tag color="error">失败{failures > 1 ? ` ×${failures}` : ""}</Tag>
                {atMs ? <span className="fx-refresh-time fx-mono">{shortClock(atMs, timeZone)}</span> : null}
              </span>
            </Tooltip>
          );
        }
        if (status === "fallback") {
          const tip = [diag ? `${diag.message}（${diag.code}）` : "启动时回退本地缓存", fullAt].filter(Boolean).join("\n");
          return (
            <Tooltip title={<span style={{ whiteSpace: "pre-line" }}>{tip}</span>}>
              <span className="fx-refresh-inline">
                <Tag color="warning">回退缓存</Tag>
                {atMs ? <span className="fx-refresh-time fx-mono">{shortClock(atMs, timeZone)}</span> : null}
              </span>
            </Tooltip>
          );
        }
        if (status === "succeeded" || status === "not_modified") {
          const tip = [fullAt, nextText].filter(Boolean).join("\n");
          return (
            <Tooltip title={tip ? <span style={{ whiteSpace: "pre-line" }}>{tip}</span> : undefined}>
              <span className="fx-refresh-inline">
                <Tag color={status === "succeeded" ? "success" : "default"}>
                  {status === "succeeded" ? "成功" : "无变更"}
                </Tag>
                {atMs ? <span className="fx-refresh-time fx-mono">{shortClock(atMs, timeZone)}</span> : null}
              </span>
            </Tooltip>
          );
        }
        return <Typography.Text type="secondary">未刷新</Typography.Text>;
      },
    },
    {
      title: "加载范围",
      width: 108,
      render: (_, item) => {
        const runtime = query.data?.runtime.find(
          (value): value is RuleSetRuntime => value.module === "rule_set" && value.name === item.name,
        );
        if (!runtime?.load_coverage) return <Typography.Text type="secondary">—</Typography.Text>;
        const loaded = runtime.loaded_rules ?? 0;
        const ignored = runtime.ignored_rules ?? 0;
        if (runtime.load_coverage === "partial") {
          return (
            <Tooltip title={`已加载 ${loaded.toLocaleString("zh-CN")} 条规则，忽略 ${ignored.toLocaleString("zh-CN")} 项不支持的规则或字段`}>
              <Tag color="warning">忽略部分</Tag>
            </Tooltip>
          );
        }
        return (
          <Tooltip title={`已全量加载 ${loaded.toLocaleString("zh-CN")} 条规则`}>
            <Tag color="green">全量</Tag>
          </Tooltip>
        );
      },
    },
    {
      title: "状态",
      width: 84,
      render: (_, item) => {
        const runtime = query.data?.runtime.find(
          (value): value is RuleSetRuntime => value.module === "rule_set" && value.name === item.name,
        );
        if (!runtime) return <Tag>未知</Tag>;
        const meta = conditionMeta[runtime.condition];
        const errTip = runtime.error
          ? `${getSafeErrorMessage(
              new ApiError({ code: runtime.error, message: "", kind: "http" }),
              runtime.condition === "stale" ? "资源刷新失败，继续使用上次可用内容。" : "资源加载失败。",
            )}（${runtime.error}）`
          : undefined;
        return (
          <Tooltip title={errTip}>
            <Tag color={meta.color}>{meta.label}</Tag>
          </Tooltip>
        );
      },
    },
    {
      title: "引用",
      width: 62,
      render: (_, item) => {
        const count = inboundRefs.filter((ref) => ref.to_name === item.name).length;
        return <Tag color={count > 0 ? "blue" : undefined}>{count}</Tag>;
      },
    },
    {
      title: "操作",
      width: 118,
      align: "center",
      render: (_, item) => (
        <span className="fx-table-actions">
          {item.type !== "const" ? (
            <Tooltip title="立即刷新">
              <Button
                type="text"
                aria-label={`刷新规则集 ${item.name}`}
                loading={refreshingNames.has(item.name)}
                icon={<RefreshCw size={15} />}
                onClick={() => refreshMutation.mutate(item.name)}
              />
            </Tooltip>
          ) : null}
          <Tooltip title="编辑规则集">
            <Button type="text" aria-label={`编辑规则集 ${item.name}`} icon={<Pencil size={16} />} onClick={() => setEditing(item)} />
          </Tooltip>
          <Tooltip title="删除规则集">
            <Button type="text" danger aria-label={`删除规则集 ${item.name}`} icon={<Trash2 size={16} />} onClick={() => setDeleting(item.name)} />
          </Tooltip>
        </span>
      ),
    },
  ];

  const logColumns: TableColumnsType<ResourceRefreshLogEntry> = [
    {
      title: "时间",
      dataIndex: "occurred_at_ms",
      width: 146,
      render: (ms: number) => (
        <Tooltip title={formatEpochMillis(ms, timeZone)}>
          <span className="fx-mono">{shortDateTime(ms, timeZone)}</span>
        </Tooltip>
      ),
    },
    {
      title: "规则集",
      dataIndex: "name",
      width: 150,
      render: (name: string) => <Typography.Text strong>{name}</Typography.Text>,
    },
    {
      title: "触发",
      dataIndex: "trigger",
      width: 78,
      render: (trigger: ResourceRefreshLogEntry["trigger"]) => <Tag>{triggerLabels[trigger]}</Tag>,
    },
    {
      title: "结果",
      dataIndex: "status",
      width: 96,
      render: (status: ResourceRefreshLogEntry["status"]) => (
        <Tag color={logStatusMeta[status].color}>{logStatusMeta[status].label}</Tag>
      ),
    },
    {
      title: "耗时",
      dataIndex: "duration_ms",
      width: 88,
      align: "right",
      render: (ms: number) => <span className="fx-mono">{ms} ms</span>,
    },
    {
      title: "详情",
      ellipsis: true,
      render: (_, entry) => {
        if (entry.diagnostic) {
          return (
            <Tooltip title={entry.diagnostic.code}>
              <Typography.Text type={entry.status === "failed" ? "danger" : "warning"}>
                {entry.diagnostic.message}
              </Typography.Text>
            </Tooltip>
          );
        }
        if (entry.status === "not_modified") {
          return <Typography.Text type="secondary">内容未变更</Typography.Text>;
        }
        if (entry.item_count !== null) {
          return <span className="fx-mono">{entry.item_count.toLocaleString("zh-CN")} 条规则</span>;
        }
        return <Typography.Text type="secondary">已就绪</Typography.Text>;
      },
    },
  ];

  const submit = (values: RuleSetFormValues) => {
    if (!editing) return;
    const update = values.auto_update ?? false;
    const updateFields = update && values.update_interval
      ? { auto_update: true, update_interval: values.update_interval }
      : { auto_update: update };
    const value: RuleSet = values.type === "const"
      ? { name: values.name, type: "const", format: values.format, rule: values.content ?? "" }
      : values.type === "file"
        ? { name: values.name, type: "file", format: values.format, path: values.path ?? "", ...updateFields }
        : {
            name: values.name,
            type: "remote",
            format: values.format,
            url: values.url ?? "",
            ...(values.proxy ? { proxy: values.proxy } : {}),
            ...updateFields,
          };
    const change: Schemas["ConfigChange"] = editing === "create"
      ? { module: "rule_set", change: { action: "create", value } }
      : { module: "rule_set", change: { action: "update", original_name: editing.name, value } };
    mutation.save(change, () => setEditing(null));
  };

  const refreshableRuleNames = items
    .filter((i) => i.type !== "const")
    .map((i) => ({ label: i.name, value: i.name }));

  return (
    <PageFrame
      title="规则集"
      actions={
        <Space size={8}>
          <Button
            icon={<RefreshCw size={14} />}
            loading={refreshMutation.isPending}
            disabled={!query.data}
            onClick={() => refreshMutation.mutate(undefined)}
          >
            全部刷新
          </Button>
          <Button type="primary" icon={<Plus size={16} />} disabled={!query.data} onClick={() => setEditing("create")}>
            添加规则集
          </Button>
        </Space>
      }
    >
      <PageState loading={query.isLoading} error={query.error} hasData={!!query.data} onRetry={() => void query.refetch()} />
      <PageState error={proxies.error} hasData={!!proxies.data} onRetry={() => void proxies.refetch()} />
      {query.data ? (
        <>
          <div className="config-module-content">
            <div className="config-table-toolbar">
              <Input
                allowClear
                value={search}
                prefix={<Search size={16} />}
                placeholder="搜索规则集名称或位置"
                onChange={(event) => setSearch(event.target.value)}
              />
            </div>
            <Table
              rowKey="name"
              columns={columns}
              dataSource={visible}
              pagination={{ pageSize: 20, hideOnSinglePage: true }}
              scroll={{ x: 1020 }}
              locale={{ emptyText: search ? "没有匹配的规则集" : "尚未配置规则集" }}
            />
          </div>

          <section className="fx-card fx-refresh-logs-card" aria-labelledby="rule-set-refresh-logs-title">
            <div className="fx-card-head">
              <Space size={8} wrap>
                <h3 id="rule-set-refresh-logs-title">刷新记录</h3>
                {logsQuery.data ? (
                  <>
                    <Tag color="success" className="fx-mono">成功 {logsQuery.data.total_succeeded}</Tag>
                    <Tag color={logsQuery.data.total_failed > 0 ? "error" : "default"} className="fx-mono">
                      异常 {logsQuery.data.total_failed}
                    </Tag>
                  </>
                ) : null}
              </Space>
              <div className="fx-refresh-logs-controls">
                <Select
                  id="rule-set-log-filter"
                  allowClear
                  size="small"
                  style={{ width: 156 }}
                  placeholder="全部规则集"
                  value={logNameFilter}
                  options={refreshableRuleNames}
                  onChange={(value) => setLogNameFilter(value)}
                />
                <Segmented
                  size="small"
                  value={logStatusFilter}
                  options={[
                    { label: "全部", value: "all" },
                    { label: "仅失败", value: "failed" },
                  ]}
                  onChange={(value) => setLogStatusFilter(value as "all" | "failed")}
                />
                <Button
                  size="small"
                  aria-label="刷新记录列表"
                  icon={<RefreshCw size={13} />}
                  loading={logsQuery.isFetching && !logsQuery.isLoading}
                  onClick={() => void logsQuery.refetch()}
                />
              </div>
            </div>
            <Table
              rowKey="id"
              size="small"
              loading={logsQuery.isLoading}
              columns={logColumns}
              dataSource={logsQuery.data?.items ?? []}
              pagination={{ pageSize: 10, hideOnSinglePage: true }}
              scroll={{ x: 760 }}
              locale={{ emptyText: logsQuery.isError ? getSafeErrorMessage(logsQuery.error) : "暂无刷新记录" }}
            />
          </section>
        </>
      ) : null}
      <ConfigFormDrawer
        open={editing !== null}
        title={editing === "create" ? "添加规则集" : "编辑规则集"}
        onDelete={editing && editing !== "create" ? () => setDeleting(editing.name) : undefined}
        dirty={dirty}
        busy={mutation.isPending}
        error={mutation.error}
        form={form}
        module="rule_set"
        fieldAliases={ruleSetFieldAliases}
        configDigest={state.data?.config_digest}
        moduleDigest={query.data?.state.config_digest}
        onCancel={() => setEditing(null)}
        onSubmit={() => form.submit()}
      >
        <Form form={form} layout="vertical" requiredMark="optional" onValuesChange={() => setDirty(true)} onFinish={submit}>
          <Form.Item name="name" label="名称" rules={[{ required: true }, { max: 128 }]}><Input autoComplete="off" /></Form.Item>
          <div className="fx-form-grid-2">
            <Form.Item name="type" label="来源" rules={[{ required: true }]}>
              <Segmented block options={[{ label: "内联", value: "const" }, { label: "本地文件", value: "file" }, { label: "远程 URL", value: "remote" }]} />
            </Form.Item>
            <Form.Item name="format" label="格式" rules={[{ required: true }]}>
              <Select options={[{ label: "JSON", value: "json" }, { label: "Clash 行格式", value: "clash" }, { label: "DAT 二进制", value: "dat" }]} />
            </Form.Item>
          </div>
          {sourceType === "const" ? (
            <Form.Item name="content" label="内联规则" rules={[{ required: true }, { max: 262144 }]}>
              <Input.TextArea autoSize={{ minRows: 8, maxRows: 18 }} />
            </Form.Item>
          ) : (
            <>
              {sourceType === "remote" ? (
                <>
                  <Form.Item name="url" label="远程 URL" rules={[{ required: true }, { type: "url" }, { max: 4096 }]}>
                    <Input autoComplete="off" />
                  </Form.Item>
                  <Form.Item name="proxy" label="下载代理">
                    <Select allowClear options={proxyOptions} placeholder="直连" />
                  </Form.Item>
                </>
              ) : (
                <Form.Item name="path" label="文件路径" rules={[{ required: true }, { max: 4096 }]}>
                  <Input autoComplete="off" />
                </Form.Item>
              )}
              <Form.Item name="auto_update" label="自动更新" valuePropName="checked"><Switch /></Form.Item>
              <Form.Item noStyle shouldUpdate={(previous, current) => previous.auto_update !== current.auto_update}>
                {({ getFieldValue }) =>
                  getFieldValue("auto_update") ? (
                    <Form.Item name="update_interval" label="更新周期" rules={durationRequiredRules}>
                      <DurationInput label="更新周期" />
                    </Form.Item>
                  ) : null}
              </Form.Item>
            </>
          )}
        </Form>
      </ConfigFormDrawer>
      <SafeDeleteModal
        open={deleting !== null}
        module="rule_set"
        itemName={deleting}
        inboundReferences={inboundRefs}
        onClose={() => setDeleting(null)}
        onDeleted={() => { if (editing && editing !== "create" && editing.name === deleting) setEditing(null); }}
      />
    </PageFrame>
  );
}

function sourceTypeLabel(type: RuleSet["type"]): string {
  return type === "const" ? "内联" : type === "file" ? "文件" : "远程";
}

function sourceLabel(value: RuleSet): string {
  if (value.type === "const") return "内联内容";
  return value.type === "file" ? value.path : value.url;
}
