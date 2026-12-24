import { Alert, Button, Modal, Space, Tag } from "antd";
import { Trash2 } from "lucide-react";
import { useNavigate } from "react-router-dom";
import type { components } from "@/shared/api/generated-v2";
import { getSafeErrorMessage } from "@/shared/api/errors";
import { useConfigSave } from "@/shared/config/hooks";

type Schemas = components["schemas"];
type DeletableModule = "listener" | "upstreams" | "strategy" | "hosts" | "outbound" | "rule_set" | "clients";
type ResourceReference = Schemas["ConfigRead"]["inbound_references"][number];

const MODULE_LABELS: Record<Schemas["ConfigModule"], string> = {
  listener: "监听入口",
  upstreams: "DNS 上游",
  strategy: "分流策略",
  hosts: "Hosts",
  outbound: "代理",
  rule_set: "规则集",
  clients: "客户端",
  dns: "DNS 配置",
  statistics: "数据保留",
  logs: "日志",
};

const MODULE_PATHS: Partial<Record<Schemas["ConfigModule"], string>> = {
  listener: "/listeners",
  upstreams: "/upstreams",
  strategy: "/strategies",
  hosts: "/hosts",
  outbound: "/proxies",
  rule_set: "/rule-sets",
  clients: "/clients",
};

export interface SafeDeleteModalProps {
  open: boolean;
  module: DeletableModule;
  itemName: string | null;
  inboundReferences: ResourceReference[];
  onClose: () => void;
  onDeleted?: () => void;
}

/** 安全删除影响确认弹窗：存在入站引用时阻止删除并列出引用来源，无引用时二次确认后提交 delete 变更。 */
export function SafeDeleteModal({
  open,
  module,
  itemName,
  inboundReferences,
  onClose,
  onDeleted,
}: SafeDeleteModalProps) {
  const navigate = useNavigate();
  const mutation = useConfigSave();
  const refs = itemName ? inboundReferences.filter((ref) => ref.to_name === itemName) : [];
  const blocked = refs.length > 0;
  const label = MODULE_LABELS[module];

  const handleDelete = () => {
    if (!itemName || blocked) return;
    const change = {
      module,
      change: { action: "delete", name: itemName },
    } as Schemas["ConfigChange"];
    mutation.save(change, () => {
      onClose();
      onDeleted?.();
    });
  };

  return (
    <Modal
      open={open && itemName !== null}
      title={`删除${label}`}
      width={460}
      centered
      destroyOnHidden
      onCancel={() => {
        if (!mutation.isPending) {
          mutation.reset();
          onClose();
        }
      }}
      footer={
        blocked ? (
          <Button type="primary" onClick={onClose}>关闭</Button>
        ) : (
          <Space>
            <Button disabled={mutation.isPending} onClick={onClose}>取消</Button>
            <Button
              danger
              type="primary"
              icon={<Trash2 size={15} aria-hidden="true" />}
              loading={mutation.isPending}
              onClick={handleDelete}
            >
              确认删除
            </Button>
          </Space>
        )
      }
    >
      <div className="fx-delete-body">
        {mutation.error ? (
          <Alert type="error" showIcon title={getSafeErrorMessage(mutation.error)} />
        ) : null}
        {blocked ? (
          <>
            <Alert
              type="error"
              showIcon
              title={`无法删除 ${itemName} · 仍有 ${refs.length} 处引用`}
            />
            <div className="fx-ref-chip-list">
              {refs.map((ref, idx) => {
                const targetPath = MODULE_PATHS[ref.from_module];
                return (
                  <Tag
                    key={`${ref.from_module}-${ref.from_name}-${ref.path}-${idx}`}
                    color="blue"
                    className={targetPath ? "fx-ref-chip-link" : undefined}
                    onClick={
                      targetPath
                        ? () => {
                            onClose();
                            navigate(targetPath);
                          }
                        : undefined
                    }
                  >
                    {MODULE_LABELS[ref.from_module]}: {ref.from_name}
                  </Tag>
                );
              })}
            </div>
          </>
        ) : (
          <Alert
            type="warning"
            showIcon
            title={`确认删除 ${itemName}？删除后立即从运行态和配置文件移除。`}
          />
        )}
      </div>
    </Modal>
  );
}
