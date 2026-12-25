import { useEffect, useMemo, useRef, useState } from "react";
import { Alert, Button, Input, Segmented, Switch, Tag, Tooltip } from "antd";
import { Plus, Trash2 } from "lucide-react";
import {
  classifyIp,
  hasJsonOnlyFeatures,
  normalizeHostDomain,
  parseHostsText,
  serializeHostEntries,
  type HostEntryItem,
  type HostsFormat,
} from "@/shared/config/hosts-editor-model";

export interface StructuredHostsEditorProps {
  id?: string;
  value?: string;
  onChange?: (next: string) => void;
  format: HostsFormat;
  "aria-invalid"?: boolean | "true" | "false";
}

type ViewMode = "visual" | "raw";

let uiIdSeq = 1;
function nextUiId(): string {
  uiIdSeq += 1;
  return `ui-host-${uiIdSeq}`;
}

/**
 * 解析后的结构化 Hosts 编辑器（兼容 Form.Item 受控契约 value / onChange）。
 * - 支持按主机行添加、删除、单条启停（JSON）与 A / AAAA / CNAME 结构化防错；
 * - 存量文本存在语法错误时自动切入「原始文本」保留草稿，修正后可切回可视化模式。
 */
export function StructuredHostsEditor({
  id,
  value = "",
  onChange,
  format,
  "aria-invalid": ariaInvalid,
}: StructuredHostsEditorProps) {
  const [viewMode, setViewMode] = useState<ViewMode>(() => {
    const parsed = parseHostsText(value, format);
    return parsed.ok ? "visual" : "raw";
  });
  const [entries, setEntries] = useState<HostEntryItem[]>(() => {
    const parsed = parseHostsText(value, format);
    return parsed.ok ? parsed.entries : [];
  });
  const [hasComments, setHasComments] = useState<boolean>(() => {
    const parsed = parseHostsText(value, format);
    return parsed.ok ? parsed.hasComments : false;
  });
  const [parseError, setParseError] = useState<string | null>(() => {
    const parsed = parseHostsText(value, format);
    return parsed.ok ? null : parsed.error;
  });

  const [filter, setFilter] = useState("");
  const [newDomain, setNewDomain] = useState("");
  const [newMode, setNewMode] = useState<"ip" | "cname">("ip");
  const [newTarget, setNewTarget] = useState("");
  const [addError, setAddError] = useState<string | null>(null);
  const [addingIpFor, setAddingIpFor] = useState<string | null>(null);
  const [extraIpInput, setExtraIpInput] = useState("");
  const [extraIpError, setExtraIpError] = useState<string | null>(null);

  const lastEmittedRef = useRef<string | undefined>(value);
  const prevFormatRef = useRef<HostsFormat>(format);
  const userChosenModeRef = useRef(false);

  // 外部重置 value（例如抽屉重新打开加载另一条配置）时同步本地解析态
  useEffect(() => {
    if (value === lastEmittedRef.current) return;
    lastEmittedRef.current = value;
    userChosenModeRef.current = false;
    const parsed = parseHostsText(value, format);
    if (parsed.ok) {
      setEntries(parsed.entries);
      setHasComments(parsed.hasComments);
      setParseError(null);
      setViewMode("visual");
    } else {
      setParseError(parsed.error);
      setViewMode("raw");
    }
  }, [value, format]);

  // 切换存储格式（hosts <-> json）时同步处理
  useEffect(() => {
    if (prevFormatRef.current === format) return;
    prevFormatRef.current = format;
    if (format === "hosts" && newMode === "cname") {
      setNewMode("ip");
    }
    if (viewMode === "visual") {
      // 可视化模式下自动按新格式重新序列化（若存在仅 JSON 特性则保留 entries 供用户修正）
      if (format === "json" || !hasJsonOnlyFeatures(entries)) {
        const serialized = serializeHostEntries(entries, format);
        lastEmittedRef.current = serialized;
        onChange?.(serialized);
      }
    } else {
      const parsed = parseHostsText(value, format);
      setParseError(parsed.ok ? null : parsed.error);
      if (parsed.ok) {
        setEntries(parsed.entries);
        setHasComments(parsed.hasComments);
        // 抽屉首次挂载回填 format（如从默认 hosts 切换为 json）且用户未主动切到原始文本时，自动进入可视化模式。
        if (!userChosenModeRef.current) {
          setViewMode("visual");
        }
      }
    }
  }, [format, viewMode, entries, value, onChange, newMode]);

  const emitEntries = (nextEntries: HostEntryItem[]) => {
    setEntries(nextEntries);
    setParseError(null);
    const serialized = serializeHostEntries(nextEntries, format);
    lastEmittedRef.current = serialized;
    onChange?.(serialized);
  };

  const handleModeSwitch = (nextMode: ViewMode) => {
    if (nextMode === viewMode) return;
    if (nextMode === "visual") {
      const parsed = parseHostsText(value, format);
      if (!parsed.ok) {
        setParseError(parsed.error);
        return;
      }
      userChosenModeRef.current = true;
      setEntries(parsed.entries);
      setHasComments(parsed.hasComments);
      setParseError(null);
      setViewMode("visual");
    } else {
      userChosenModeRef.current = true;
      setViewMode("raw");
    }
  };

  const handleAddHost = () => {
    setAddError(null);
    const domain = normalizeHostDomain(newDomain);
    if (!domain) {
      setAddError("域名格式无效（支持 *.example.com 通配前缀）");
      return;
    }
    if (entries.some((item) => item.domain === domain)) {
      setAddError(`域名 ${domain} 已存在`);
      return;
    }

    if (newMode === "cname" && format === "json") {
      const target = normalizeHostDomain(newTarget);
      if (!target) {
        setAddError("CNAME 目标域名格式无效");
        return;
      }
      emitEntries([
        { id: nextUiId(), domain, enabled: true, mode: "cname", ipv4: [], ipv6: [], cname: target },
        ...entries,
      ]);
    } else {
      const tokens = newTarget.split(/[\s,，]+/).map((t) => t.trim()).filter(Boolean);
      if (tokens.length === 0) {
        setAddError("请输入至少一个 IPv4 或 IPv6 地址");
        return;
      }
      const ipv4: string[] = [];
      const ipv6: string[] = [];
      for (const token of tokens) {
        const kind = classifyIp(token);
        if (kind === "ipv4") {
          if (!ipv4.includes(token)) ipv4.push(token);
        } else if (kind === "ipv6") {
          if (!ipv6.includes(token)) ipv6.push(token);
        } else {
          setAddError(`无效的 IP 地址：${token}`);
          return;
        }
      }
      emitEntries([
        { id: nextUiId(), domain, enabled: true, mode: "ip", ipv4, ipv6, cname: "" },
        ...entries,
      ]);
    }

    setNewDomain("");
    setNewTarget("");
  };

  const handleRemoveEntry = (entryId: string) => {
    emitEntries(entries.filter((item) => item.id !== entryId));
  };

  const handleToggleEnabled = (entryId: string, checked: boolean) => {
    emitEntries(entries.map((item) => (item.id === entryId ? { ...item, enabled: checked } : item)));
  };

  const handleRemoveIp = (entryId: string, kind: "ipv4" | "ipv6", ip: string) => {
    const next = entries
      .map((item) => {
        if (item.id !== entryId) return item;
        const ipv4 = kind === "ipv4" ? item.ipv4.filter((v) => v !== ip) : item.ipv4;
        const ipv6 = kind === "ipv6" ? item.ipv6.filter((v) => v !== ip) : item.ipv6;
        return { ...item, ipv4, ipv6 };
      })
      .filter((item) => item.mode === "cname" || item.ipv4.length + item.ipv6.length > 0);
    emitEntries(next);
  };

  const handleConfirmExtraIp = (entryId: string) => {
    const trimmed = extraIpInput.trim();
    const kind = classifyIp(trimmed);
    if (!kind) {
      setExtraIpError("请输入合法的 IPv4 或 IPv6 地址");
      return;
    }
    const next = entries.map((item) => {
      if (item.id !== entryId) return item;
      if (kind === "ipv4") {
        return item.ipv4.includes(trimmed) ? item : { ...item, ipv4: [...item.ipv4, trimmed] };
      }
      return item.ipv6.includes(trimmed) ? item : { ...item, ipv6: [...item.ipv6, trimmed] };
    });
    emitEntries(next);
    setAddingIpFor(null);
    setExtraIpInput("");
    setExtraIpError(null);
  };

  const recordCount = useMemo(
    () => entries.reduce((sum, item) => sum + (item.mode === "cname" ? 1 : item.ipv4.length + item.ipv6.length), 0),
    [entries],
  );

  const visibleEntries = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return entries;
    return entries.filter((item) =>
      `${item.domain} ${item.ipv4.join(" ")} ${item.ipv6.join(" ")} ${item.cname}`.toLowerCase().includes(q),
    );
  }, [entries, filter]);

  const jsonOnlyWarning = format === "hosts" && viewMode === "visual" && hasJsonOnlyFeatures(entries);

  return (
    <div className="fx-hosts-wb">
      <div className="fx-hosts-wb-head">
        <Tag className="fx-mono">{entries.length} 主机 · {recordCount} 记录</Tag>
        <div className="fx-hosts-wb-tools">
          {viewMode === "visual" && entries.length > 0 ? (
            <Input
              size="small"
              allowClear
              style={{ width: 156 }}
              value={filter}
              placeholder="筛选域名或 IP"
              onChange={(event) => setFilter(event.target.value)}
            />
          ) : null}
          <Segmented
            size="small"
            value={viewMode}
            options={[
              { label: "可视化", value: "visual" },
              { label: "原始文本", value: "raw" },
            ]}
            onChange={(mode) => handleModeSwitch(mode as ViewMode)}
          />
        </div>
      </div>

      {jsonOnlyWarning ? (
        <Alert
          type="warning"
          banner
          title="Hosts 行格式不支持 CNAME 或单条禁用，请移除相关条目或切回 JSON 格式。"
        />
      ) : null}

      {hasComments && viewMode === "visual" ? (
        <Alert
          type="info"
          banner
          title="检测到注释行；可视化保存将按标准格式重写，需保留注释请切至「原始文本」。"
        />
      ) : null}

      {viewMode === "raw" ? (
        <div className="fx-hosts-raw-wrap">
          {parseError ? (
            <Alert
              type="warning"
              showIcon
              style={{ marginBottom: 8 }}
              title={`无法解析为可视化列表：${parseError}`}
            />
          ) : null}
          <Input.TextArea
            id={id}
            aria-invalid={ariaInvalid}
            value={value}
            autoSize={{ minRows: 8, maxRows: 16 }}
            spellCheck={false}
            placeholder={
              format === "json"
                ? '{\n  "first.example": { "A": ["192.0.2.1"] },\n  "second.example": { "AAAA": ["2001:db8::1"] }\n}'
                : "192.0.2.1 example.test"
            }
            onChange={(event) => {
              const next = event.target.value;
              lastEmittedRef.current = next;
              onChange?.(next);
              const parsed = parseHostsText(next, format);
              setParseError(parsed.ok ? null : parsed.error);
              if (parsed.ok) {
                setEntries(parsed.entries);
                setHasComments(parsed.hasComments);
              }
            }}
          />
        </div>
      ) : (
        <>
          <div className="fx-hosts-quick-add">
            <Input
              id={id}
              aria-label="主机域名"
              className="fx-mono"
              value={newDomain}
              placeholder="域名，如 nas.home.lan"
              onChange={(event) => setNewDomain(event.target.value)}
              onPressEnter={(event) => {
                event.preventDefault();
                handleAddHost();
              }}
            />
            <Segmented
              size="small"
              value={newMode}
              options={[
                { label: "IP", value: "ip" },
                { label: "CNAME", value: "cname", disabled: format === "hosts" },
              ]}
              onChange={(mode) => {
                setNewMode(mode as "ip" | "cname");
                setAddError(null);
              }}
            />
            <Input
              aria-label={newMode === "cname" ? "CNAME 目标域名" : "IP 地址"}
              className="fx-mono"
              value={newTarget}
              placeholder={newMode === "cname" ? "目标域名，如 target.lan" : "IPv4 / IPv6（逗号分隔）"}
              onChange={(event) => setNewTarget(event.target.value)}
              onPressEnter={(event) => {
                event.preventDefault();
                handleAddHost();
              }}
            />
            <Button type="primary" icon={<Plus size={14} />} onClick={handleAddHost}>
              添加
            </Button>
            {addError ? <div className="fx-hosts-quick-error">{addError}</div> : null}
          </div>

          <div className="fx-hosts-list">
            {visibleEntries.length === 0 ? (
              <div className="fx-hosts-empty">
                {entries.length === 0 ? "尚未添加主机映射" : "没有匹配的主机"}
              </div>
            ) : (
              visibleEntries.map((entry) => (
                <div key={entry.id} className={`fx-hosts-row${entry.enabled ? "" : " is-disabled"}`}>
                  <Tooltip title={format === "hosts" ? "仅 JSON 格式支持单条禁用" : undefined}>
                    <Switch
                      size="small"
                      checked={entry.enabled}
                      disabled={format === "hosts"}
                      aria-label={`启用主机 ${entry.domain}`}
                      onChange={(checked) => handleToggleEnabled(entry.id, checked)}
                    />
                  </Tooltip>
                  <div className="fx-hosts-domain">
                    <Tooltip title={entry.domain}>
                      <span className="fx-hosts-domain-text fx-mono">{entry.domain}</span>
                    </Tooltip>
                    {entry.domain.startsWith("*.") ? <Tag color="geekblue">通配</Tag> : null}
                  </div>
                  <div className="fx-hosts-records">
                    {entry.mode === "cname" ? (
                      <span className="fx-hosts-rec-chip fx-mono">
                        <span className="fx-hosts-rec-tag fx-hosts-rec-cname">CNAME</span>
                        {entry.cname}
                      </span>
                    ) : (
                      <>
                        {entry.ipv4.map((ip) => (
                          <span key={`a-${ip}`} className="fx-hosts-rec-chip fx-mono">
                            <span className="fx-hosts-rec-tag fx-hosts-rec-a">A</span>
                            {ip}
                            <button
                              type="button"
                              className="fx-hosts-rec-rm"
                              aria-label={`移除 ${entry.domain} 的 ${ip}`}
                              onClick={() => handleRemoveIp(entry.id, "ipv4", ip)}
                            >
                              ×
                            </button>
                          </span>
                        ))}
                        {entry.ipv6.map((ip) => (
                          <span key={`aaaa-${ip}`} className="fx-hosts-rec-chip fx-mono">
                            <span className="fx-hosts-rec-tag fx-hosts-rec-aaaa">AAAA</span>
                            {ip}
                            <button
                              type="button"
                              className="fx-hosts-rec-rm"
                              aria-label={`移除 ${entry.domain} 的 ${ip}`}
                              onClick={() => handleRemoveIp(entry.id, "ipv6", ip)}
                            >
                              ×
                            </button>
                          </span>
                        ))}
                        {addingIpFor === entry.id ? (
                          <span className="fx-hosts-add-ip-inline">
                            <Input
                              size="small"
                              className="fx-mono"
                              style={{ width: 146 }}
                              status={extraIpError ? "error" : undefined}
                              value={extraIpInput}
                              placeholder="IPv4 或 IPv6"
                              onChange={(event) => {
                                setExtraIpInput(event.target.value);
                                setExtraIpError(null);
                              }}
                              onPressEnter={(event) => {
                                event.preventDefault();
                                handleConfirmExtraIp(entry.id);
                              }}
                            />
                            <Button size="small" type="primary" onClick={() => handleConfirmExtraIp(entry.id)}>
                              确定
                            </Button>
                            <Button
                              size="small"
                              onClick={() => {
                                setAddingIpFor(null);
                                setExtraIpInput("");
                                setExtraIpError(null);
                              }}
                            >
                              取消
                            </Button>
                          </span>
                        ) : (
                          <Button
                            size="small"
                            type="text"
                            aria-label={`为 ${entry.domain} 追加 IP`}
                            onClick={() => {
                              setAddingIpFor(entry.id);
                              setExtraIpInput("");
                              setExtraIpError(null);
                            }}
                          >
                            + IP
                          </Button>
                        )}
                      </>
                    )}
                  </div>
                  <Tooltip title="删除此主机">
                    <Button
                      type="text"
                      danger
                      aria-label={`删除主机 ${entry.domain}`}
                      icon={<Trash2 size={15} />}
                      onClick={() => handleRemoveEntry(entry.id)}
                    />
                  </Tooltip>
                </div>
              ))
            )}
          </div>
        </>
      )}
    </div>
  );
}
