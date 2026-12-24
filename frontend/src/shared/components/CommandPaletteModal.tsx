import { useEffect, useMemo, useRef, useState } from "react";
import { Input, Modal, Tag, type InputRef } from "antd";
import { Play, Search, SunMoon, Zap } from "lucide-react";
import { useNavigate } from "react-router-dom";
import { managementRoutes } from "@/app/route-contract";
import { useTheme } from "@/app/theme";
import { useConfigSummary } from "@/shared/config/hooks";

interface CommandItem {
  key: string;
  label: string;
  badge: string;
  action: () => void;
}

const MODULE_TO_ROUTE: Record<string, { path: string; label: string }> = {
  listener: { path: "/listeners", label: "监听" },
  upstreams: { path: "/upstreams", label: "上游" },
  strategy: { path: "/strategies", label: "策略" },
  hosts: { path: "/hosts", label: "Hosts" },
  rule_set: { path: "/rule-sets", label: "规则集" },
  clients: { path: "/clients", label: "客户端" },
  outbound: { path: "/proxies", label: "代理" },
};

export function CommandPaletteModal({
  open,
  onClose,
  onOpenSimulate,
  onOpenProbe,
}: {
  open: boolean;
  onClose: () => void;
  onOpenSimulate: () => void;
  onOpenProbe: () => void;
}) {
  const navigate = useNavigate();
  const { isDark, toggle } = useTheme();
  const summary = useConfigSummary();
  const [query, setQuery] = useState("");
  const inputRef = useRef<InputRef>(null);

  useEffect(() => {
    if (open) {
      setQuery("");
      window.setTimeout(() => inputRef.current?.focus(), 40);
    }
  }, [open]);

  const items = useMemo<CommandItem[]>(() => {
    const list: CommandItem[] = [
      {
        key: "tool-simulate",
        label: "DNS 路由模拟",
        badge: "工具",
        action: () => { onClose(); onOpenSimulate(); },
      },
      {
        key: "tool-probe",
        label: "上游连通性测速",
        badge: "工具",
        action: () => { onClose(); onOpenProbe(); },
      },
      {
        key: "tool-theme",
        label: isDark ? "切换浅色主题" : "切换深色主题",
        badge: "外观",
        action: () => { toggle(); onClose(); },
      },
      ...managementRoutes.map((route) => ({
        key: `route-${route.path}`,
        label: route.title,
        badge: "页面",
        action: () => { navigate(route.path); onClose(); },
      })),
    ];
    for (const mod of summary.data?.modules ?? []) {
      const target = MODULE_TO_ROUTE[mod.module];
      if (!target) continue;
      for (const name of mod.names.slice(0, 20)) {
        list.push({
          key: `entity-${mod.module}-${name}`,
          label: name,
          badge: target.label,
          action: () => { navigate(target.path); onClose(); },
        });
      }
    }
    return list;
  }, [isDark, navigate, onClose, onOpenProbe, onOpenSimulate, summary.data, toggle]);

  const kw = query.trim().toLocaleLowerCase();
  const filtered = useMemo(
    () => (kw ? items.filter((item) => `${item.label} ${item.badge}`.toLocaleLowerCase().includes(kw)) : items.slice(0, 14)),
    [items, kw],
  );

  return (
    <Modal
      open={open}
      footer={null}
      closable={false}
      width={520}
      className="fx-cmdk-modal"
      styles={{ body: { padding: 0 } }}
      onCancel={onClose}
    >
      <div className="fx-cmdk-head">
        <Search size={15} aria-hidden="true" />
        <Input
          ref={inputRef}
          variant="borderless"
          value={query}
          placeholder="搜索页面、配置项或操作..."
          onChange={(e) => setQuery(e.target.value)}
          onPressEnter={() => filtered[0]?.action()}
        />
        <kbd className="fx-kbd">ESC</kbd>
      </div>
      <div className="fx-cmdk-list">
        {filtered.length === 0 ? (
          <div className="fx-cmdk-empty">无匹配项</div>
        ) : (
          filtered.map((item) => (
            <button key={item.key} type="button" className="fx-cmdk-item" onClick={item.action}>
              <span className="fx-cmdk-item-label">
                {item.key === "tool-simulate" ? <Play size={14} aria-hidden="true" /> : null}
                {item.key === "tool-probe" ? <Zap size={14} aria-hidden="true" /> : null}
                {item.key === "tool-theme" ? <SunMoon size={14} aria-hidden="true" /> : null}
                <span>{item.label}</span>
              </span>
              <Tag>{item.badge}</Tag>
            </button>
          ))
        )}
      </div>
    </Modal>
  );
}
