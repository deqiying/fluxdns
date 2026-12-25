import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Button, Form, Input, InputNumber, Select, Switch, Tag } from "antd";
import { KeyRound, Pencil } from "lucide-react";
import type { components } from "@/shared/api/generated-v2";
import { ChangePasswordModal } from "@/shared/components/ChangePasswordModal";
import { ConfigFormDrawer } from "@/shared/components/ConfigFormDrawer";
import { InfoTip } from "@/shared/components/InfoTip";
import { PageFrame } from "@/shared/components/PageFrame";
import { PageState } from "@/shared/components/PageState";
import { useConfigSave, useConfigModule, useConfigState } from "@/shared/config/hooks";
import { configKeys } from "@/shared/config/query-keys";
import { getSystemConfig } from "./api";

type Schemas = components["schemas"];
type Logs = Schemas["Logs"];

function deriveMetricsLogPath(logPath: string): string {
  const idx = Math.max(logPath.lastIndexOf("/"), logPath.lastIndexOf("\\"));
  if (idx < 0) return "metrics.log";
  return `${logPath.slice(0, idx + 1)}metrics.log`;
}

export function SystemSettingsPage() {
  const systemQuery = useQuery({ queryKey: configKeys.system, queryFn: ({ signal }) => getSystemConfig(signal) });
  const logsQuery = useConfigModule("logs");
  const mutation = useConfigSave();
  const state = useConfigState();
  const [form] = Form.useForm<Logs>();
  const [editing, setEditing] = useState<Logs | null>(null);
  const [passwordOpen, setPasswordOpen] = useState(false);
  const [dirty, setDirty] = useState(false);
  const logs = logsQuery.data?.values.find((item) => item.module === "logs")?.value;

  useEffect(() => {
    if (!editing) return;
    mutation.reset();
    setDirty(false);
    form.resetFields();
    form.setFieldsValue(editing);
  }, [editing, form]);

  const submit = (value: Logs) => {
    const payload: Logs = {
      enable: value.enable,
      level: value.level,
      path: value.path,
      ...(typeof value.retention_days === "number" ? { retention_days: value.retention_days } : {}),
    };
    mutation.save({ module: "logs", change: payload }, () => setEditing(null));
  };

  const error = systemQuery.error ?? logsQuery.error;
  return (
    <PageFrame title="系统配置">
      <PageState
        loading={systemQuery.isLoading || logsQuery.isLoading}
        error={error}
        hasData={!!systemQuery.data && !!logsQuery.data}
        onRetry={() => { void systemQuery.refetch(); void logsQuery.refetch(); }}
      />
      {systemQuery.data && logs && logsQuery.data ? (
        <div className="fx-card-grid">
          <section className="fx-card">
            <div className="fx-card-head">
              <h3>工作路径<InfoTip text="启动配置文件中的只读路径" /></h3>
              <Tag>只读</Tag>
            </div>
            <div className="fx-kv-row"><span className="fx-kv-k fx-mono">work.path</span><span className="fx-kv-v fx-mono">{systemQuery.data.work_path}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k fx-mono">rules.path</span><span className="fx-kv-v fx-mono">{systemQuery.data.rules_path}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k fx-mono">database.path</span><span className="fx-kv-v fx-mono">{systemQuery.data.database_path}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k fx-mono">records.path</span><span className="fx-kv-v fx-mono">{systemQuery.data.records_path}</span></div>
          </section>

          <section className="fx-card">
            <div className="fx-card-head">
              <h3>WebUI 监听<InfoTip text="启动配置中的只读管理面入口" /></h3>
              <Tag>只读</Tag>
            </div>
            <div className="fx-kv-row"><span className="fx-kv-k">状态</span><span className="fx-kv-v"><Tag color={systemQuery.data.webui_enabled ? "green" : "default"}>{systemQuery.data.webui_enabled ? "启用" : "禁用"}</Tag></span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">地址</span><span className="fx-kv-v fx-mono">{systemQuery.data.webui_address}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">端口</span><span className="fx-kv-v fx-mono">{systemQuery.data.webui_port}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">公开来源</span><span className="fx-kv-v fx-mono">{systemQuery.data.public_origin ?? "未配置"}</span></div>
          </section>

          <section className="fx-card">
            <div className="fx-card-head">
              <h3>日志<InfoTip text="修改后立即重载日志输出" /></h3>
              <Button size="small" icon={<Pencil size={14} />} onClick={() => setEditing(logs)}>编辑日志</Button>
            </div>
            <div className="fx-kv-row"><span className="fx-kv-k">状态</span><span className="fx-kv-v"><Tag color={logs.enable ? "green" : "default"}>{logs.enable ? "启用" : "禁用"}</Tag></span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">级别</span><span className="fx-kv-v fx-mono">{logs.level}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">文件</span><span className="fx-kv-v fx-mono">{logs.path}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">指标文件</span><span className="fx-kv-v fx-mono">{deriveMetricsLogPath(logs.path)}</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">归档保留</span><span className="fx-kv-v">{logs.retention_days != null ? `${logs.retention_days} 天` : "不自动清理"}</span></div>
          </section>

          <section className="fx-card">
            <div className="fx-card-head">
              <h3>管理账户安全</h3>
              <Button size="small" icon={<KeyRound size={14} />} onClick={() => setPasswordOpen(true)}>修改密码</Button>
            </div>
            <div className="fx-kv-row"><span className="fx-kv-k">哈希算法</span><span className="fx-kv-v fx-mono">Argon2id</span></div>
            <div className="fx-kv-row"><span className="fx-kv-k">会话策略</span><span className="fx-kv-v">改密后撤销其他端会话</span></div>
          </section>
        </div>
      ) : null}

      <ConfigFormDrawer
        open={editing !== null}
        title="编辑日志"
        dirty={dirty}
        busy={mutation.isPending}
        error={mutation.error}
        form={form}
        module="logs"
        configDigest={state.data?.config_digest}
        moduleDigest={logsQuery.data?.state.config_digest}
        onCancel={() => setEditing(null)}
        onSubmit={() => form.submit()}
      >
        <Form form={form} layout="vertical" requiredMark="optional" onValuesChange={() => setDirty(true)} onFinish={submit}>
          <Form.Item name="enable" label="启用日志" valuePropName="checked"><Switch /></Form.Item>
          <Form.Item name="level" label="日志级别" rules={[{ required: true }]}><Select options={["trace", "debug", "info", "warn", "error"].map((value) => ({ label: value, value }))} /></Form.Item>
          <Form.Item name="path" label="日志文件" rules={[{ required: true }, { max: 4096 }]}><Input /></Form.Item>
          <Form.Item name="retention_days" label="归档保留天数">
            <InputNumber min={1} max={3650} precision={0} style={{ width: "100%" }} placeholder="留空表示不自动清理" />
          </Form.Item>
        </Form>
      </ConfigFormDrawer>

      <ChangePasswordModal open={passwordOpen} onClose={() => setPasswordOpen(false)} />
    </PageFrame>
  );
}
