import type { components } from "@/shared/api/generated-v2";
import { InfoTip } from "@/shared/components/InfoTip";

type QueryEcs = components["schemas"]["QueryEcs"];
type EcsValue = components["schemas"]["EcsValue"];
type EcsExchange = components["schemas"]["EcsExchange"];
type EcsCacheMatch = components["schemas"]["EcsCacheMatch"];
type EcsCacheMatchMember = components["schemas"]["EcsCacheMatchMember"];

const sourceLabels = { default: "默认", global: "全局", upstream: "上游", client: "客户端", strategy: "策略", rule: "规则" };
const valueLabels = { client_ecs: "请求携带", client_ip: "客户端地址", custom: "自定义", none: "未携带" };
const reasonLabels = {
  cache_hit: "命中缓存", local_answer: "本地应答", single_flight: "共享请求", not_started: "未启动",
  not_observed: "未观察", no_selected_response: "无可靠选中应答", deadline: "观测超时", budget: "容量限制",
};

/** 只格式化记录事实，不按客户端地址、配置或响应 Scope 推导子网。 */
export function formatEcsValue(value: EcsValue): string {
  switch (value.state) {
    case "present": return `${value.cidr} · Scope /${value.scope_prefix}`;
    case "absent": return "未携带 ECS";
    case "invalid": return "无效 ECS";
    case "unrecorded": return "未记录";
  }
}

export function formatCacheMatch(match: EcsCacheMatch | null): string | null {
  if (!match) return null;
  switch (match.kind) {
    case "covering": return `覆盖匹配 ${match.cidr}`;
    case "exact": return `精确匹配 ${match.cidr}`;
    case "no_ecs": return "无 ECS 桶";
    case "members": return "异构成员组合匹配";
  }
}

function cacheLookupCidr(match: EcsCacheMatch | null): string | null {
  if (!match) return null;
  if (match.kind === "covering" || match.kind === "exact") {
    return match.lookup_cidr ?? null;
  }
  return null;
}

function cacheMatchMembers(match: EcsCacheMatch | null): EcsCacheMatchMember[] {
  if (!match || match.kind !== "members") return [];
  return match.members ?? [];
}

/** 刷新与前台交换独立呈现；命中缓存时优先突出实际缓存 ECS 匹配维度。 */
export function formatEcsSummary(ecs?: QueryEcs | null): { primary: string; secondary: string } {
  if (!ecs) return { primary: "未记录", secondary: "" };
  const refreshObserved = ecs.refresh?.state === "observed";
  const exchange = refreshObserved ? ecs.refresh! : ecs.upstream;
  const cache = formatCacheMatch(ecs.cache_match);
  const lookupCidr = cacheLookupCidr(ecs.cache_match);

  if (exchange.state === "observed") {
    const query = exchange.query;
    const primary = query.state === "present" ? query.cidr : formatEcsValue(query);
    const source = exchange.policy.mode === "disabled"
      ? `${sourceLabels[exchange.policy.source]}禁用`
      : `${valueLabels[exchange.policy.value_source]} · ${sourceLabels[exchange.policy.source]}`;
    const scope = exchange.response.state === "present" ? ` · 响应 Scope /${exchange.response.scope_prefix}` : "";
    return { primary: `${primary} · ${source}`, secondary: `${refreshObserved ? "后台刷新使用" : "用于上游请求"}${scope}${cache ? ` · ${cache}` : ""}` };
  }
  if (exchange.state === "unrecorded") return { primary: "未记录", secondary: reasonLabels[exchange.reason] };

  if (exchange.reason === "cache_hit" && cache) {
    const primary = lookupCidr && ecs.cache_match && "cidr" in ecs.cache_match && lookupCidr !== ecs.cache_match.cidr
      ? `查找 ${lookupCidr} → ${cache}`
      : cache;
    const secondary = ecs.cache_match?.kind === "members"
      ? "命中缓存 · 上游组各成员 ECS 不同，按组合精确匹配"
      : "命中缓存 · 本次未请求上游";
    return { primary, secondary };
  }

  const primary = exchange.reason === "local_answer" ? "不适用"
    : exchange.reason === "single_flight" ? "本次未独立请求上游" : "本次未发送";
  return { primary, secondary: [reasonLabels[exchange.reason], cache].filter(Boolean).join(" · ") };
}

function MemberEcsChips({ members }: { members: EcsCacheMatchMember[] }) {
  if (members.length === 0) return null;
  return (
    <div className="query-ecs-members" aria-label="异构成员 ECS 组合">
      {members.map((member) => (
        <span key={member.upstream_leaf_name} className="query-ecs-member-chip fx-mono">
          <b>{member.upstream_leaf_name}</b>
          <span>{member.cidr ?? "无 ECS"}</span>
        </span>
      ))}
    </div>
  );
}

export function QueryEcsSummary({ ecs }: { ecs?: QueryEcs | null }) {
  const summary = formatEcsSummary(ecs);
  const members = cacheMatchMembers(ecs?.cache_match ?? null);
  return (
    <section className="query-ecs-summary" aria-label="ECS 摘要">
      <div className="query-ecs-summary-head">
        <strong>ECS</strong>
        {ecs?.cache_match ? <span className="fx-pill fx-pill-teal">参与缓存键匹配</span> : null}
      </div>
      <div className="query-ecs-summary-primary fx-mono">{summary.primary}</div>
      {summary.secondary ? <small className="query-ecs-summary-secondary">{summary.secondary}</small> : null}
      <MemberEcsChips members={members} />
    </section>
  );
}

function ExchangeDiagnostic({ label, exchange }: { label: string; exchange: EcsExchange }) {
  if (exchange.state !== "observed") {
    return (
      <div className="fx-qd-kv">
        <span className="fx-qd-k">{label}</span>
        <span className="fx-qd-v">{exchange.state === "not_sent" ? "未发送" : "未记录"} · {reasonLabels[exchange.reason]}</span>
      </div>
    );
  }
  return (
    <div className="query-ecs-exchange">
      <div className="query-ecs-exchange-title">{label}</div>
      <div className="fx-qd-kv">
        <span className="fx-qd-k">上游请求 ECS</span>
        <span className="fx-qd-v fx-mono">{formatEcsValue(exchange.query)}</span>
      </div>
      <div className="fx-qd-kv">
        <span className="fx-qd-k">上游应答 ECS</span>
        <span className="fx-qd-v fx-mono">{formatEcsValue(exchange.response)}</span>
      </div>
      <div className="fx-qd-kv">
        <span className="fx-qd-k">配置来源</span>
        <span className="fx-qd-v">{sourceLabels[exchange.policy.source]} · {exchange.policy.mode} · {exchange.policy.value_source}</span>
      </div>
      {exchange.policy.mode === "client_or_custom" ? (
        <div className="fx-qd-kv">
          <span className="fx-qd-k">回退语义</span>
          <span className="fx-qd-v">请求 ECS 优先，自定义兜底 · {exchange.policy.value_source === "client_ecs" ? "使用合法请求 ECS" : "使用自定义回退地址"}</span>
        </div>
      ) : null}
      <div className="fx-qd-kv">
        <span className="fx-qd-k">实际 leaf</span>
        <span className="fx-qd-v fx-mono">{exchange.upstream_leaf_name}</span>
      </div>
    </div>
  );
}

export function QueryEcsDiagnostics({ ecs }: { ecs?: QueryEcs | null }) {
  if (!ecs) {
    return (
      <section className="query-ecs-diagnostics" aria-label="ECS 诊断">
        <div className="fx-qd-kv">
          <span className="fx-qd-k">ECS</span>
          <span className="fx-qd-v">未记录</span>
        </div>
      </section>
    );
  }
  const lookupCidr = cacheLookupCidr(ecs.cache_match);
  const members = cacheMatchMembers(ecs.cache_match);
  return (
    <section className="query-ecs-diagnostics" aria-label="ECS 诊断">
      <div className="fx-qd-kv">
        <span className="fx-qd-k">
          客户端入站 ECS
          <InfoTip title="客户端发给 FluxDNS 的原始 DNS 请求报文中自带的 EDNS Client Subnet，并非缓存条目或服务端按客户端 IP 推导的结果" />
        </span>
        <span className="fx-qd-v fx-mono">{formatEcsValue(ecs.request)}</span>
      </div>
      {lookupCidr ? (
        <div className="fx-qd-kv">
          <span className="fx-qd-k">缓存查找 ECS</span>
          <span className="fx-qd-v fx-mono">{lookupCidr}</span>
        </div>
      ) : null}
      <div className="fx-qd-kv">
        <span className="fx-qd-k">缓存命中匹配</span>
        <span className="fx-qd-v fx-mono">{formatCacheMatch(ecs.cache_match) ?? "无缓存匹配"}</span>
      </div>
      {members.length > 0 ? (
        <div className="fx-qd-kv">
          <span className="fx-qd-k">成员 ECS 组合</span>
          <span className="fx-qd-v"><MemberEcsChips members={members} /></span>
        </div>
      ) : null}
      <ExchangeDiagnostic label="本次上游" exchange={ecs.upstream} />
      {ecs.refresh ? (
        <ExchangeDiagnostic label="后台刷新" exchange={ecs.refresh} />
      ) : (
        <div className="fx-qd-kv">
          <span className="fx-qd-k">后台刷新</span>
          <span className="fx-qd-v">无关联刷新</span>
        </div>
      )}
    </section>
  );
}
