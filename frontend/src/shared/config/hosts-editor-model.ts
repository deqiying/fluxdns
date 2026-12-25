import { hostsJsonError } from "@/modules/upstreams/hosts-json";

export type HostsFormat = "hosts" | "json";

export interface HostEntryItem {
  id: string;
  domain: string;
  enabled: boolean;
  mode: "ip" | "cname";
  ipv4: string[];
  ipv6: string[];
  cname: string;
}

export type ParseHostsResult =
  | {
      ok: true;
      entries: HostEntryItem[];
      hasComments: boolean;
    }
  | {
      ok: false;
      error: string;
    };

let seq = 1;
function nextEntryId(): string {
  seq += 1;
  return `host-${seq}`;
}

export function isValidIpv4(value: string): boolean {
  const parts = value.split(".");
  if (parts.length !== 4) return false;
  return parts.every((part) => {
    if (!/^(0|[1-9]\d{0,2})$/.test(part)) return false;
    const num = Number(part);
    return num >= 0 && num <= 255;
  });
}

export function isValidIpv6(value: string): boolean {
  if (!value.includes(":") || value.length > 45) return false;
  if (value.includes(":::")) return false;
  const halves = value.split("::");
  if (halves.length > 2) return false;

  const parseGroups = (part: string): string[] | null => {
    if (!part) return [];
    const groups = part.split(":");
    const result: string[] = [];
    for (let i = 0; i < groups.length; i += 1) {
      const g = groups[i];
      if (i === groups.length - 1 && g.includes(".")) {
        if (!isValidIpv4(g)) return null;
        result.push("0", "0");
      } else if (/^[0-9a-fA-F]{1,4}$/.test(g)) {
        result.push(g);
      } else {
        return null;
      }
    }
    return result;
  };

  const left = parseGroups(halves[0]);
  if (!left) return false;
  if (halves.length === 1) return left.length === 8;
  const right = parseGroups(halves[1]);
  if (!right) return false;
  return left.length + right.length < 8;
}

export function classifyIp(value: string): "ipv4" | "ipv6" | null {
  const trimmed = value.trim();
  if (isValidIpv4(trimmed)) return "ipv4";
  if (isValidIpv6(trimmed)) return "ipv6";
  return null;
}

/** 对齐后端 CanonicalDomain::parse：去尾点、小写、支持单层 `*.` 前缀通配与合法 DNS 标签字符（含 `_`），拒绝裸 `*` 与中段通配。 */
export function normalizeHostDomain(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 253) return null;
  const withoutWild = trimmed.startsWith("*.") ? trimmed.slice(2) : trimmed;
  if (!withoutWild || withoutWild.includes("*")) return null;
  const normalized = trimmed.replace(/\.+$/, "").toLowerCase();
  if (!normalized || normalized === "*" || normalized === "*.") return null;

  const labels = (normalized.startsWith("*.") ? normalized.slice(2) : normalized).split(".");
  if (labels.some((label) => !label || label.length > 63 || !/^[a-z0-9_](?:[a-z0-9_-]*[a-z0-9_])?$/i.test(label))) {
    return null;
  }
  return normalized;
}

/** 解析现有 Hosts 文本为结构化主机条目；保留首次出现顺序并校验后端契约。 */
export function parseHostsText(text: string, format: HostsFormat): ParseHostsResult {
  const trimmed = text.trim();
  if (!trimmed) {
    return { ok: true, entries: [], hasComments: false };
  }
  return format === "json" ? parseJsonHosts(trimmed) : parseLineHosts(text);
}

function parseLineHosts(text: string): ParseHostsResult {
  const lines = text.split(/\r?\n/);
  const byDomain = new Map<string, HostEntryItem>();
  let hasComments = false;

  for (let i = 0; i < lines.length; i += 1) {
    const rawLine = lines[i];
    const hashIdx = rawLine.indexOf("#");
    if (hashIdx !== -1) hasComments = true;
    const content = (hashIdx === -1 ? rawLine : rawLine.slice(0, hashIdx)).trim();
    if (!content) continue;

    const tokens = content.split(/\s+/);
    const ipToken = tokens[0];
    const ipKind = classifyIp(ipToken);
    if (!ipKind) {
      return { ok: false, error: `第 ${i + 1} 行 IP 地址无效：${ipToken}` };
    }
    if (tokens.length < 2) {
      return { ok: false, error: `第 ${i + 1} 行缺少主机域名。` };
    }
    for (let j = 1; j < tokens.length; j += 1) {
      const domain = normalizeHostDomain(tokens[j]);
      if (!domain) {
        return { ok: false, error: `第 ${i + 1} 行域名无效：${tokens[j]}` };
      }
      let entry = byDomain.get(domain);
      if (!entry) {
        entry = {
          id: nextEntryId(),
          domain,
          enabled: true,
          mode: "ip",
          ipv4: [],
          ipv6: [],
          cname: "",
        };
        byDomain.set(domain, entry);
      }
      if (ipKind === "ipv4") {
        if (!entry.ipv4.includes(ipToken)) entry.ipv4.push(ipToken);
      } else if (!entry.ipv6.includes(ipToken)) {
        entry.ipv6.push(ipToken);
      }
    }
  }

  return { ok: true, entries: Array.from(byDomain.values()), hasComments };
}

function parseJsonHosts(text: string): ParseHostsResult {
  const syntaxError = hostsJsonError(text);
  if (syntaxError) return { ok: false, error: syntaxError };

  const parsed = JSON.parse(text) as Record<string, unknown>;
  const byDomain = new Map<string, HostEntryItem>();

  for (const [rawDomain, rawEntry] of Object.entries(parsed)) {
    const domain = normalizeHostDomain(rawDomain);
    if (!domain) {
      return { ok: false, error: `域名格式无效：${rawDomain}` };
    }
    if (!rawEntry || typeof rawEntry !== "object" || Array.isArray(rawEntry)) {
      return { ok: false, error: `主机 ${rawDomain} 的记录定义必须是对象。` };
    }
    const obj = rawEntry as Record<string, unknown>;
    let enabled = true;
    const ipv4: string[] = [];
    const ipv6: string[] = [];
    const cnames: string[] = [];

    for (const [rawKey, rawVal] of Object.entries(obj)) {
      if (rawKey === "enable") {
        if (typeof rawVal !== "boolean") {
          return { ok: false, error: `主机 ${rawDomain} 的 enable 字段必须是布尔值。` };
        }
        enabled = rawVal;
        continue;
      }
      const key = rawKey.toUpperCase();
      const values = typeof rawVal === "string"
        ? [rawVal]
        : Array.isArray(rawVal) && rawVal.every((v) => typeof v === "string")
          ? (rawVal as string[])
          : null;
      if (!values) {
        return { ok: false, error: `主机 ${rawDomain} 的 ${rawKey} 记录值必须是字符串或字符串数组。` };
      }

      if (key === "A") {
        for (const v of values) {
          if (!isValidIpv4(v.trim())) return { ok: false, error: `主机 ${rawDomain} 的 A 记录 IPv4 无效：${v}` };
          if (!ipv4.includes(v.trim())) ipv4.push(v.trim());
        }
      } else if (key === "AAAA") {
        for (const v of values) {
          if (!isValidIpv6(v.trim())) return { ok: false, error: `主机 ${rawDomain} 的 AAAA 记录 IPv6 无效：${v}` };
          if (!ipv6.includes(v.trim())) ipv6.push(v.trim());
        }
      } else if (key === "CNAME") {
        for (const v of values) {
          const target = normalizeHostDomain(v);
          if (!target) return { ok: false, error: `主机 ${rawDomain} 的 CNAME 目标无效：${v}` };
          if (!cnames.includes(target)) cnames.push(target);
        }
      } else {
        return { ok: false, error: `主机 ${rawDomain} 包含不支持的记录类型：${rawKey}（仅支持 A、AAAA、CNAME）。` };
      }
    }

    if (cnames.length > 0 && (ipv4.length > 0 || ipv6.length > 0)) {
      return { ok: false, error: `主机 ${rawDomain} 不能同时配置 CNAME 与 A/AAAA 记录。` };
    }
    if (cnames.length > 1) {
      return { ok: false, error: `主机 ${rawDomain} 仅允许配置一条 CNAME 记录。` };
    }
    if (enabled && cnames.length === 0 && ipv4.length === 0 && ipv6.length === 0) {
      return { ok: false, error: `主机 ${rawDomain} 至少需要一条 A、AAAA 或 CNAME 记录。` };
    }

    byDomain.set(domain, {
      id: nextEntryId(),
      domain,
      enabled,
      mode: cnames.length > 0 ? "cname" : "ip",
      ipv4,
      ipv6,
      cname: cnames[0] ?? "",
    });
  }

  return { ok: true, entries: Array.from(byDomain.values()), hasComments: false };
}

/** 检查当前条目是否包含仅 JSON 格式支持的字段（CNAME 或单条禁用）。 */
export function hasJsonOnlyFeatures(entries: HostEntryItem[]): boolean {
  return entries.some((entry) => entry.mode === "cname" || !entry.enabled);
}

/** 将结构化条目序列化为后端可解析的标准 JSON 或 Hosts 行文本。 */
export function serializeHostEntries(entries: HostEntryItem[], format: HostsFormat): string {
  if (entries.length === 0) return "";
  if (format === "json") {
    const out: Record<string, Record<string, unknown>> = {};
    for (const entry of entries) {
      const rec: Record<string, unknown> = {};
      if (!entry.enabled) rec.enable = false;
      if (entry.mode === "cname") {
        rec.CNAME = entry.cname;
      } else {
        if (entry.ipv4.length === 1) rec.A = entry.ipv4[0];
        else if (entry.ipv4.length > 1) rec.A = entry.ipv4;
        if (entry.ipv6.length === 1) rec.AAAA = entry.ipv6[0];
        else if (entry.ipv6.length > 1) rec.AAAA = entry.ipv6;
      }
      out[entry.domain] = rec;
    }
    return JSON.stringify(out, null, 2);
  }

  const lines: string[] = [];
  for (const entry of entries) {
    if (!entry.enabled || entry.mode === "cname") continue;
    for (const ip of [...entry.ipv4, ...entry.ipv6]) {
      lines.push(`${ip} ${entry.domain}`);
    }
  }
  return lines.join("\n");
}

/** 为列表页生成准确的主机数与记录数摘要，避免对 JSON 误报物理换行数。 */
export function summarizeHostsContent(text: string, format: HostsFormat): string {
  const parsed = parseHostsText(text, format);
  if (parsed.ok) {
    const hosts = parsed.entries.length;
    const records = parsed.entries.reduce(
      (sum, entry) => sum + (entry.mode === "cname" ? 1 : entry.ipv4.length + entry.ipv6.length),
      0,
    );
    return `${hosts} 主机 · ${records} 记录`;
  }
  const lines = text.split(/\r?\n/).filter(Boolean).length;
  return `${lines} 行`;
}
