import { useEffect, useMemo, useState } from "react";
import { Button, Form, Input, Select, Space, Table, Tag, Tooltip, Typography, type TableColumnsType } from "antd";
import { ArrowDown, ArrowUp, ChevronDown, ChevronRight, Pencil, Play, Plus, Search, Trash2 } from "lucide-react";
import type { components } from "@/shared/api/generated-v2";
import { ApiError, type ApiFieldError } from "@/shared/api/errors";
import { ConfigFormDrawer } from "@/shared/components/ConfigFormDrawer";
import { DurationInput, durationOptionalRules, durationRequiredRules } from "@/shared/components/DurationInput";
import { InfoTip } from "@/shared/components/InfoTip";
import { PageFrame } from "@/shared/components/PageFrame";
import { PageState } from "@/shared/components/PageState";
import { SafeDeleteModal } from "@/shared/components/SafeDeleteModal";
import { RouteSimulateModal } from "@/shared/components/DiagnosticModals";
import { useConfigSave, useConfigModule, useConfigState } from "@/shared/config/hooks";
import { ecsSummary, strategyFieldErrors, strategyFromForm, strategyToForm, type RuleFormValue, type Strategy, type StrategyFormValues } from "./strategy-form";
import "./strategies.css";

type Schemas = components["schemas"];

const ecsOptions = [
  { label: "继承", value: "inherit" },
  { label: "禁用", value: "disabled" },
  { label: "客户端地址", value: "client" },
  { label: "自定义", value: "custom" },
  { label: "请求 ECS 优先，自定义兜底", value: "client_or_custom" },
];

const strategyFieldPath = (field: ApiFieldError) => {
  const name = strategyFieldErrors([field])[0]?.name;
  return Array.isArray(name) ? name : undefined;
};

export function StrategiesPage() {
  const query = useConfigModule("strategy");
  const upstreams = useConfigModule("upstreams");
  const hosts = useConfigModule("hosts");
  const mutation = useConfigSave();
  const state = useConfigState();
  const [form] = Form.useForm<StrategyFormValues>();
  const [editing, setEditing] = useState<Strategy | "create" | null>(null);
  const [drawerTab, setDrawerTab] = useState<"edit" | "refs">("edit");
  const [deleting, setDeleting] = useState<string | null>(null);
  const [simulateOpen, setSimulateOpen] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [search, setSearch] = useState("");
  const [revealErrors, setRevealErrors] = useState(0);
  const ttlMode = Form.useWatch("ttl_mode", form);
  const cacheMode = Form.useWatch("cache_mode", form);
  const optimisticMode = Form.useWatch("cache_optimistic_mode", form);
  const ecsMode = Form.useWatch("ecs_mode", form);
  const items = useMemo(() => query.data?.values.flatMap((item) => item.module === "strategy" ? [item.value] : []) ?? [], [query.data]);
  const inboundRefs = query.data?.inbound_references ?? [];
  const visible = items.filter((item) => item.name.toLocaleLowerCase().includes(search.trim().toLocaleLowerCase()));
  const upstreamOptions = upstreams.data?.values.flatMap((item) => item.module === "upstreams" ? [{ label: item.value.name, value: item.value.name }] : []) ?? [];
  const hostsOptions = hosts.data?.values.flatMap((item) => item.module === "hosts" ? [{ label: item.value.name, value: item.value.name }] : []) ?? [];
  const editingRefs = editing && editing !== "create"
    ? inboundRefs.filter((ref) => ref.to_name === editing.name)
    : [];

  useEffect(() => {
    if (!editing) return;
    setDrawerTab("edit");
    setRevealErrors(0);
    mutation.reset();
    setDirty(false);
    form.resetFields();
    form.setFieldsValue(strategyToForm(editing === "create" ? undefined : editing));
  }, [editing, form]);

  useEffect(() => {
    if (mutation.error instanceof ApiError && mutation.error.fieldErrors.some(strategyFieldPath)) {
      setDrawerTab("edit");
      setRevealErrors((value) => value + 1);
    }
  }, [mutation.error]);

  const columns: TableColumnsType<Strategy> = [
    { title: "名称", dataIndex: "name", width: 200, render: (value: string) => <Typography.Text strong>{value}</Typography.Text> },
    { title: "默认上游", dataIndex: "default_upstream", width: 180, render: (value: string) => <Typography.Text code>{value}</Typography.Text> },
    { title: "有序规则", width: 100, render: (_, item) => <Tag>{item.rules.length} 条</Tag> },
    { title: "ECS", width: 150, render: (_, item) => <Typography.Text type="secondary">{ecsSummary(item.edns_client_subnet)}</Typography.Text> },
    { title: "缓存", width: 92, render: (_, item) => <Tag color={item.cache ? (item.cache.enabled ? "green" : "default") : undefined}>{item.cache ? (item.cache.enabled ? "启用" : "禁用") : "继承"}</Tag> },
    { title: "TTL", width: 92, render: (_, item) => <Tag color={item.ttl_override?.enabled ? "blue" : undefined}>{item.ttl_override ? (item.ttl_override.enabled === false ? "禁用" : "覆盖") : "继承"}</Tag> },
    {
      title: "引用",
      width: 78,
      render: (_, item) => {
        const count = inboundRefs.filter((ref) => ref.to_name === item.name).length;
        return <Tag color={count > 0 ? "blue" : undefined}>{count}</Tag>;
      },
    },
    {
      title: "操作",
      width: 112,
      align: "center",
      render: (_, item) => (
        <span className="fx-table-actions">
          <Tooltip title="编辑策略">
            <Button type="text" aria-label={`编辑策略 ${item.name}`} icon={<Pencil size={16} />} onClick={() => setEditing(item)} />
          </Tooltip>
          <Tooltip title="删除策略">
            <Button type="text" danger aria-label={`删除策略 ${item.name}`} icon={<Trash2 size={16} />} onClick={() => setDeleting(item.name)} />
          </Tooltip>
        </span>
      ),
    },
  ];

  const submit = async () => {
    if (!editing) return;
    let values: StrategyFormValues;
    try { await form.validateFields(); values = form.getFieldsValue(true); }
    catch { setDrawerTab("edit"); setRevealErrors((value) => value + 1); return; }
    const value = strategyFromForm(values, editing === "create" ? undefined : editing);
    const change: Schemas["ConfigChange"] = editing === "create"
      ? { module: "strategy", change: { action: "create", value } }
      : { module: "strategy", change: { action: "update", original_name: editing.name, value } };
    mutation.save(change, () => setEditing(null));
  };

  return (
    <PageFrame
      title="DNS 分流策略"
      actions={
        <Space size={8}>
          <Button icon={<Play size={14} />} onClick={() => setSimulateOpen(true)}>路由模拟</Button>
          <Button type="primary" icon={<Plus size={16} />} disabled={!query.data} onClick={() => setEditing("create")}>添加策略</Button>
        </Space>
      }
    >
      <PageState loading={query.isLoading} error={query.error} hasData={!!query.data} onRetry={() => void query.refetch()} />
      <PageState error={upstreams.error ?? hosts.error} hasData={!!query.data} onRetry={() => { void upstreams.refetch(); void hosts.refetch(); }} />
      {query.data ? (
        <div className="config-module-content strategy-page">
          <div className="config-table-toolbar">
            <Input allowClear value={search} prefix={<Search size={16} />} placeholder="搜索策略名称" onChange={(event) => setSearch(event.target.value)} />
          </div>
          <Table rowKey="name" columns={columns} dataSource={visible} pagination={{ pageSize: 20, hideOnSinglePage: true }} scroll={{ x: 1020 }} locale={{ emptyText: search ? "没有匹配的策略" : "尚未配置策略" }} />
        </div>
      ) : null}
      <ConfigFormDrawer
        open={editing !== null}
        title={editing === "create" ? "添加策略" : "编辑策略"}
        layout="wide"
        tabs={editing && editing !== "create" ? [{ label: "策略配置", value: "edit" }, { label: `入站引用 (${editingRefs.length})`, value: "refs" }] : undefined}
        activeTab={drawerTab}
        onTabChange={(tab) => setDrawerTab(tab as "edit" | "refs")}
        onDelete={editing && editing !== "create" ? () => setDeleting(editing.name) : undefined}
        dirty={dirty}
        busy={mutation.isPending}
        error={mutation.error}
        form={form}
        module="strategy"
        mapField={strategyFieldPath}
        configDigest={state.data?.config_digest}
        moduleDigest={query.data?.state.config_digest}
        onCancel={() => setEditing(null)}
        onSubmit={() => void submit()}
      >
        <div style={drawerTab === "edit" ? undefined : { display: "none" }}>
          <Form form={form} layout="vertical" requiredMark="optional" onValuesChange={() => setDirty(true)}>
            <section className="strategy-form-section">
              <div className="fx-form-grid-2">
                <Form.Item name="name" label="名称" rules={[{ required: true }, { max: 128 }]}><Input /></Form.Item>
                <Form.Item name="default_upstream" label="默认上游" rules={[{ required: true }]}><Select showSearch options={upstreamOptions} /></Form.Item>
              </div>
            </section>
            <section className="strategy-form-section">
              <Form.List name="rules" rules={[{ validator: async (_, rules) => { if (!rules?.length) throw new Error("至少需要一条规则"); } }]}>
                {(fields, { add, remove, move }, { errors }) => (
                  <div className="strategy-rules">
                    <div className="strategy-section-heading">
                      <Typography.Title level={5}>有序规则 ({fields.length})</Typography.Title>
                      <Button size="small" icon={<Plus size={15} />} onClick={() => add({ source_type: "hosts", source: "", ecs_mode: "inherit" })}>添加规则</Button>
                    </div>
                    {fields.map((field, index) => (
                      <StrategyRuleCard key={field.key} field={field} index={index} count={fields.length} form={form} revealErrors={revealErrors} hostsOptions={hostsOptions} upstreamOptions={upstreamOptions} remove={remove} move={move} />
                    ))}
                    <Form.ErrorList errors={errors} />
                  </div>
                )}
              </Form.List>
            </section>
            <section className="strategy-form-section">
              <Typography.Title level={5}>策略级覆盖</Typography.Title>
              <Form.Item name="cache_mode" label="缓存覆盖" rules={[{ required: true }]}>
                <Select options={[{ label: "继承", value: "inherit" }, { label: "启用", value: "enabled" }, { label: "禁用", value: "disabled" }]} />
              </Form.Item>
              {cacheMode !== "inherit" ? (
                <>
                  <Form.Item name="cache_optimistic_mode" label="乐观缓存" rules={[{ required: true }]}>
                    <Select options={[{ label: "继承", value: "inherit" }, { label: "启用", value: "enabled" }, { label: "禁用", value: "disabled" }]} />
                  </Form.Item>
                  {optimisticMode !== "inherit" ? (
                    <Space className="paired-fields" align="start">
                      <Form.Item name="cache_answer_ttl" label="回答 TTL" rules={durationRequiredRules}><DurationInput label="回答 TTL" /></Form.Item>
                      <Form.Item name="cache_max_age" label="最大陈旧时间" rules={durationRequiredRules}><DurationInput label="最大陈旧时间" /></Form.Item>
                      <Form.Item
                        name="cache_negative_max_age"
                        label={<>空应答最大陈旧时间<InfoTip text="NODATA、REFUSED、空响应及 NXDOMAIN 过期后仍可乐观返回的最长时间；0 表示过期即回源，留空使用默认 5m，超过最大陈旧时间时按其截断" /></>}
                        rules={durationOptionalRules}
                      >
                        <DurationInput label="空应答最大陈旧时间" />
                      </Form.Item>
                    </Space>
                  ) : null}
                </>
              ) : null}
              <Form.Item name="ttl_mode" label="TTL 覆盖" rules={[{ required: true }]}>
                <Select options={[{ label: "继承", value: "inherit" }, { label: "启用覆盖", value: "enabled" }, { label: "禁用覆盖", value: "disabled" }]} />
              </Form.Item>
              {ttlMode === "enabled" ? (
                <Space className="paired-fields" align="start">
                  <Form.Item name="ttl_min" label="最小 TTL" rules={durationOptionalRules}><DurationInput label="最小 TTL" /></Form.Item>
                  <Form.Item name="ttl_max" label="最大 TTL" rules={durationOptionalRules}><DurationInput label="最大 TTL" /></Form.Item>
                </Space>
              ) : null}
              <Form.Item name="ecs_mode" label="ECS 覆盖" rules={[{ required: true }]}><Select options={ecsOptions} /></Form.Item>
              {ecsMode === "custom" || ecsMode === "client_or_custom" ? (
                <Form.Item name="ecs_custom_ip" label="自定义 ECS" rules={[{ required: true, message: "请输入 IP 或 CIDR" }]}><Input /></Form.Item>
              ) : null}
            </section>
          </Form>
        </div>
        {drawerTab === "refs" ? (
          <div className="fx-form-group">
            <div className="fx-form-group-head">引用此策略的对象</div>
            {editingRefs.length > 0 ? (
              <div className="fx-ref-chip-list">
                {editingRefs.map((ref, idx) => (
                  <Tag key={`${ref.from_module}-${ref.from_name}-${idx}`} color="blue">
                    {ref.from_module}: {ref.from_name}
                  </Tag>
                ))}
              </div>
            ) : (
              <Typography.Text type="secondary">当前无入站引用，可安全删除</Typography.Text>
            )}
          </div>
        ) : null}
      </ConfigFormDrawer>
      <SafeDeleteModal
        open={deleting !== null}
        module="strategy"
        itemName={deleting}
        inboundReferences={inboundRefs}
        onClose={() => setDeleting(null)}
        onDeleted={() => { if (editing && editing !== "create" && editing.name === deleting) setEditing(null); }}
      />
      <RouteSimulateModal open={simulateOpen} onClose={() => setSimulateOpen(false)} />
    </PageFrame>
  );
}

function StrategyRuleCard({ field, index, count, form, revealErrors, hostsOptions, upstreamOptions, remove, move }: { field: { key: number; name: number }; index: number; count: number; form: ReturnType<typeof Form.useForm<StrategyFormValues>>[0]; revealErrors: number; hostsOptions: Array<{ label: string; value: string }>; upstreamOptions: Array<{ label: string; value: string }>; remove: (index: number) => void; move: (from: number, to: number) => void }) {
  const [expanded, setExpanded] = useState(false);
  useEffect(() => { if (revealErrors) setExpanded(true); }, [revealErrors]);
  const rules = Form.useWatch("rules", form);
  const rule: RuleFormValue | undefined = rules?.[field.name] ?? form.getFieldValue(["rules", field.name]);
  const changeSourceType = (sourceType: RuleFormValue["source_type"]) => form.setFieldValue(["rules", field.name], { source_type: sourceType, source: "", ecs_mode: rule?.ecs_mode ?? "inherit", ecs_custom_ip: rule?.ecs_custom_ip });
  const sourceLabel = rule?.source_type === "hosts" ? "Hosts" : "规则集";
  const target = rule?.source_type === "hosts" ? rule?.source : `${rule?.source || "未选择规则集"} → ${rule?.upstream || "未选择上游"}`;
  const ruleEcs = !rule || rule.ecs_mode === "inherit" ? undefined : { mode: rule.ecs_mode, custom_ip: rule.ecs_custom_ip };
  return (
    <article className="strategy-rule-card">
      <div className="strategy-rule-summary">
        <Button type="text" className="strategy-rule-toggle" aria-expanded={expanded} onClick={() => setExpanded((value) => !value)} icon={expanded ? <ChevronDown size={16} /> : <ChevronRight size={16} />}>{index + 1}. {sourceLabel}</Button>
        <Typography.Text ellipsis className="strategy-rule-target">{target}</Typography.Text>
        <Typography.Text type="secondary" className="strategy-rule-ecs">{ecsSummary(ruleEcs)}</Typography.Text>
        <RuleActions index={index} count={count} remove={remove} move={move} />
      </div>
      <div className="strategy-rule-details" style={expanded ? undefined : { display: "none" }}>
        <Form.Item name={[field.name, "source_type"]} label="类型" rules={[{ required: true }]}><Select options={[{ label: "Hosts", value: "hosts" }, { label: "规则集", value: "rule_set" }]} onChange={changeSourceType} /></Form.Item>
        {rule?.source_type === "hosts" ? (
          <Form.Item
            name={[field.name, "source"]}
            label={<>Hosts<InfoTip text="Hosts 本地回答不向上游发送 ECS" /></>}
            rules={[{ required: true }]}
          >
            <Select showSearch options={hostsOptions} placeholder="选择 Hosts" />
          </Form.Item>
        ) : (
          <>
            <Form.Item name={[field.name, "source"]} label="规则集或 selector" rules={[{ required: true }]}><Input /></Form.Item>
            <Form.Item name={[field.name, "upstream"]} label="匹配上游" rules={[{ required: true }]}><Select showSearch options={upstreamOptions} placeholder="选择上游" /></Form.Item>
          </>
        )}
        <Form.Item name={[field.name, "ecs_mode"]} label="ECS 覆盖" rules={[{ required: true }]}><Select options={ecsOptions} /></Form.Item>
        {rule?.ecs_mode === "custom" || rule?.ecs_mode === "client_or_custom" ? <Form.Item name={[field.name, "ecs_custom_ip"]} label="自定义 ECS" rules={[{ required: true, message: "请输入 IP 或 CIDR" }]}><Input /></Form.Item> : null}
      </div>
    </article>
  );
}

function RuleActions({ index, count, remove, move }: { index: number; count: number; remove: (index: number) => void; move: (from: number, to: number) => void }) {
  return <Space size={2}><Tooltip title="上移"><Button type="text" aria-label={`上移规则 ${index + 1}`} icon={<ArrowUp size={16} />} disabled={index === 0} onClick={() => move(index, index - 1)} /></Tooltip><Tooltip title="下移"><Button type="text" aria-label={`下移规则 ${index + 1}`} icon={<ArrowDown size={16} />} disabled={index === count - 1} onClick={() => move(index, index + 1)} /></Tooltip><Tooltip title="移除"><Button type="text" aria-label={`移除规则 ${index + 1}`} danger icon={<Trash2 size={16} />} onClick={() => remove(index)} /></Tooltip></Space>;
}
