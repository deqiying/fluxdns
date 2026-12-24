import { useEffect, useMemo, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { App, Button, Form, Input, Segmented, Select, Space, Switch, Table, Tag, Tooltip, Typography, type TableColumnsType } from "antd";
import { Pencil, Plus, RefreshCw, Search, Trash2 } from "lucide-react";
import type { components } from "@/shared/api/generated-v2";
import { refreshResources } from "@/shared/api/diagnostics";
import { ApiError, getSafeErrorMessage } from "@/shared/api/errors";
import { ConfigFormDrawer } from "@/shared/components/ConfigFormDrawer";
import { DurationInput, durationRequiredRules } from "@/shared/components/DurationInput";
import { PageFrame } from "@/shared/components/PageFrame";
import { PageState } from "@/shared/components/PageState";
import { SafeDeleteModal } from "@/shared/components/SafeDeleteModal";
import { formatDurationText, normalizeDuration } from "@/shared/config/form-values";
import { useConfigSave, useConfigModule, useConfigState } from "@/shared/config/hooks";
import { configKeys } from "@/shared/config/query-keys";

type Schemas = components["schemas"];
type RuleSet = Schemas["RuleSet"];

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

export function RuleSetsPage() {
  const { message } = App.useApp();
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
  const items = useMemo(() => query.data?.values.flatMap((item) => item.module === "rule_set" ? [item.value] : []) ?? [], [query.data]);
  const inboundRefs = query.data?.inbound_references ?? [];
  const proxyOptions = proxies.data?.values.flatMap((item) => item.module === "outbound" ? [{ label: item.value.name, value: item.value.name }] : []) ?? [];
  const visible = items.filter((item) => `${item.name} ${sourceLabel(item)}`.toLocaleLowerCase().includes(search.trim().toLocaleLowerCase()));

  const refreshMutation = useMutation({
    mutationFn: (name?: string) => refreshResources({ module: "rule_set", ...(name ? { name } : {}) }),
    onSuccess: (result) => {
      void queryClient.invalidateQueries({ queryKey: configKeys.moduleRoot("rule_set") });
      const failed = result.items.filter((i) => !i.refreshed);
      if (failed.length === 0) void message.success(`已刷新 ${result.items.length} 个规则集`);
      else void message.warning(`刷新完成：${result.items.length - failed.length} 成功，${failed.length} 失败`);
    },
    onError: (error) => {
      void message.error(getSafeErrorMessage(error));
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
      form.setFieldsValue({ name: editing.name, type: "file", format: editing.format, path: editing.path, auto_update: editing.auto_update, update_interval: normalizeDuration(editing.update_interval) });
    } else {
      form.setFieldsValue({ name: editing.name, type: "remote", format: editing.format, url: editing.url, proxy: editing.proxy, auto_update: editing.auto_update, update_interval: normalizeDuration(editing.update_interval) });
    }
  }, [editing, form]);

  const columns: TableColumnsType<RuleSet> = [
    { title: "名称", dataIndex: "name", width: 200, render: (value: string) => <Typography.Text strong>{value}</Typography.Text> },
    { title: "来源", width: 100, render: (_, item) => <Tag color={item.type === "remote" ? "blue" : undefined}>{sourceTypeLabel(item.type)}</Tag> },
    { title: "格式", dataIndex: "format", width: 88, render: (value: string) => <Tag>{value.toUpperCase()}</Tag> },
    { title: "位置", ellipsis: true, render: (_, item) => <Typography.Text code={item.type !== "const"}>{sourceLabel(item)}</Typography.Text> },
    { title: "刷新", width: 112, render: (_, item) => item.type !== "const" && item.auto_update ? (item.update_interval ? formatDurationText(item.update_interval) : "默认周期") : "手动" },
    {
      title: "状态",
      width: 118,
      render: (_, item) => {
        const runtime = query.data?.runtime.find((value) => value.module === "rule_set" && value.name === item.name);
        if (!runtime || runtime.module !== "rule_set") return <Tag>未知</Tag>;
        const errTip = runtime.error
          ? `${getSafeErrorMessage(new ApiError({ code: runtime.error, message: "", kind: "http" }), runtime.condition === "stale" ? "资源刷新失败，继续使用上次可用内容。" : "资源加载失败。")}（${runtime.error}）`
          : undefined;
        return (
          <Tooltip title={errTip}>
            <Tag color={runtime.condition === "ready" ? "success" : runtime.condition === "failed" ? "error" : "warning"}>{runtime.condition}</Tag>
          </Tooltip>
        );
      },
    },
    {
      title: "引用",
      width: 72,
      render: (_, item) => {
        const count = inboundRefs.filter((ref) => ref.to_name === item.name).length;
        return <Tag color={count > 0 ? "blue" : undefined}>{count}</Tag>;
      },
    },
    {
      title: "操作",
      width: 136,
      align: "center",
      render: (_, item) => (
        <span className="fx-table-actions">
          {item.type !== "const" ? (
            <Tooltip title="立即刷新">
              <Button type="text" aria-label={`刷新规则集 ${item.name}`} loading={refreshMutation.isPending} icon={<RefreshCw size={15} />} onClick={() => refreshMutation.mutate(item.name)} />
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

  const submit = (values: RuleSetFormValues) => {
    if (!editing) return;
    const update = values.auto_update ?? false;
    const updateFields = update && values.update_interval ? { auto_update: true, update_interval: values.update_interval } : { auto_update: update };
    const value: RuleSet = values.type === "const"
      ? { name: values.name, type: "const", format: values.format, rule: values.content ?? "" }
      : values.type === "file"
        ? { name: values.name, type: "file", format: values.format, path: values.path ?? "", ...updateFields }
        : { name: values.name, type: "remote", format: values.format, url: values.url ?? "", ...(values.proxy ? { proxy: values.proxy } : {}), ...updateFields };
    const change: Schemas["ConfigChange"] = editing === "create"
      ? { module: "rule_set", change: { action: "create", value } }
      : { module: "rule_set", change: { action: "update", original_name: editing.name, value } };
    mutation.save(change, () => setEditing(null));
  };

  return (
    <PageFrame
      title="规则集"
      actions={
        <Space size={8}>
          <Button icon={<RefreshCw size={14} />} loading={refreshMutation.isPending} disabled={!query.data} onClick={() => refreshMutation.mutate(undefined)}>全部刷新</Button>
          <Button type="primary" icon={<Plus size={16} />} disabled={!query.data} onClick={() => setEditing("create")}>添加规则集</Button>
        </Space>
      }
    >
      <PageState loading={query.isLoading} error={query.error} hasData={!!query.data} onRetry={() => void query.refetch()} />
      <PageState error={proxies.error} hasData={!!proxies.data} onRetry={() => void proxies.refetch()} />
      {query.data ? (
        <div className="config-module-content">
          <div className="config-table-toolbar">
            <Input allowClear value={search} prefix={<Search size={16} />} placeholder="搜索规则集名称或来源" onChange={(event) => setSearch(event.target.value)} />
          </div>
          <Table rowKey="name" columns={columns} dataSource={visible} pagination={{ pageSize: 20, hideOnSinglePage: true }} scroll={{ x: 1050 }} locale={{ emptyText: search ? "没有匹配的规则集" : "尚未配置规则集" }} />
        </div>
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
            <Form.Item name="type" label="来源" rules={[{ required: true }]}><Segmented block options={[{ label: "内联", value: "const" }, { label: "本地文件", value: "file" }, { label: "远程 URL", value: "remote" }]} /></Form.Item>
            <Form.Item name="format" label="格式" rules={[{ required: true }]}><Select options={[{ label: "JSON", value: "json" }, { label: "Clash 行格式", value: "clash" }, { label: "DAT 二进制", value: "dat" }]} /></Form.Item>
          </div>
          {sourceType === "const" ? (
            <Form.Item name="content" label="内联规则" rules={[{ required: true }, { max: 262144 }]}><Input.TextArea autoSize={{ minRows: 8, maxRows: 18 }} /></Form.Item>
          ) : (
            <>
              {sourceType === "remote" ? (
                <>
                  <Form.Item name="url" label="远程 URL" rules={[{ required: true }, { type: "url" }, { max: 4096 }]}><Input autoComplete="off" /></Form.Item>
                  <Form.Item name="proxy" label="下载代理"><Select allowClear options={proxyOptions} placeholder="直连" /></Form.Item>
                </>
              ) : <Form.Item name="path" label="文件路径" rules={[{ required: true }, { max: 4096 }]}><Input autoComplete="off" /></Form.Item>}
              <Form.Item name="auto_update" label="自动更新" valuePropName="checked"><Switch /></Form.Item>
              <Form.Item noStyle shouldUpdate={(previous, current) => previous.auto_update !== current.auto_update}>
                {({ getFieldValue }) => getFieldValue("auto_update") ? <Form.Item name="update_interval" label="更新周期" rules={durationRequiredRules}><DurationInput label="更新周期" /></Form.Item> : null}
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
  return type === "const" ? "内联" : type === "file" ? "本地文件" : "远程";
}

function sourceLabel(value: RuleSet): string {
  if (value.type === "const") return "内联内容";
  return value.type === "file" ? value.path : value.url;
}
