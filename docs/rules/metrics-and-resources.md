# 实时指标、规则集与 Hosts 交互规范

> 文档状态：有效
>
> 适用范围：FluxDNS 实时服务指标暖机口径、规则集解析与覆盖度标注、Hosts 编辑体验基线
>
> 关联文档：[文档维护规则](documentation-maintenance.md) · [Management 设计](../architecture/management.md) · [前端页面实现](../implementation/frontend/pages.md)

本文档固化 FluxDNS 在实时指标暖机、规则集宽松加载以及 Hosts 可视化编辑方面的长期产品与工程约定，后续迭代必须遵守。

## 1. 实时服务指标与 10 秒统一暖机

1. **统一暖机门槛**：进程实时指标的暖机阈值统一为 **10 秒**（`METRICS_WARMUP_SECONDS = 10`）。
   - `qps`、`rpm`、`online_clients` 以及前端滚动 RPM 趋势，仅在进程已观测时长不足 10 秒时返回 `reason: "warmup"`（并附当前 `observed_seconds`）；
   - 满 10 秒后立即切换为可用态，速率指标按实际已观测秒数 `elapsed.min(window)` 归一化计算，不再要求等待满 60 秒或满 10 分钟才展示数值。
2. **延迟指标即时出数与 `no_samples` 隔离**：
   - 客户端平均响应时间（`client_avg_response_ms` / `client_avg_response_10m_ms`）与上游平均响应时间（`upstream_avg_response_ms` / `upstream_avg_response_10m_ms`）只要窗口内存在至少 1 条有效响应样本即刻输出均值；
   - 窗口内暂无样本时，仅前 10 秒可返回 `warmup`，超过 10 秒后必须返回 `no_samples`（`observed_seconds: null`），前端展示为「暂无样本」，**严禁将长时间无样本伪装为 `暖机中 · XXXXs` 或填零为 `0 ms`**。
3. **全协议入站埋点一致**：UDP、TCP 与 DoH（以及后续新增 DNS 入站协议）必须在同一接纳与写回完成边界统一调用 `record_request` 与 `record_client_response`，禁止某一传输协议漏记端到端耗时。

## 2. 规则集解析、刷新与覆盖度标注

1. **JSON 规则集宽松解析**：JSON 格式规则集只严格校验文件是否为合法 JSON 语法，不校验内容字段白名单；加载时仅提取系统支持的域名规则类型（`domain`、`domain_suffix`、`domain_keyword`、`domain_regex`），不支持的规则类型、未知字段、非法单条或不支持的高级正则语法一律忽略并记录告警计数，禁止单条不兼容规则阻断整份规则集加载。
2. **正则分组支持与安全预算**：`CompiledRegex` 支持有界分组与分支（`(...)`、`(?:...)`、`|`），同时受嵌套深度、程序指令数与匹配步数上限约束，防止 ReDoS。
3. **全量 / 忽略部分显式标注**：所有规则集（`const` / `file` / `remote`）编译后均须在运行时元数据中保留 `loaded_rules` 与 `ignored_entries`，并通过 `ModuleRuntime` 投影 `load_coverage: "full" | "partial"`；前端规则集列表必须明确标明该规则集是「全量」加载还是「忽略部分」，并在悬停提示给出具体已加载与忽略数量。
4. **手动刷新与定时调度分离**：定时刷新受 `begin_due` 周期与失败退避约束；手动触发刷新使用 `begin_force` 跳过周期与退避窗口，但严格保留 single-flight 并发互斥（并发冲突返回 `RESOURCE_REFRESH_BUSY`，不记失败）。启动直接复用有效本地缓存属于正常恢复，不得记为拉取失败回退。

## 3. Hosts 可视化编辑默认风格

1. **默认可视化模式**：内联 Hosts（Hosts 页与上游 Hosts）及本地文件型 Hosts（`type: "file"`）打开编辑抽屉时，只要内容可解析，**必须默认以可视化模式打开**；仅当存量文本存在语法错误时降级为「原始文本」并保留草稿供修正。
2. **本地文件型 Hosts 在线编辑安全边界**：在线读写接口仅按配置中的资源名 `name` 寻址，禁止客户端传入任意路径、拒绝符号链接、限制在线编辑字节上限（512 KiB），写盘前必须先经 `HostsIndex` 完整解析校验与磁盘哈希冲突检查，原子落盘后立即强制热刷新生效。
