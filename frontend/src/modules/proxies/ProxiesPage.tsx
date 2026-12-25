import { useEffect, useMemo, useState } from "react";
import { useMutation } from "@tanstack/react-query";
import {
  App,
  Button,
  Form,
  Input,
  Segmented,
  Select,
  Space,
  Table,
  Tag,
  Tooltip,
  Typography,
  type TableColumnsType,
} from "antd";
import { Lock, Pencil, Plus, Search, Trash2, Zap } from "lucide-react";
import type { components } from "@/shared/api/generated-v2";
import {
  testOutbound,
  type OutboundProbeItem,
  type OutboundProbeTarget,
} from "@/shared/api/diagnostics";
import { getSafeErrorMessage } from "@/shared/api/errors";
import { ConfigFormDrawer } from "@/shared/components/ConfigFormDrawer";
import { InfoTip } from "@/shared/components/InfoTip";
import { PageFrame } from "@/shared/components/PageFrame";
import { PageState } from "@/shared/components/PageState";
import { SafeDeleteModal } from "@/shared/components/SafeDeleteModal";
import { useConfigSave, useConfigModule, useConfigState } from "@/shared/config/hooks";
import { formatEpochMillis } from "@/shared/formatters";
import { useServerTimeZone } from "@/shared/time/TimeZoneContext";

type Schemas = components["schemas"];
type Outbound = Schemas["Outbound"];
type SecretKind = "env" | "file" | "url";

interface ProxyFormValues {
  name: string;
  secretKind: SecretKind;
  secretValue: string;
}

interface StoredProbeResult {
  item: OutboundProbeItem;
  target: OutboundProbeTarget;
  testedAtMs: number;
}

const REDACTED_PASSWORD = "FLUXDNS_REDACTED_SECRET";

const TARGET_OPTIONS: { label: string; value: OutboundProbeTarget }[] = [
  { label: "Cloudflare 204", value: "cloudflare_204" },
  { label: "Google 204", value: "gstatic_204" },
  { label: "Cloudflare DoH", value: "cloudflare_doh" },
];

const targetLabels: Record<OutboundProbeTarget, string> = {
  cloudflare_204: "Cloudflare 204",
  gstatic_204: "Google 204",
  cloudflare_doh: "Cloudflare DoH",
};

function secretRefOf(proxyUrl: Outbound["proxy_url"]): { kind: SecretKind; value: string } {
  if (typeof proxyUrl === "string") return { kind: "url", value: proxyUrl };
  if ("env" in proxyUrl) return { kind: "env", value: proxyUrl.env };
  if ("file" in proxyUrl) return { kind: "file", value: proxyUrl.file };
  return { kind: "url", value: proxyUrl.url };
}

function latencyColor(rttMs: number): string {
  if (rttMs < 150) return "success";
  if (rttMs < 450) return "warning";
  return "error";
}

const proxyFieldAliases = {
  proxy_url: "secretValue",
  "proxy_url.env": "secretValue",
  "proxy_url.file": "secretValue",
  "proxy_url.url": "secretValue",
};

export function ProxiesPage() {
  const { message } = App.useApp();
  const { timeZone } = useServerTimeZone();
  const query = useConfigModule("outbound");
  const mutation = useConfigSave();
  const state = useConfigState();
  const [form] = Form.useForm<ProxyFormValues>();
  const [editing, setEditing] = useState<Outbound | "create" | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [dirty, setDirty] = useState(false);
  const [search, setSearch] = useState("");
  const [probeTarget, setProbeTarget] = useState<OutboundProbeTarget>("cloudflare_204");
  const [testingNames, setTestingNames] = useState<Set<string>>(() => new Set());
  const [probeResults, setProbeResults] = useState<Record<string, StoredProbeResult>>({});

  const proxies = useMemo(
    () => query.data?.values.flatMap((item) => (item.module === "outbound" ? [item.value] : [])) ?? [],
    [query.data],
  );
  const inboundRefs = query.data?.inbound_references ?? [];
  const visible = proxies.filter((item) =>
    `${item.name} ${secretRefOf(item.proxy_url).value}`
      .toLocaleLowerCase()
      .includes(search.trim().toLocaleLowerCase()),
  );

  const probeMutation = useMutation({
    mutationFn: (names?: string[]) =>
      testOutbound({
        target: probeTarget,
        ...(names && names.length > 0 ? { outbound_names: names } : {}),
      }),
    onMutate: (names) => {
      const targets = names && names.length > 0 ? names : proxies.map((p) => p.name);
      setTestingNames((prev) => {
        const next = new Set(prev);
        targets.forEach((name) => next.add(name));
        return next;
      });
    },
    onSuccess: (result) => {
      setProbeResults((prev) => {
        const next = { ...prev };
        for (const item of result.items) {
          next[item.name] = { item, target: result.target, testedAtMs: result.tested_at_ms };
        }
        return next;
      });
    },
    onError: (error) => {
      void message.error(getSafeErrorMessage(error));
    },
    onSettled: (_data, _error, names) => {
      const targets = names && names.length > 0 ? names : proxies.map((p) => p.name);
      setTestingNames((prev) => {
        const next = new Set(prev);
        targets.forEach((name) => next.delete(name));
        return next;
      });
    },
  });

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
    { title: "名称", dataIndex: "name", width: 170, render: (value: string) => <Typography.Text strong>{value}</Typography.Text> },
    { title: "类型", width: 88, render: () => <Tag className="fx-mono">SOCKS5</Tag> },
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
      title: "出口状态 / 延迟",
      width: 224,
      render: (_, item) => {
        if (testingNames.has(item.name)) {
          return <Tag color="processing">测试中</Tag>;
        }
        const entry = probeResults[item.name];
        if (!entry) return <Typography.Text type="secondary">—</Typography.Text>;
        const { item: probe, target, testedAtMs } = entry;
        const testedTime = formatEpochMillis(testedAtMs, timeZone);

        if (probe.status === "ok" && probe.rtt_ms !== null) {
          const tip = `${targetLabels[target]} · HTTP ${probe.http_status ?? "200"}\n${testedTime}`;
          return (
            <Tooltip title={<span style={{ whiteSpace: "pre-line" }}>{tip}</span>}>
              <span className="fx-refresh-inline">
                <Tag color="success">可用</Tag>
                <Tag color={latencyColor(probe.rtt_ms)} className="fx-mono">{probe.rtt_ms} ms</Tag>
              </span>
            </Tooltip>
          );
        }

        const label = probe.status === "timeout" ? "超时" : "不可用";
        const color = probe.status === "timeout" ? "warning" : "error";
        const tip = [
          probe.diagnostic ? `${probe.diagnostic.message}（${probe.diagnostic.code}）` : "代理出口探测失败。",
          `${targetLabels[target]} · ${testedTime}`,
        ].join("\n");
        return (
          <Tooltip title={<span style={{ whiteSpace: "pre-line" }}>{tip}</span>}>
            <Tag color={color}>{label}</Tag>
          </Tooltip>
        );
      },
    },
    {
      title: "引用",
      width: 68,
      render: (_, item) => {
        const count = inboundRefs.filter((ref) => ref.to_name === item.name).length;
        return <Tag color={count > 0 ? "blue" : undefined}>{count}</Tag>;
      },
    },
    {
      title: "操作",
      width: 148,
      align: "center",
      render: (_, item) => (
        <span className="fx-table-actions">
          <Tooltip title="测试代理出口">
            <Button
              type="text"
              aria-label={`测试代理 ${item.name}`}
              loading={testingNames.has(item.name)}
              icon={<Zap size={15} />}
              onClick={() => probeMutation.mutate([item.name])}
            />
          </Tooltip>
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
    const prevName = editing === "create" ? null : editing.name;
    const change: Schemas["ConfigChange"] = editing === "create"
      ? { module: "outbound", change: { action: "create", value } }
      : { module: "outbound", change: { action: "update", original_name: editing.name, value } };
    mutation.save(change, () => {
      setProbeResults((prev) => {
        const next = { ...prev };
        if (prevName) delete next[prevName];
        delete next[values.name];
        return next;
      });
      setEditing(null);
    });
  };

  return (
    <PageFrame
      title="代理配置"
      actions={
        <Space size={8} wrap>
          <Select
            id="proxy-probe-target"
            size="small"
            aria-label="代理测速目标"
            style={{ width: 146 }}
            value={probeTarget}
            options={TARGET_OPTIONS}
            onChange={(value) => setProbeTarget(value)}
          />
          <Button
            icon={<Zap size={14} />}
            loading={probeMutation.isPending}
            disabled={!query.data || proxies.length === 0}
            onClick={() => probeMutation.mutate(undefined)}
          >
            全部测试
          </Button>
          <Button
            type="primary"
            icon={<Plus size={16} />}
            disabled={!query.data}
            onClick={() => setEditing("create")}
          >
            添加代理
          </Button>
        </Space>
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
            scroll={{ x: 860 }}
            locale={{ emptyText: search ? "没有匹配的代理" : "尚未配置代理" }}
          />
        </div>
      ) : null}
      <ConfigFormDrawer
        open={editing !== null}
        title={editing === "create" ? "添加代理" : "编辑代理"}
        onDelete={editing && editing !== "create" ? () => setDeleting(editing.name) : undefined}
        footerExtra={
          editing && editing !== "create" ? (
            <Tooltip title={dirty ? "请先保存修改后再测速" : "测试当前已保存的代理出口"}>
              <Button
                size="small"
                icon={<Zap size={13} />}
                disabled={dirty}
                loading={testingNames.has(editing.name)}
                onClick={() => probeMutation.mutate([editing.name])}
              >
                测试此代理
              </Button>
            </Tooltip>
          ) : undefined
        }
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
