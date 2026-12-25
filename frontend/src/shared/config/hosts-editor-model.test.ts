import { describe, expect, it } from "vitest";
import {
  classifyIp,
  hasJsonOnlyFeatures,
  normalizeHostDomain,
  parseHostsText,
  serializeHostEntries,
  summarizeHostsContent,
} from "./hosts-editor-model";
import { extractResourceFilename } from "./resource-location";

describe("hosts-editor-model", () => {
  it("解析标准 hosts 行并按域名聚合 IPv4/IPv6 与注释提示", () => {
    const res = parseHostsText(
      "# 局域网\n192.168.1.10 NAS.Home.LAN. router.lan\nfd00::10 nas.home.lan\n",
      "hosts",
    );
    expect(res.ok).toBe(true);
    if (!res.ok) return;
    expect(res.hasComments).toBe(true);
    expect(res.entries).toHaveLength(2);
    expect(res.entries[0]).toMatchObject({
      domain: "nas.home.lan",
      enabled: true,
      mode: "ip",
      ipv4: ["192.168.1.10"],
      ipv6: ["fd00::10"],
    });
    expect(serializeHostEntries(res.entries, "hosts")).toBe(
      "192.168.1.10 nas.home.lan\nfd00::10 nas.home.lan\n192.168.1.10 router.lan",
    );
  });

  it("解析与序列化 JSON（A/AAAA/CNAME/enable）并拦截冲突与非法类型", () => {
    const raw = JSON.stringify({
      "*.dev.lan": { A: ["192.168.1.20", "192.168.1.21"] },
      "git.lan": { CNAME: "nas.lan" },
      "old.lan": { enable: false, AAAA: "fd00::99" },
    });
    const res = parseHostsText(raw, "json");
    expect(res.ok).toBe(true);
    if (!res.ok) return;
    expect(hasJsonOnlyFeatures(res.entries)).toBe(true);
    expect(summarizeHostsContent(raw, "json")).toBe("3 主机 · 4 记录");
    const roundtrip = parseHostsText(serializeHostEntries(res.entries, "json"), "json");
    expect(roundtrip.ok).toBe(true);

    const conflict = parseHostsText('{"a.lan":{"A":"1.1.1.1","CNAME":"b.lan"}}', "json");
    expect(conflict.ok).toBe(false);
    const unsupported = parseHostsText('{"a.lan":{"MX":"mail.lan"}}', "json");
    expect(unsupported.ok).toBe(false);
  });

  it("校验域名通配与 IP 分类规则（支持下划线域名与纯禁用条目）", () => {
    expect(normalizeHostDomain("*.Example.COM.")).toBe("*.example.com");
    expect(normalizeHostDomain("_acme-challenge.example.com")).toBe("_acme-challenge.example.com");
    expect(normalizeHostDomain("my_nas.lan")).toBe("my_nas.lan");
    expect(normalizeHostDomain("*")).toBeNull();
    expect(normalizeHostDomain("*.a.*.com")).toBeNull();
    expect(classifyIp("192.168.0.1")).toBe("ipv4");
    expect(classifyIp("2001:db8::1")).toBe("ipv6");
    expect(classifyIp("999.1.1.1")).toBeNull();

    const disabledOnly = parseHostsText('{"paused.lan":{"enable":false}}', "json");
    expect(disabledOnly.ok).toBe(true);
  });
});

describe("extractResourceFilename", () => {
  it("从远程 URL 与 Windows/POSIX 路径提取末尾文件名", () => {
    expect(extractResourceFilename("https://cdn.example.com/rules/geosite.dat?v=2#top", "remote")).toBe("geosite.dat");
    expect(extractResourceFilename("https://rules.example.com/", "remote")).toBe("rules.example.com");
    expect(extractResourceFilename("./rules/company/internal-domains.json", "file")).toBe("internal-domains.json");
    expect(extractResourceFilename("C:\\fluxdns\\rules\\ad.yaml", "file")).toBe("ad.yaml");
  });
});
