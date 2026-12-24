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
import { normalizeDuration } from "@/shared/config/form-values";
import { useConfigSave, useConfigModule, useConfigState } from "@/shared/config/hooks";
import { configKeys } from "@/shared/config/query-keys";

type Schemas = components["schemas"];
type Hosts = Schemas["Hosts"];

interface HostsFormValues {
  name: string;
  type: "const" | "file";
  format: "json" | "hosts";
  content?: string;
  path?: string;
  auto_update?: boolean;
  update_interval?: string;
}

const hostsFieldAliases = { hosts: "content" };

export function HostsPage() {
  const { message } = App.useApp();
  const queryClient = useQueryClient();
  const query = useConfigModule("hosts");
  const mutation = useConfigSave();
  const state = useConfigState();
  const [form] = Form.useForm<HostsFormValues>();
  const sourceType = Form.useWatch("type", form);
  const [editing, setEditing] = useState<Hosts | "create" | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [dirty, setDirty] = useState(false);
  const [search, setSearch] = useState("");
  const items = useMemo(() => query.data?.values.flatMap((item) => item.module === "hosts" ? [item.value] : []) ?? [], [query.data]);
  const inboundRefs = query.data?.inbound_references ?? [];
  const visible = items.filter((item) => item.name.toLocaleLowerCase().includes(search.trim().toLocaleLowerCase()));

  const refreshMutation = useMutation({
    mutationFn: (name?: string) => refreshResources({ module: "hosts", ...(name ? { name } : {}) }),
    onSuccess: (result) => {
      void queryClient.invalidateQueries({ queryKey: configKeys.moduleRoot("hosts") });
      const failed = result.items.filter((i) => !i.refreshed);
      if (failed.length === 0) void message.success(`已刷新 ${result.items.length} 个 Hosts`);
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
      form.setFieldsValue({ name: "", type: "const", format: "hosts", content: "", auto_update: false });
    } else if (editing.type === "const") {
      form.setFieldsValue({ name: editing.name, type: "const", format: editing.format, content: editing.hosts });
    } else {
      form.setFieldsValue({
        name: editing.name,
        type: "file",
        format: editing.format,
        path: editing.path,
        auto_update: editing.auto_update,
        update_interval: normalizeDuration(editing.update_interval),
      });
    }
  }, [editing, form]);

  const columns: TableColumnsType<Hosts> = [
    { title: "名称", dataIndex: "name", width: 210, render: (value: string) => <Typography.Text strong>{value}</Typography.Text> },
    { title: "来源", width: 100, render: (_, item) => <Tag color={item.type === "const" ? "blue" : undefined}>{item.type === "const" ? "内联" : "文件"}</Tag> },
    { title: "格式", dataIndex: "format", width: 92, render: (value: string) => <Tag>{value.toUpperCase()}</Tag> },
    {
      title: "内容或路径",
      ellipsis: true,
      render: (_, item) => item.type === "const"
        ? <Typography.Text type="secondary">{item.hosts.split(/\r?\n/).filter(Boolean).length} 行内联映射</Typography.Text>
        : <Typography.Text code>{item.path}</Typography.Text>,
    },
    {
      title: "状态",
      width: 112,
      render: (_, item) => {
        const runtime = query.data?.runtime.find((value) => value.module === "hosts" && value.name === item.name);
        if (!runtime || runtime.module !== "hosts") return <Tag>未知</Tag>;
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
          {item.type === "file" ? (
            <Tooltip title="立即刷新">
              <Button type="text" aria-label={`刷新 Hosts ${item.name}`} loading={refreshMutation.isPending} icon={<RefreshCw size={15} />} onClick={() => refreshMutation.mutate(item.name)} />
            </Tooltip>
          ) : null}
          <Tooltip title="编辑 Hosts">
            <Button type="text" aria-label={`编辑 Hosts ${item.name}`} icon={<Pencil size={16} />} onClick={() => setEditing(item)} />
          </Tooltip>
          <Tooltip title="删除 Hosts">
            <Button type="text" danger aria-label={`删除 Hosts ${item.name}`} icon={<Trash2 size={16} />} onClick={() => setDeleting(item.name)} />
          </Tooltip>
        </span>
      ),
    },
  ];

  const submit = (values: HostsFormValues) => {
    if (!editing) return;
    const value: Hosts = values.type === "const"
      ? { name: values.name, type: "const", format: values.format, hosts: values.content ?? "" }
      : {
          name: values.name,
          type: "file",
          format: values.format,
          path: values.path ?? "",
          auto_update: values.auto_update ?? false,
          ...(values.auto_update && values.update_interval ? { update_interval: values.update_interval } : {}),
        };
    const change: Schemas["ConfigChange"] = editing === "create"
      ? { module: "hosts", change: { action: "create", value } }
      : { module: "hosts", change: { action: "update", original_name: editing.name, value } };
    mutation.save(change, () => setEditing(null));
  };

  return (
    <PageFrame
      title="Hosts 配置"
      actions={
        <Space size={8}>
          <Button icon={<RefreshCw size={14} />} loading={refreshMutation.isPending} disabled={!query.data} onClick={() => refreshMutation.mutate(undefined)}>全部刷新</Button>
          <Button type="primary" icon={<Plus size={16} />} disabled={!query.data} onClick={() => setEditing("create")}>添加 Hosts</Button>
        </Space>
      }
    >
      <PageState loading={query.isLoading} error={query.error} hasData={!!query.data} onRetry={() => void query.refetch()} />
      {query.data ? (
        <div className="config-module-content">
          <div className="config-table-toolbar">
            <Input allowClear value={search} prefix={<Search size={16} />} placeholder="搜索 Hosts 名称" onChange={(event) => setSearch(event.target.value)} />
          </div>
          <Table rowKey="name" columns={columns} dataSource={visible} pagination={{ pageSize: 20, hideOnSinglePage: true }} scroll={{ x: 920 }} locale={{ emptyText: search ? "没有匹配的 Hosts" : "尚未配置 Hosts" }} />
        </div>
      ) : null}
      <ConfigFormDrawer
        open={editing !== null}
        title={editing === "create" ? "添加 Hosts" : "编辑 Hosts"}
        onDelete={editing && editing !== "create" ? () => setDeleting(editing.name) : undefined}
        dirty={dirty}
        busy={mutation.isPending}
        error={mutation.error}
        form={form}
        module="hosts"
        fieldAliases={hostsFieldAliases}
        configDigest={state.data?.config_digest}
        moduleDigest={query.data?.state.config_digest}
        onCancel={() => setEditing(null)}
        onSubmit={() => form.submit()}
      >
        <Form form={form} layout="vertical" requiredMark="optional" onValuesChange={() => setDirty(true)} onFinish={submit}>
          <Form.Item name="name" label="名称" rules={[{ required: true }, { max: 128 }]}><Input autoComplete="off" /></Form.Item>
          <div className="fx-form-grid-2">
            <Form.Item name="type" label="来源" rules={[{ required: true }]}><Segmented block options={[{ label: "内联", value: "const" }, { label: "本地文件", value: "file" }]} /></Form.Item>
            <Form.Item name="format" label="格式" rules={[{ required: true }]}><Select options={[{ label: "Hosts 行格式", value: "hosts" }, { label: "JSON", value: "json" }]} /></Form.Item>
          </div>
          {sourceType === "file" ? (
            <>
              <Form.Item name="path" label="文件路径" rules={[{ required: true }, { max: 4096 }]}><Input autoComplete="off" /></Form.Item>
              <Form.Item name="auto_update" label="自动重新加载" valuePropName="checked"><Switch /></Form.Item>
              <Form.Item noStyle shouldUpdate={(previous, current) => previous.auto_update !== current.auto_update}>
                {({ getFieldValue }) => getFieldValue("auto_update") ? (
                  <Form.Item name="update_interval" label="检查周期" rules={durationRequiredRules}><DurationInput label="检查周期" /></Form.Item>
                ) : null}
              </Form.Item>
            </>
          ) : (
            <Form.Item name="content" label="内联映射" rules={[{ required: true }, { max: 262144 }]}>
              <Input.TextArea autoSize={{ minRows: 8, maxRows: 18 }} placeholder="127.0.0.1 localhost" />
            </Form.Item>
          )}
        </Form>
      </ConfigFormDrawer>
      <SafeDeleteModal
        open={deleting !== null}
        module="hosts"
        itemName={deleting}
        inboundReferences={inboundRefs}
        onClose={() => setDeleting(null)}
        onDeleted={() => { if (editing && editing !== "create" && editing.name === deleting) setEditing(null); }}
      />
    </PageFrame>
  );
}
