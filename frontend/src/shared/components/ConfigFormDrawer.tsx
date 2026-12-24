import type { ReactNode } from "react";
import { App, Button, Drawer, Segmented, Space, type FormInstance } from "antd";
import { Save, Trash2 } from "lucide-react";
import type { ApiFieldError } from "@/shared/api/errors";
import type { ConfigModule } from "@/shared/config/api";
import { ConfigFormFeedback } from "./ConfigFormModal";

type FieldPath = (string | number)[];

export interface DrawerTabOption {
  label: string;
  value: string;
}

export interface ConfigFormDrawerProps<Values> {
  open: boolean;
  title: string;
  badge?: string;
  dirty: boolean;
  busy?: boolean;
  /** default=560px，wide=740px（用于分流策略、DoH 监听等复合结构）。 */
  layout?: "default" | "wide";
  tabs?: DrawerTabOption[];
  activeTab?: string;
  onTabChange?: (tab: string) => void;
  tabExtra?: ReactNode;
  footerExtra?: ReactNode;
  onDelete?: () => void;
  deleteLabel?: string;
  error?: unknown;
  configDigest?: string;
  moduleDigest?: string;
  form?: FormInstance<Values>;
  module?: ConfigModule;
  fieldAliases?: Readonly<Record<string, string>>;
  mapField?: (field: ApiFieldError, path: FieldPath) => FieldPath | undefined;
  children: ReactNode;
  onCancel: () => void;
  onSubmit: () => void;
}

/**
 * 统一右侧结构化配置编辑抽屉：吸顶标题 + 可选内部分段 Tab + 吸底保存/删除栏。
 * 与原 ConfigFormModal 共享 ConfigFormFeedback，保持字段错误映射与非阻断摘要提示一致。
 */
export function ConfigFormDrawer<Values>({
  open,
  title,
  badge,
  dirty,
  busy = false,
  layout = "default",
  tabs,
  activeTab,
  onTabChange,
  tabExtra,
  footerExtra,
  onDelete,
  deleteLabel = "删除",
  error,
  configDigest,
  moduleDigest,
  form,
  module,
  fieldAliases,
  mapField,
  children,
  onCancel,
  onSubmit,
}: ConfigFormDrawerProps<Values>) {
  const { modal } = App.useApp();
  const requestClose = () => {
    if (busy) return;
    if (!dirty) {
      onCancel();
      return;
    }
    modal.confirm({
      title: "放弃未保存的修改？",
      content: "当前草稿尚未保存。",
      okText: "放弃修改",
      cancelText: "继续编辑",
      okButtonProps: { danger: true },
      onOk: onCancel,
    });
  };

  return (
    <Drawer
      className={`fx-form-drawer${layout === "wide" ? " fx-form-drawer-wide" : ""}`}
      open={open}
      size={layout === "wide" ? 740 : 560}
      destroyOnHidden
      keyboard={!busy}
      mask={{ closable: !busy }}
      closable={{ placement: "end", disabled: busy }}
      onClose={requestClose}
      title={title}
      extra={badge ? <span className="fx-pill fx-pill-blue">{badge}</span> : undefined}
      footer={
        <div className="fx-drawer-footer">
          <div className="fx-drawer-footer-left">
            {onDelete ? (
              <Button danger type="text" icon={<Trash2 size={15} aria-hidden="true" />} disabled={busy} onClick={onDelete}>
                {deleteLabel}
              </Button>
            ) : null}
            {footerExtra}
            {dirty ? <span className="fx-dirty-dot">未保存</span> : null}
          </div>
          <Space>
            <Button disabled={busy} onClick={requestClose}>取消</Button>
            <Button
              type="primary"
              icon={<Save size={15} aria-hidden="true" />}
              loading={busy}
              disabled={busy}
              onClick={onSubmit}
            >
              保存
            </Button>
          </Space>
        </div>
      }
    >
      {tabs && tabs.length > 0 && activeTab && onTabChange ? (
        <div className="fx-drawer-tabbar">
          <Segmented
            size="small"
            value={activeTab}
            options={tabs}
            onChange={(value) => onTabChange(String(value))}
          />
          {tabExtra}
        </div>
      ) : null}
      <div className="fx-drawer-body">
        <ConfigFormFeedback
          open={open}
          error={error}
          form={form}
          module={module}
          fieldAliases={fieldAliases}
          mapField={mapField}
          configDigest={configDigest}
          moduleDigest={moduleDigest}
        />
        {children}
      </div>
    </Drawer>
  );
}
