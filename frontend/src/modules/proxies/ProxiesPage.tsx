import { useEffect, useMemo, useState } from "react";
import {
  Button,
  Form,
  Input,
  Segmented,
  Space,
  Table,
  Tag,
  Tooltip,
  Typography,
  type TableColumnsType,
} from "antd";
import { Lock, Pencil, Plus, Search, Trash2 } from "lucide-react";
import type { components } from "@/shared/api/generated-v2";
import { ConfigFormDrawer } from "@/shared/components/ConfigFormDrawer";
import { InfoTip } from "@/shared/components/InfoTip";
import { PageFrame } from "@/shared/components/PageFrame";
import { PageState } from "@/shared/components/PageState";
import { SafeDeleteModal } from "@/shared/components/SafeDeleteModal";
import { useConfigSave, useConfigModule, useConfigState } from "@/shared/config/hooks";

type Schemas = components["schemas"];
type Outbound = Schemas["Outbound"];

type SecretKind = "env" | "file" | "url";

interface ProxyFormValues {
  name: string;
  secretKind: SecretKind;
  secretValue: string;
}

/// 内联地址经服务端脱敏，密码位为占位符；用户不改动时后端会恢复原密码。
const REDACTED_PASSWORD = "FLUXDNS_REDACTED_SECRET";

/// 把秘密来源引用规整成表单可编辑的 kind/值；脱敏内联值原样回填。
function secretRefOf(proxyUrl: Outbound["proxy_url"]): { kind: SecretKind; value: string } {
  if (typeof proxyUrl === "string") return { kind: "url", value: proxyUrl };
  if ("env" in proxyUrl) return { kind: "env", value: proxyUrl.env };
  if ("file" in proxyUrl) return { kind: "file", value: proxyUrl.file };
  return { kind: "url", value: proxyUrl.url };
}

const proxyFieldAliases = { proxy_url: "secretValue", "proxy_url.env": "secretValue", "proxy_url.file": "secretValue", "proxy_url.url": "secretValue" };

export function ProxiesPage() {
  const query = useConfigModule("outbound");
  const mutation = useConfigSave();
  const state = useConfigState();
  const [form] = Form.useForm<ProxyFormValues>();
  const [editing, setEditing] = useState<Outbound | "create" | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [dirty, setDirty] = useState(false);
  const [search, setSearch] = useState("");
  const proxies = useMemo(() => query.data?.values.flatMap((item) =>
    item.module === "outbound" ? [item.value] : []) ?? [], [query.data]);
  const inboundRefs = query.data?.inbound_references ?? [];
  const visible = proxies.filter((item) =>
    `${item.name} ${secretRefOf(item.proxy_url).value}`
      .toLocaleLowerCase()
      .includes(search.trim().toLocaleLowerCase()));

  useEffect(() => {
    if (!editing) return;
    form.resetFields();
    if (editing === "create") {
      form.setFieldsValue({ name: "", secretKind: "env", secretValue: "" });
    } else {
      form.setFieldsValue({
        name: editing.name,
        secretKind: secretRefOf(editing.proxy_url).kind,
        secretValue: secretRefOf(editing.proxy_url).value,
      });
    }
    setDirty(false);
    mutation.reset();
  }, [editing, form]);

  const columns: TableColumnsType<Outbound> = [
    { title: "名称", dataIndex: "name", width: 220, render: (value: string) => <Typography.Text strong>{value}</Typography.Text> },
    { title: "类型", width: 100, render: () => <Tag>SOCKS5</Tag> },
    {
      title: "SecretRef",
      render: (_, item) => {
        const secret = secretRefOf(item.proxy_url);
        if (secret.kind === "url") {
          const isRedacted = secret.value.includes(REDACTED_PASSWORD);
          return (
            <Space size={6} wrap>
              <Typography.Text code>{secret.value}</Typography.Text>
              {isRedacted ? (
                <Tooltip title="密码已脱敏；不改动则保留原密码，改动主机或端口时需重填完整 URL">
                  <Tag icon={<Lock size={11} style={{ marginRight: 3, verticalAlign: -1 }} />} color="default">已脱敏</Tag>
                </Tooltip>
              ) : null}
            </Space>
          );
        }
        return <Typography.Text code>{secret.kind}:{secret.value}</Typography.Text>;
      },
    },
    {
      title: "引用",
      width: 82,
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
          <Tooltip title="编辑代理">
            <Button type="text" aria-label={`编辑代理 ${item.name}`} icon={<Pencil size={16} />} onClick={() => setEditing(item)} />
          </Tooltip>
          <Tooltip title="删除代理">
            <Button type="text" danger aria-label={`删除代理 ${item.name}`} icon={<Trash2 size={16} />} onClick={() => setDeleting(item.name)} />
          </Tooltip>
        </span>
      ),
    },
  ];

  const submit = (values: ProxyFormValues) => {
    if (!editing) return;
    const value: Outbound = {
      name: values.name,
      type: "socks5",
      proxy_url: values.secretKind === "env"
        ? { env: values.secretValue }
        : values.secretKind === "file"
          ? { file: values.secretValue }
          : values.secretValue,
    };
    const change: Schemas["ConfigChange"] = editing === "create"
      ? { module: "outbound", change: { action: "create", value } }
      : { module: "outbound", change: { action: "update", original_name: editing.name, value } };
    mutation.save(change, () => setEditing(null));
  };

  return (
    <PageFrame
      title="代理配置"
      actions={
        <Button
          type="primary"
          icon={<Plus size={16} />}
          disabled={!query.data}
          onClick={() => setEditing("create")}
        >
          添加代理
        </Button>
      }
    >
      <PageState loading={query.isLoading} error={query.error} hasData={!!query.data} onRetry={() => void query.refetch()} />
      {query.data ? (
        <div className="config-module-content">
          <div className="config-table-toolbar">
            <Input
              allowClear
              value={search}
              prefix={<Search size={16} aria-hidden="true" />}
              placeholder="搜索代理名称或 SecretRef"
              onChange={(event) => setSearch(event.target.value)}
            />
          </div>
          <Table
            rowKey="name"
            columns={columns}
            dataSource={visible}
            pagination={{ pageSize: 20, hideOnSinglePage: true }}
            scroll={{ x: 760 }}
            locale={{ emptyText: search ? "没有匹配的代理" : "尚未配置代理" }}
          />
        </div>
      ) : null}
      <ConfigFormDrawer
        open={editing !== null}
        title={editing === "create" ? "添加代理" : "编辑代理"}
        onDelete={editing && editing !== "create" ? () => setDeleting(editing.name) : undefined}
        dirty={dirty}
        busy={mutation.isPending}
        error={mutation.error}
        form={form}
        module="outbound"
        fieldAliases={proxyFieldAliases}
        configDigest={state.data?.config_digest}
        moduleDigest={query.data?.state.config_digest}
        onCancel={() => setEditing(null)}
        onSubmit={() => form.submit()}
      >
        <Form form={form} layout="vertical" requiredMark="optional" onValuesChange={() => setDirty(true)} onFinish={submit}>
          <Form.Item name="name" label="名称" rules={[{ required: true }, { max: 128 }]}>
            <Input autoComplete="off" />
          </Form.Item>
          <Form.Item
            name="secretKind"
            label={<>SecretRef 来源<InfoTip text="环境变量与文件仅保存引用位置；内联 URL 密码已脱敏，未修改时保留原密码" /></>}
            rules={[{ required: true }]}
          >
            <Segmented
              block
              options={[
                { label: "环境变量", value: "env" },
                { label: "文件", value: "file" },
                { label: "直接填写 URL", value: "url" },
              ]}
            />
          </Form.Item>
          <Form.Item noStyle shouldUpdate={(previous, current) => previous.secretKind !== current.secretKind}>
            {({ getFieldValue }) => {
              const kind = getFieldValue("secretKind") as SecretKind | undefined;
              const label = kind === "file" ? "引用文件" : kind === "url" ? "代理 URL" : "环境变量";
              const placeholder = kind === "file"
                ? "./secrets/proxy.txt"
                : kind === "url"
                  ? "socks5://user:password@host:1080"
                  : "PROXY_URL";
              return (
                <Form.Item
                  name="secretValue"
                  label={label}
                  rules={[{ required: true }, { max: 4096 }]}
                >
                  <Input autoComplete="off" placeholder={placeholder} />
                </Form.Item>
              );
            }}
          </Form.Item>
        </Form>
      </ConfigFormDrawer>
      <SafeDeleteModal
        open={deleting !== null}
        module="outbound"
        itemName={deleting}
        inboundReferences={inboundRefs}
        onClose={() => setDeleting(null)}
        onDeleted={() => { if (editing && editing !== "create" && editing.name === deleting) setEditing(null); }}
      />
    </PageFrame>
  );
}
