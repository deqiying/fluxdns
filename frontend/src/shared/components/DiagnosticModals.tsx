import { useEffect, useState } from "react";
import { useMutation } from "@tanstack/react-query";
import { Alert, Button, Input, Modal, Select, Space, Tag } from "antd";
import { Play, Zap } from "lucide-react";
import {
  simulateRoute,
  testUpstream,
  type RouteSimulateResult,
  type UpstreamTestResult,
} from "@/shared/api/diagnostics";
import { getSafeErrorMessage } from "@/shared/api/errors";
import { useConfigSummary } from "@/shared/config/hooks";

const QTYPE_OPTIONS = ["A", "AAAA", "HTTPS", "CNAME", "TXT", "MX", "SRV"].map((value) => ({ label: value, value }));

const RULE_KIND_LABELS: Record<RouteSimulateResult["matched_rule"]["kind"], string> = {
  listener_hosts: "监听 Hosts",
  hosts: "策略 Hosts",
  rule_set: "规则集",
  default: "默认上游",
};

const ECS_MODE_LABELS: Record<RouteSimulateResult["effective_ecs"]["mode"], string> = {
  disabled: "禁用",
  client: "客户端地址",
  custom: "自定义",
  client_or_custom: "优先/兜底",
};

export function RouteSimulateModal({
  open,
  defaultListener,
  onClose,
}: {
  open: boolean;
  defaultListener?: string;
  onClose: () => void;
}) {
  const summary = useConfigSummary();
  const [qname, setQname] = useState("example.com");
  const [qtype, setQtype] = useState("A");
  const [listener, setListener] = useState<string | undefined>(defaultListener);
  const [clientInput, setClientInput] = useState("");
  const mutation = useMutation({ mutationFn: simulateRoute });

  useEffect(() => {
    if (open) {
      mutation.reset();
      if (defaultListener) setListener(defaultListener);
    }
  }, [open, defaultListener]);

  const listenerNames = summary.data?.modules.find((m) => m.module === "listener")?.names ?? [];

  const handleRun = () => {
    const trimmed = qname.trim();
    if (!trimmed) return;
    const client = clientInput.trim();
    const isIp = client.includes(".") || client.includes(":");
    mutation.mutate({
      qname: trimmed,
      qtype,
      ...(listener ? { listener } : {}),
      ...(client ? (isIp ? { client_ip: client } : { client_id: client }) : {}),
    });
  };

  const result = mutation.data;

  return (
    <Modal
      open={open}
      title="路由模拟"
      width={580}
      centered
      destroyOnHidden
      onCancel={onClose}
      footer={
        <Space>
          <Button onClick={onClose}>关闭</Button>
          <Button type="primary" icon={<Play size={14} aria-hidden="true" />} loading={mutation.isPending} onClick={handleRun}>
            运行
          </Button>
        </Space>
      }
    >
      <div className="fx-diag-stack">
        <div className="fx-diag-grid-sim">
          <Input
            value={qname}
            placeholder="测试域名（如 api.github.com）"
            onChange={(e) => setQname(e.target.value)}
            onPressEnter={handleRun}
          />
          <Select value={qtype} options={QTYPE_OPTIONS} onChange={setQtype} />
          <Select
            allowClear
            value={listener}
            placeholder="监听入口"
            options={listenerNames.map((name) => ({ label: name, value: name }))}
            onChange={(value) => setListener(value)}
          />
          <Input
            value={clientInput}
            placeholder="客户端 IP 或 ID"
            onChange={(e) => setClientInput(e.target.value)}
            onPressEnter={handleRun}
          />
        </div>

        {mutation.error ? (
          <Alert type="error" showIcon title={getSafeErrorMessage(mutation.error)} />
        ) : null}

        {result ? (
          <div className="fx-diag-result">
            <div className="fx-diag-step">
              <span>1. 监听 / 客户端</span>
              <span className="fx-mono">
                {result.listener} · {result.client.name ?? "默认"}{result.client.source !== "none" ? ` (${result.client.source.toUpperCase()})` : ""}
              </span>
            </div>
            <div className="fx-diag-step">
              <span>2. 策略</span>
              <span className="fx-mono">{result.strategy}</span>
            </div>
            <div className="fx-diag-step fx-diag-step-hit">
              <span>3. 命中</span>
              <span className="fx-mono">
                {RULE_KIND_LABELS[result.matched_rule.kind]}
                {result.matched_rule.ordinal ? ` #${result.matched_rule.ordinal}` : ""}
                {result.matched_rule.resource ? ` · ${result.matched_rule.resource}` : ""}
                {result.target_upstream ? ` → ${result.target_upstream}` : ""}
              </span>
            </div>
            <div className="fx-diag-pills">
              <Tag color={result.effective_cache.enabled ? "green" : "default"}>
                缓存: {result.effective_cache.enabled ? (result.effective_cache.optimistic ? "乐观" : "启用") : "禁用"}
              </Tag>
              <Tag>
                TTL: {result.effective_ttl.enabled ? `${result.effective_ttl.min ?? "0s"} ~ ${result.effective_ttl.max ?? "不限"}` : "默认"}
              </Tag>
              <Tag color="cyan">
                ECS: {ECS_MODE_LABELS[result.effective_ecs.mode]}{result.effective_ecs.custom_ip ? ` ${result.effective_ecs.custom_ip}` : ""}
              </Tag>
              <Tag>{result.duration_us} us</Tag>
            </div>
          </div>
        ) : null}
      </div>
    </Modal>
  );
}

export function UpstreamTestModal({
  open,
  defaultUpstream,
  onClose,
}: {
  open: boolean;
  defaultUpstream?: string;
  onClose: () => void;
}) {
  const summary = useConfigSummary();
  const upstreamNames = summary.data?.modules.find((m) => m.module === "upstreams")?.names ?? [];
  const [upstreamName, setUpstreamName] = useState<string>(defaultUpstream ?? "");
  const [qname, setQname] = useState("example.com");
  const [qtype, setQtype] = useState("A");
  const mutation = useMutation({ mutationFn: testUpstream });

  useEffect(() => {
    if (!open) return;
    mutation.reset();
    if (defaultUpstream) {
      setUpstreamName(defaultUpstream);
    } else if (!upstreamName && upstreamNames.length > 0) {
      setUpstreamName(upstreamNames[0]);
    }
  }, [open, defaultUpstream, upstreamNames.join(",")]);

  const handleRun = () => {
    if (!upstreamName) return;
    mutation.mutate({
      upstream_name: upstreamName,
      qname: qname.trim() || "example.com",
      qtype,
    });
  };

  const result: UpstreamTestResult | undefined = mutation.data;

  return (
    <Modal
      open={open}
      title="上游测速"
      width={520}
      centered
      destroyOnHidden
      onCancel={onClose}
      footer={
        <Space>
          <Button onClick={onClose}>关闭</Button>
          <Button type="primary" icon={<Zap size={14} aria-hidden="true" />} loading={mutation.isPending} disabled={!upstreamName} onClick={handleRun}>
            开始测速
          </Button>
        </Space>
      }
    >
      <div className="fx-diag-stack">
        <div className="fx-diag-grid-probe">
          <Select
            showSearch
            value={upstreamName || undefined}
            placeholder="选择上游或上游组"
            options={upstreamNames.map((name) => ({ label: name, value: name }))}
            onChange={setUpstreamName}
          />
          <Input value={qname} placeholder="example.com" onChange={(e) => setQname(e.target.value)} onPressEnter={handleRun} />
          <Select value={qtype} options={QTYPE_OPTIONS} onChange={setQtype} />
        </div>

        {mutation.error ? (
          <Alert type="error" showIcon title={getSafeErrorMessage(mutation.error)} />
        ) : null}

        {result ? (
          <div className="fx-diag-result">
            {result.items.map((item) => (
              <div key={item.name} className="fx-probe-row">
                <div>
                  <div className="fx-mono fx-probe-name">
                    {item.name} <Tag>{item.kind.toUpperCase()}</Tag>
                  </div>
                  <div className="fx-probe-meta fx-mono">
                    {item.status === "ok"
                      ? `${item.rcode ?? "NOERROR"}${item.answers.length > 0 ? ` · ${item.answers[0].data}` : " · 空应答"}`
                      : item.diagnostic?.message ?? "探测失败"}
                  </div>
                </div>
                <Tag color={item.status === "ok" ? (item.rtt_ms < 80 ? "green" : "orange") : "red"} className="fx-mono">
                  {item.status === "ok" ? `${item.rtt_ms} ms` : item.status === "timeout" ? "超时" : "失败"}
                </Tag>
              </div>
            ))}
          </div>
        ) : null}
      </div>
    </Modal>
  );
}
