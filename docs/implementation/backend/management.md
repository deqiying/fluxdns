# Management 实现

> 文档状态：有效
>
> 适用范围：正式 Management listener、认证、配置写入、HTTP/WS 查询与内嵌资源接线
>
> 最后核对：2026-09-27（service metrics 逐秒趋势扩到 660 秒前瞻、WS 指标推送改为"订阅全量 + 每秒增量"的局部核对；CPU 字段沿用 2026-09-26 核对，P5 契约与旧路径退出沿用 2026-09-09 核对范围）
>
> 核对基线：`3f1a6be` 加本次工作树变更；本轮仅核对 service metrics 的趋势口径与指标推送协议，其余范围按原日期和基线解释
>
> 时间存储补充核对：2026-09-05，`43671f1685edcaf271d8e62c184a7f72f5a2cefe` 加业务时间迁移工作树；不扩大其他管理功能审计范围
>
> 2026-10-04 增量核对：`eb428f92cdc3acda836547107ef2f56f6d988249` 加本次工作树；范围限配置读取、搜索与 ECS 字段错误，不扩大历史验收结论
>
> 2026-11-06 增量核对：基线 `3d44dd4` 加本次工作树，范围限单次保存、无状态预览、文件操作和保留预览的新请求契约；旧批次结果不代表本次验证。
>
> 2026-11-08 错误传递增量核对：基线 `d208820` 加本次工作树，仅覆盖安全诊断、配置 operation 失败传递、资源限额与相关回归。
>
> 2026-11-10 ECS 增量核对：基线 `d7c7792f4c8c44961e4d004c74a29b53e225552d` 加工作树，仅覆盖解析记录 ECS 契约、统一投影、replay 与安全边界；其余内容沿历史日期。
>
> 2026-11-11 展示时区增量核对：基线 `2f41904` 加工作树，范围限日志与运行时共享时区及页面元数据；未重新验证既有 DNS/保留/发布验收。
>
> 2026-11-11 时区别名回归增量核对：基线 `27b2290` 加工作树，范围限时区数据库名称可用性与显式 TZ 的成功/降级测试；不扩大历史平台或发布验收结论。
>
> 2026-11-12 OpenWrt 时区增量核对：基线 `df5ea79` 加工作树，仅 UCI 展示时区读取、内嵌规则兜底和启动降级告警；不扩大 retention 或 OpenWrt 实机验收结论。
>
> 2026-11-13 内存分析增量核对：基线 `ddbc49b` 加工作树，范围限 OS 内存历史、规则载荷分析、生产模块计数与新 API；工程和平台证据见下方内存分析小节，不扩大历史验收结论。
>
> 2026-11-26 配置读写增量核对：基线 `be19359` 加工作树，重写入口、契约、诊断、配置状态、配置保存与磁盘操作、路由保护与首次用户写入各节；外部差异、配置事务与 2026-11-06 单次保存章节随实现删除。
>
> 2026-12-24 WebUI 配套 API 增量核对：新增列表项安全删除（`config::change` `Delete` + `writer::items` 空列表写回）、模块入站引用反查 `ConfigRead.inbound_references`、`GET /api/v2/config/summary`、`GET /api/v2/service/overview`、`POST /api/v2/diagnostics/route-simulate`、`POST /api/v2/diagnostics/upstream-test`、`POST /api/v2/resources/refresh` 与 `POST /api/v2/auth/change-password`；本轮完成 Rust 全量测试、Clippy、OpenAPI 契约测试与 `webui-embed` 构建，未做独立 live 进程/浏览器联合验收。
>
> 2026-12-25 实时延迟、同页报表与 Docker 详情库无数据修复增量核对：`ServiceMetrics` 与 WS `metrics_delta` 新增客户端/上游平均响应时间、上游 60s/10m 请求数与成功率及逐秒延迟趋势；新增进程内有界 [`RealtimeAnalytics`](../../../backend/src/management/analytics.rs) 支撑 `GET /api/v2/service/overview` 在 `resolve_log` 关闭、无落盘或存储降级时的自动回退；`GET /api/v2/service/overview` 扩展支持 `window=1h|24h|7d|30d`、`top`、`client_group`、`domain_tab`，返回客户端/域名排行、时段分布与 QTYPE/RCODE 分布并修正上游聚合仅计入真实 `source = 'upstream'` 记录；[`detail_shards.rs`](../../../backend/src/storage/detail_shards.rs) 升级日分片锁为 `RwLock`、修复 Docker/NAS 挂载下误判父级符号链接与 `nlink != 1` 以及 WAL 只读打开失败问题，并增加启动可写探针与失败节流告警。
>
> 2026-12-25 资源刷新日志与代理出口测速增量核对：在 [`RuntimeCoordinator`](../../../backend/src/runtime/coordinator.rs) 挂接进程级有界 [`ResourceRefreshHistory`](../../../backend/src/runtime/refresh_history.rs)（上限 200 条，跨热重载保留、不改动统计 SQLite schema），统一记录定时/手动/启动回退结果并同步投影至 `ModuleRuntime`（`last_refresh_status`/`last_refresh_at_ms`/`consecutive_failures`/`last_refresh_diagnostic`）与新增 `GET /api/v2/resources/refresh-logs`；新增 `POST /api/v2/diagnostics/outbound-test`（受 Bearer、Origin 与 `DiagnosticsGuard` 保护，仅接受已配置代理名称与服务端白名单探测目标预设，5s 超时、返回脱敏诊断与端到端延迟）。
>
> 2026-12-25 指标暖机、规则集宽松下载、文件型 Hosts 在线读写与 jemalloc 增量核对：补齐 [`service.rs`](../../../backend/src/service.rs) DoH 路径 `record_client_response` 埋点，[`metrics.rs`](../../../backend/src/management/metrics.rs) 统一 10 秒暖机门槛并引入 `no_samples`；[`rules.rs`](../../../backend/src/resource/rules.rs) 实现流式宽松 JSON 解析、`CompiledRegex` 分组分支支持与 `RuleLoadSummary`（投影至 `ModuleRuntime` 的 `load_coverage`/`loaded_rules`/`ignored_rules`）；[`orchestrator.rs`](../../../backend/src/resource/orchestrator.rs) 与 [`prepared.rs`](../../../backend/src/runtime/prepared.rs) 区分手动 `begin_force` 与定时 `begin_due`、放宽远程规则集全链路超时至 120s/130s 并开启 `reqwest/gzip` 与并发拉取；[`config_api.rs`](../../../backend/src/management/config_api.rs) 新增受写锁与哈希冲突保护的 `GET/POST /api/v2/hosts/{name}/content`；Linux 目标接入 `tikv-jemallocator`/`tikv-jemalloc-ctl`（`jemalloc-stats-v1`）并在启动准备结束后触发回收。
>
> 2026-12-25 在线客户端分页接口、缓存命中 ECS 查找明细与报表默认窗口增量核对：[`metrics.rs`](../../../backend/src/management/metrics.rs) 将 60s 在线映射升级为 `OnlineClientEntry`（保持 4096 上限与 10s 暖机口径），[`query.rs`](../../../backend/src/management/query.rs) 新增受 Bearer 保护的 `GET /api/v2/service/online-clients`（支持 `q` 搜索、`page`/`page_size` 分页及配置客户端名称实时投影）；[`ecs.rs`](../../../backend/src/dns/ecs.rs)、[`key.rs`](../../../backend/src/cache/key.rs) 与 [`policy.rs`](../../../backend/src/dns/policy.rs) 向后兼容地为 `EcsCacheMatch` 增加可选 `lookup_cidr` 与异构成员 `members` 明细（带 32 成员上限与 4096 字节 JSON 预算降级）；[`diagnostics.rs`](../../../backend/src/management/diagnostics.rs) 将 `GET /api/v2/service/overview` 默认窗口调整为 `1h`。

## 入口与生命周期

[`app::run_command`](../../../backend/src/app.rs) 在 DNS candidate 绑定、coordinator 和 DnsService 创建并挂接日志 owner 后调用 [`ManagementService::bind_with_config_store`](../../../backend/src/management/server.rs)。后者消费 v2 loader 原文建立的 ConfigStore 和 `service.control()`，调用 feature-aware 资源检查并要求 origin，创建 AuthState、SessionStore、配置写入 `ServiceHost`、领域 query service 与 EventServices，最后绑定提供 HTTP/WS 的独立 listener；不创建单库只读 pool。

`DnsService::attach_management` 持有管理状态并注册受监督 task。不是 DoH listener 的附加路由；`webui.enable: false` 不创建此链。`ManagementRuntime::reconcile_users` 只在实际认证内容（用户名与 password hash）改变时撤销 session，由 reload 显式调用；首用户 setup 直接替换认证状态而不撤销，普通配置变化或用户排序不撤销会话，`shutdown` 仍撤销会话。

P1 会话回归（2026-09-07）：`AuthState::replace` 按名称规范排序后比较用户名和 password hash，返回是否变化，不输出 hash。既有 setup/router 用例扩充覆盖内部首次写入、普通配置指纹变化、用户增加、顺序变化和密码 hash 改变，`management::` 18 项通过；测试文件转入 `_fluxdns/p1-management-auth/` 的独立用例目录并核对清理边界。此处是显式应用后的认证回报边界；正式 app watcher 已改为[仅提示观测](lifecycle.md#p1-仅提示文件观测2026-09-07)，不会调用 `reconcile_users`。该 P1 早期结果不代表完整管理面；v2 配置状态和浏览器全局提示现已接线，当前联合证据见验收入口。

## P0 v2 契约

目标字段权威为 [v2 OpenAPI](../../../frontend/openapi/management-api-v2.yaml)，Rust 类型及有界解码位于 [`management::contract`](../../../backend/src/management/contract.rs)。正式 router 已注册指标、配置读取、保存/重新加载/写入磁盘、保留、历史、WS ticket 和 events upgrade。HTTP 业务端点均受 Bearer 保护，写请求及 ticket 额外要求 Origin/Fetch Metadata；WS upgrade 使用下述单次 ticket 与精确 Origin。

严格变更类型位于 [`config::change`](../../../backend/src/config/change.rs)，本模块重用而不另建协议形状。变更应用、条目级写回、换代与写盘由 ConfigStore 提供，事实与验证边界见[配置参考](../configuration.md#配置读写与磁盘同步2026-11-26)；HTTP 接线见下文[配置保存与磁盘操作](#配置保存与磁盘操作2026-11-26)。

| 契约 | 已落实的内部能力 | 正式接线与剩余边界 |
| --- | --- | --- |
| 模块配置 | 重用配置 DTO，严格 tagged union；创建/更新/安全删除（`action: "delete"`，仍经完整依赖校验）；模块读取同时返回出站 `references` 与入站 `inbound_references`；客户端更新的 `client_id` 可选，缺省保留原值、显式提供时替换请求身份；系统只读投影不含 users/hash | `POST /config/save` 接受 1–128 项任意模块组合 |
| 汇总、诊断与改密 | `GET /config/summary`、`GET /service/overview`、`POST /diagnostics/route-simulate`、`POST /diagnostics/upstream-test`、`POST /resources/refresh`、`POST /auth/change-password` | 正式路由均已接入 `router.rs` / `query.rs` / `diagnostics.rs`；`DiagnosticsGuard` 实施全局 4 并发槽位与每用户每分钟 12 次频控；改密经 `ConfigStore::update_user_password` 原子更新并撤销其他会话 |
| 配置状态与磁盘 | 唯一版本 `config_digest`、runtime 代次、四态 `disk.status`；源表达、生效值/来源、引用和独立 runtime 投影；`restart_required` | 状态、reload、persist 已接线；DTO 不接受路径、整份 YAML 或 Secret 实际值 |
| 保存结果 | 同步返回 `persisted` 与可选诊断；冲突、确认、校验、换代失败分别有错误码 | 无 operation、无结果未知；`persisted: false` 表示已生效未写盘 |
| 历史与实时 | 原始 ID/IP、当时匹配、当前名称、稳定记录 ID、历史 cursor 与提交 cursor 分离；指标不可用状态、WS 判别消息 | BC-13 Bearer HTTP 与 BC-24/25 指标/记录 WS 均已接线；记录 subscription 绑定 snapshot cursor 和 retention revision |

大计数/序列使用十进制 `u64` 字符串，Rust 和 schema 均拒绝溢出与前导零；安全整数时间采用 UTC ms，耗时采用 us。请求中的安全时间上界由 REST/WS 共用验证器执行；输出时间仍为 Rust `u64`，生产投影接线时必须保持 schema 的安全整数边界。源 DTO 的相对路径、SecretRef 来源和缺失继承保留，duration 经 `format_duration` 序列化为能整除的最大单位的紧凑串（如 `3d`、`1500ms`，零值为 `0s`），与配置写回同一出口，仍可读取历史纳秒串；这不是可回写的完整 YAML 语法树，不能据此丢弃原注释或显式源表达。

所有预算在 OpenAPI `x-limits` 和字段 schema 中维护。已执行入站保护包括配置 4 MiB、变更 2 MiB/128 项、cursor 2048 bytes、历史查询 16 KiB/100 行/3650 天、WS 入站帧 128 KiB；BC-23 的在线身份表上限为 4096，超限窗口显式返回 `observation_gap`。WS 连接、订阅、队列、心跳、速率和 replay 预算均由运行时 owner 执行，具体值见 P4 小节。

验证使用 [Rust 契约测试](../../../backend/src/management/contract/tests.rs)、[共享夹具](../../../backend/tests/fixtures/management-v2.json) 和 [Node schema 测试](../../../frontend/tests/contract-v2.node.mjs)：覆盖多态源值往返、只读注入、ID 修改、null、预算、精度、状态互斥及正式路由清单。真实 P3 HTTP/Runtime 与 P4 WS 证据见对应小节。

## 安全错误诊断与操作关联

[`Diagnostic`](../../../backend/src/diagnostics.rs) 是资源、配置和管理面共享的有界安全投影；[`errors.rs`](../../../backend/src/management/errors.rs) 按类型化错误生成固定中文说明，不使用任意底层 `Display` 或 `Debug` 正文。HTTP `ErrorEnvelope` 和保存结果 `SaveResult.diagnostic` 保留原错误码或附加诊断；字段权威及长度预算见 [OpenAPI](../../../frontend/openapi/management-api-v2.yaml)。旧响应缺少诊断仍合法。配置校验只公开已知字段路径、类别和错误数量，不回显提交值。

[`ConfigStore`](../../../backend/src/config/store.rs) 在配置解析、凭据校验、资源准备和服务换代失败时保留安全原因，由 [`config_api.rs`](../../../backend/src/management/config_api.rs) 映射为 `VALIDATION_FAILED` 或 `APPLY_FAILED` 的诊断。写盘与镜像失败只公开 I/O 类别（`CONFIG_FILE_WRITE_FAILED`、`CONFIG_MIRROR_WRITE_FAILED`、`CONFIG_FILE_CHANGED_DURING_SAVE`），不回显 OS 错误文本或绝对路径。

[`PrepareError`](../../../backend/src/runtime/prepared.rs) 在错误产生处保留资源诊断：HTTP 状态、连接/TLS、超时、读取大小、DAT/JSON/Clash 解析、文件 I/O、持久化和 worker 构造分别可辨。规则解析错误带实际启用的限制值；不返回完整 URL、查询参数、代理凭据、规则正文、绝对路径或 SQL。后台资源刷新采用相同安全投影写结构化日志；健康指标保持静态有界标签，未新增手动资源刷新 API。

HTTP 错误携带 request ID；保存是同步请求，没有 operation ID。[前端统一错误处理](../frontend/application.md#统一安全错误与操作语义) 保留草稿和诊断文本，不执行 HTML 注入或自动重放。

2026-11-08 Windows / Rust 1.98.0 验证：完整后端测试 871 项通过、4 项忽略；新增 loopback HTTP 下载两条 GeoSite 规则、实际配置限额为 1 的用例，经过 `start_apply`、下载、解析、冻结结果到 operation 查询，确认返回规则数量超限及资源名，旧运行版本/源文件不变，URL token 不进入诊断。另覆盖安全字段路径、I/O 类别、HTTP 状态及关联 ID、同 ID 重查冻结与调用者隔离。前端类型检查、44 文件 273 项测试、6 项 schema 测试和生产构建通过；没有替换用户运行实例、验证其代理网络或执行真实浏览器联合验收。

2026-11-08 CI 修复补充核对（`ac0e01d` 加工作树）：错误诊断增加后，`ManagementError` 和 [`StorageServiceError::All`](../../../backend/src/storage/service.rs) 的内联体积触发 `clippy::result_large_err`。管理错误仅对可选诊断使用 `Box`，存储三重失败仅间接保存 backend 错误；HTTP 输出形状、诊断内容及 timeout/fatal 分类保持不变，并增加错误体积回归。Windows / Rust 1.98.0 已通过与发布工作流相同的 `cargo clippy --manifest-path backend/Cargo.toml --locked --all-targets --all-features -- -D warnings`，以及 `cargo test --manifest-path backend/Cargo.toml --locked --all-features`（875 项通过、4 项忽略）；本轮未重新运行 GitHub Linux runner 或其他发布平台，不以本机验证代替远端发布成功。

## 配置状态投影

[`config_query.rs`](../../../backend/src/management/config_query.rs) 将 ConfigStore 当前文档映射为 `ConfigState { config_digest, runtime_revision, disk }`，不读取外部文件、不从 Runtime 反推配置、不返回正文、路径、身份/hash 或底层错误。`runtime_revision` 以十进制字符串表示；`disk.status` 只取 `in_sync`/`modified`/`missing`/`unreadable`。2026-11-26 起删除 `active_revision`、`persisted_revision`、`observed_file_revision`、`synchronization`、`files` 与 operation 投影；读取 `current()` 无锁，不会因写操作返回 `OPERATION_BUSY`。

[`config_query/tests.rs`](../../../backend/src/management/config_query/tests.rs) 覆盖状态投影不泄露正文、磁盘缺失/不可读/恢复，以及 `restart_required` 映射；测试文件限定 `_fluxdns/p2-config-query-tests/` 的随机用例目录。

## P2 模块配置只读 API（2026-09-08）

`GET /api/v2/config/state`、`GET /api/v2/config/system`、`GET /api/v2/config/modules/{module}` 和 `GET /api/v2/retention` 已进入正式 query router。业务接口只接受 Bearer；v2 失败响应使用带空 `field_errors` 的固定 `ErrorEnvelope`，未知模块返回 `NOT_FOUND`。同路径 POST、预校验、应用、外部差异和 retention preview 未注册，不借只读接线开放 P3 写能力。

模块读取取 ConfigStore 当前文档，再要求文档的 `runtime_revision` 与当前 Runtime 相同；不一致返回 `SERVICE_UNAVAILABLE`。`values` 只包含 URL 指定的一个模块，保留源 DTO 的相对路径、duration 和 SecretRef 来源；`effective` 从同代 ResolvedConfig 投影 global/strategy/client/explicit 来源；`references` 只列该模块的出站引用。listener bind、Hosts/RuleSet 资源新鲜度及 DNS 快照状态来自同代 Runtime，不通过重读文件或反序列化响应重建运行态。

系统端点仅返回源配置中的 `work.path`、`rules_path`、统计库/分片路径、WebUI enable/address/port/public origin 与 `restart_required`，不返回 users、password hash、实际 Secret 或进程解析后的任意路径。保留状态复用生产 `RetentionCoordinator`，采样受管详情主文件和 WAL；`pending_reclaim_bytes` 仅累计 pending/failed manifest 日期，下一调度时间按服务器当前时区严格取下一次本地 01:00。

Windows 使用本批 debug binary 与独立 `_fluxdns/bc12-http/` v2 配置完成真实进程验证：一次性 setup 返回 201 和 Bearer，配置状态、系统白名单、十个模块及 retention 共 13 个请求均返回 200；每个模块响应只含同名 `values`。仅携带刷新 Cookie 的配置请求返回 401。测试进程已停止；这不覆盖浏览器、HTTPS 反向代理、Linux、写接口或 WS。

本批 Windows 验证：`config::` 106 项、`management::` 22 项、`cargo check`、全部测试目标 `--all-targets --no-run` 和 fmt 通过；12 个配置状态及 10 个真实操作投影经现有 AJV 对 v2 schema 校验通过，覆盖 8 种操作状态、5 种文件状态和 5 种同步状态。前端 typecheck、schema 3 项、Vitest 7 文件 38 项通过；Node/Vite 的沙盒 `spawn EPERM` 经批准重跑解决。未运行完整 Cargo suite、v2 生产启动/HTTP、浏览器、跨平台或性能验收。

## P2 新版解析历史查询（2026-09-08）

`POST /api/v2/queries/search` 与 `GET /api/v2/queries/{record_id}` 已进入正式 Bearer query router，直接消费 [`DetailShardStore`](../../../backend/src/storage/detail_query.rs) 的跨日读口，不让 handler 持有 SQLx pool。列表先以 ConfigStore 当前文档把 `client_name` 模糊匹配解析为完整当前 `client_id` 集合，再由 storage 在分页前应用全部过滤；空 ID 集合也显式返回空结果。原始 ID/IP、历史匹配来源和匹配 ID 保持写入时事实，当前名称及 `directory_revision` 只作为同次读取投影，不补造或重匹配历史。

qname 关键词去首尾空白并 ASCII 小写，不再强制解析完整 DNS 名或补尾点；完整 IP 规范化，片段保留为小写文本。SQL 对 qname/IP 使用绑定参数的 `instr(column, ?) > 0`，WS/replay 使用同样的字面 `contains`，`%/_/*` 没有通配含义；客户端名称按当前目录包含匹配。原始输入先检查长度和控制字符，再处理空白，REST/WS 使用同一 decoder。qtype 接受标准名或 `TYPE<n>`；原总耗时从存储毫秒投影为微秒。2026-09-22 增量核对（`2b3b160` 加工作树）：HTTP search/detail 和 WS 共用 `query_record`，新增真实 `listener_name`、`response_duration_us`、`response_status` 与 `cache_activity`，响应微秒值校验 JavaScript 安全整数上限；旧诊断缺失时为 null/unrecorded，不从 core 耗时推算。缓存命中的顶层 upstream 字段保持空值，旧 producer 的 strategy/目标/实际 upstream 单独放入 `cache_producer`，刷新实际出口保存在 `cache_activity`，不混同历史生产链路。字段与枚举以 OpenAPI 为准，采集和持久化边界见[后台分发](background-services.md#完成事件与后台分发)。记录 ID、前后 cursor、commit cursor 和 retention revision 沿用 BC-09 的 opaque/十进制契约；cursor 篡改或水位失效返回 410 `CURSOR_EXPIRED`，非法 filter/record ID 返回 400，已过期或不存在记录返回 404，storage/目录代次异常返回 503。

Windows 定向测试用两个真实 UTC 日 SQLite 分片覆盖跨日稳定分页、分页前名称过滤、无尾点 qname、缓存 provenance、详情定位、非法 qtype/cursor 与 Bearer 拒绝。生产 debug binary 又在独立 `_fluxdns/bc13-http/` 目录完成真实 login、`doggo` UDP 请求、详情分片提交及 Bearer HTTP：列表和详情均为 200，返回同一稳定 ID；无 Bearer 列表为 401。实际两类响应另经当前 OpenAPI AJV 校验。最终完整 Cargo 为 836 passed、3 ignored，全部测试目标编译、build 和 fmt 通过；前端 typecheck、20 文件 84 项 Vitest、build 与 4 项 v2 schema contract 通过。Clippy `-D warnings` 仍被本次改动前已有的 6 项 lint 阻断，本项没有新增 lint；一次此前成功运行后的默认并发 Cargo 重跑发生无具体失败用例的 Windows `STATUS_STACK_BUFFER_OVERRUN`，立即同命令重跑通过。测试进程已停止；这不覆盖浏览器、WS/replay、HTTPS 反向代理、Linux、约 10 客户端或 core 2ms 性能。

## 请求级 ECS 统一投影

`QueryRecord.ecs` 是独立可空扩展，新后端始终输出该字段、未记录为 null；Rust DTO 缺省和 OpenAPI optional 允许新客户端读取旧后端省略字段。结构由 [OpenAPI](../../../frontend/openapi/management-api-v2.yaml) 的严格判别联合声明，领域 [`QueryEcs`](../../../backend/src/dns/ecs.rs) 与 Management DTO 分离，TypeScript 通过 `pnpm run generate:api` 生成，不公开 Hickory/ResolvedEcs 或无约束 JSON。

[`history::query_record`](../../../backend/src/management/query/history.rs) 统一转换历史行与 commit 内存 read model：search、按 ID detail、WS push 和 replay 的同一记录 ECS 一致，当前客户端名称仍按各次目录快照投影。request、前台选中交换、实际 cache_match 与关联 refresh 不相互替代；旧数据不回填、不按当前配置推算。原始顶层 group/member 字段不改义，实际 leaf 独立在 ECS 交换中。

ECS 纳入原 replay 保守估算及实际出站 JSON 字节计费；5000 条/8 MiB/60 秒 replay、64 条/1 MiB 单连接队列、最多 100 条消息分组和既有 resync/关闭机制不变。128 KiB 限制仍是入站帧边界，不宣称为出站分组保证；中途断线沿稳定 record ID 去重和 HTTP 权威快照恢复。ECS 与 qname/client IP 使用同一 Bearer、Origin、会话与 retention 保护，安全 Debug/错误/日志不输出地址、wire、cache key 或秘密。自动化覆盖 schema 缺省/非法前缀、统一投影、真实 socket replay/保留变化与载荷容量，实际本轮结果见下方验收记录。

### ECS 工程验证与边界

2026-11-10，Windows，基线 `d7c7792f4c8c44961e4d004c74a29b53e225552d` 加本次工作树；工具由 mise 解析为 Rust 1.98.0、Node 26.8.1、pnpm 11.25.0。最终工程检查如下，不能与历史批次的运行验收混用：

| 检查 | 实际结果 |
| --- | --- |
| `cargo test --offline --locked --manifest-path backend/Cargo.toml -- --test-threads=1` | 938 项通过，5 项显式忽略；最后一次 Clippy 修正后已完整复跑 |
| `cargo clippy --offline --locked --manifest-path backend/Cargo.toml --all-targets --all-features -- -D warnings` 与 `cargo fmt --manifest-path backend/Cargo.toml -- --check` | 通过 |
| `pnpm run generate:api` 与生成前后 SHA-256 比对 | 通过，生成幂等，无人工修改生成类型 |
| `pnpm run typecheck`、`pnpm run test:contract:v2`、`pnpm run test --maxWorkers=1` | 通过；契约 7 项，Vitest 45 文件 287 项 |
| `pnpm run build` 与 `cargo build --offline --locked --manifest-path backend/Cargo.toml --release --features webui-embed` | 通过；生成正式前端和内嵌 release |

自动化覆盖原始与发送 ECS 分离、来源优先级、IPv6、嵌套/fallback/parallel 与迟到结果、single-flight、缓存匹配与跨 runtime 刷新、严格 JSON 预算、旧分片/回退读取、同 ID search/detail/commit 投影、真实 socket replay/保留变化及载荷背压；前端覆盖固定快照、全部高级筛选、窄屏 Drawer 与 Esc、外部点击后连续输入。jsdom 用例关闭 CSS motion 以检查确定的可见终态，不将其当作动画或像素布局验收。前端完整套件仍输出既有 Node localStorage、Ant Design 弃用和 React key 警告，不宣称无警告。

本轮独立进程 HTTP/WS/wire 联合比对和真实浏览器多视口验收未形成通过结论，随后由用户明确取消，不再作为本次交付退出条件；准备阶段失败记录保留于忽略的 `_fluxdns/query-ecs-acceptance/`，临时进程已退出。不将服务成功启动、自动化真实 socket 测试或历史浏览器结果替代端到端验收；Linux/macOS/OpenWrt、线上 TLS/代理、长期负载和生产性能仍未验证。相关实现及接受的设计已沉淀，本方案按更新后的交付范围收口。

## 配置保存与磁盘操作（2026-11-26）

[`config_api.rs`](../../../backend/src/management/config_api.rs) 注册三个写路由，均受 Bearer、Origin/Fetch Metadata 和 2 MiB 请求体上限保护：

| 路由 | 行为 | 主要失败 |
| --- | --- | --- |
| `POST /api/v2/config/save` | `{changes, overwrite_disk?, confirm_retention_shortening?}`，同步返回 `{state, persisted, diagnostic?}` | 409 `OPERATION_BUSY`/`CONFIG_FILE_CHANGED`（附 `disk.status`）/`CONFIRMATION_REQUIRED`；422 `VALIDATION_FAILED`/`APPLY_FAILED` |
| `POST /api/v2/config/reload` | 从源文件重新加载并应用，返回 `{state}`；正文未变直接返回 | 409 `OPERATION_BUSY`；422 `CONFIG_FILE_UNREADABLE`/`VALIDATION_FAILED`/`APPLY_FAILED` |
| `POST /api/v2/config/persist` | 把当前正文写入源文件与镜像，不触碰 Runtime，返回 `{state}` | 409 `OPERATION_BUSY`；500 `PERSISTENCE_FAILED` |

handler 把 store 调用放进独立 tokio 任务并等待结果，HTTP 断开不会中断已经开始的换代与写盘；前端重新读取 `config/state` 即可得知结果，无 operation ID 或幂等去重，重复提交的新增会因名称重复被校验拒绝。`ServiceHost` 实现 store 的 `RuntimeHost`：以 30 秒 deadline prepare（含远程规则下载），经 `ServiceControl` 换代；回执丢失时 coordinator 当前代次等于期望的新代次即视为已应用。reload 成功且 `webui.users` 变化时调用 `reconcile_users` 撤销会话。

读接口：`GET /api/v2/config/state` 返回 `ConfigState { config_digest, runtime_revision, disk.status }`，`disk.status` 由最近一次磁盘观测与当前摘要在读取时计算；模块与系统读取的 `state` 同形。`GET /api/v2/config/system` 另返回 `restart_required`（`database`、`webui`、`dns.resolve_log` 的子集）。WS `config_changed` 只携带 `config_digest`。旧路由 `apply`、`validate`、`modules/{module}/apply|validate`、`operations/{id}` 与 `files/diff|restore|retry` 已删除，返回 JSON 404；`ACTIVE_REVISION_CONFLICT`、`FILE_REVISION_CONFLICT`、`EXTERNAL_CHANGES_REQUIRE_CONFIRMATION`、`OPERATION_ID_REUSED`、`COMPENSATION_FAILED` 错误码随之删除。

代理创建/编辑由完整 ConfigV2 候选验证 SecretRef 的 env/file/url 三选一、名称唯一和类型化引用改名。Management 响应只含 SecretRef 来源，内联 URL 仅回显脱敏密码位（占位符 `FLUXDNS_REDACTED_SECRET`），保存前用当前文档恢复未改动的原密码；占位符无法恢复时以 `VALIDATION_FAILED` 拒绝，不会把占位符写入文件。源文件渲染与比较使用不脱敏的源序列化，因此只改密码也会写入新值。

`POST /api/v2/retention/preview` 只接收候选 policy，不绑定配置版本；调用现有 `RetentionCoordinator::preview` 真实采样详情主文件和 WAL，不发布水位或创建回收任务。当前与候选策略使用同一次采样计算 cutoff；响应返回十进制字节、候选 UTC 截止日及是否缩短历史。实际保存仍由 statistics 变更基于当前配置重新校验，缩短保留范围需确认且不立即清理。

| 能力 | 代码实现 | 正式入口接线 | 验证证据 | 已知限制 |
| --- | --- | --- | --- | --- |
| 同步保存/重新加载/写入磁盘 | `config_api.rs`、`ConfigStore`、`ServiceHost` | `build_router` 合并 `config_api::routes` | [config_api 测试](../../../backend/src/management/config_api/tests.rs)用真实 `DnsService`/`ServiceControl` 覆盖磁盘状态契约、被拒保存不改文件与文档、启动级字段需重启提示、远程 DAT 限额诊断，以及旧路由 404、缺 Bearer 401、跨源 403 | 无跨进程锁 |
| 状态与系统投影 | `config_query.rs` | state/module/system 读路由 | [config_query 测试](../../../backend/src/management/config_query/tests.rs)、契约测试与 Node AJV | — |
| 运行验收 | 内嵌 release binary | 真实 HTTP/UDP | 2026-11-26 Windows：`_fluxdns/` 独立副本完成配置参考列出的六类场景；更新后的 [`test-webui-http.mjs`](../../../script/test-webui-http.mjs) 8 项与 WS 脚本通过 | 未验证 HTTPS 反向代理、Linux、磁盘满 |

## 路由与保护

[`router.rs`](../../../backend/src/management/router.rs) 的 `build_router` 组装 setup/login/refresh/logout、受 Bearer 保护的 session、[`query.rs`](../../../backend/src/management/query.rs) 查询、配置事务和 [`events.rs`](../../../backend/src/management/events.rs) ticket/WS 路由；未知 API 与 SPA fallback 隔离。正式接口只使用 [v2 OpenAPI](../../../frontend/openapi/management-api-v2.yaml)，旧版本端点返回 JSON 404。

router 固定保护包括普通 JSON body 16 KiB、配置写请求体 2 MiB、URI 4 KiB、64 个 header/16 KiB header bytes、256 个并发请求和 15 秒总请求 timeout；`/config/save`、`/config/reload` 与 `/config/persist` 的总 timeout 为 35 秒，覆盖 30 秒 prepare 截止时间。另有 setup/login 限流、写请求 Origin/Fetch Metadata、request ID 和统一错误处理。这些是实现常量，不是额外 YAML 字段。

[`auth.rs`](../../../backend/src/management/auth.rs) 的 `validate_setup_credentials` 与 `hash_password` 使用 12 至 1024 bytes 密码、Argon2id 19 MiB/2 iterations/parallelism 1；登录兼容 bcrypt。密码不 trim，用户名使用配置层共享规范。

[`session.rs`](../../../backend/src/management/session.rs) 使用有界内存会话，访问/刷新凭据的职责和期限见下节；HTTP/HTTPS 两种 Cookie 名称与 Secure 策略见 [Management 设计](../../architecture/management.md)。没有独立持久化 session 数据库。

## P1 Bearer 业务鉴权（2026-09-08）

按用户追加决定，正式 `/api/v2` 的受保护 HTTP session 与全部业务查询均只读取 Authorization Bearer，不接受 Cookie、URL query、重复或非法 Authorization 作为后备。初始化/登录返回 `AuthSession`，包含无凭据 session、短期 access token、Bearer 类型与安全整数 UTC ms 过期时间；同时设置独立的 HttpOnly 刷新 Cookie。`POST /auth/refresh` 只接受该 Cookie 并校验 Origin/Fetch Metadata。`/auth/logout` 用有效 Bearer 撤销关联会话并清除 Cookie，无有效凭据时仍幂等，不用 Cookie/query 选择会话。API 响应 no-store，401 带 Bearer challenge。

SessionStore 使用 30 天绝对/24 小时空闲期限、4096 全局/16 单用户容量。访问凭据 60 分钟有效，剩余 10 分钟内换发；并发刷新复用当前值，旧值只活到原期限，每会话最多两项访问索引。到达会话绝对期限不反复生成新凭据；过期、容量淘汰、认证更新、登出和进程关闭同时回收相关索引。两类随机凭据不互换，刷新凭据不进入响应正文。没有新增依赖或持久会话存储。

[`router/tests/bearer.rs`](../../../backend/src/management/router/tests/bearer.rs)、SessionStore 和查询路由测试覆盖两类凭据隔离、重复/非法 header、Origin、期限、索引回收及既有查询；[前端接线](../frontend/application.md#p1-bearer-接线2026-09-08)统一在业务请求中附加 Bearer。当前与目标 v2 OpenAPI/生成类型均已同步；BC-23 后仅两个指标端点已注册，不能由认证或指标验证推断新版配置 owner 已启动。

Windows 使用 Bearer 子项当时的内嵌 binary、独立 `_fluxdns/p1-bearer-ui-20260908-0055/` 配置/SQLite 和 loopback 端口完成真实 HTTP 12 项检查：登录、Bearer session/overview、Cookie-only/凭据互换/非法 Bearer 拒绝、跨源刷新拒绝、刷新、当时尚未注册的 v2 返回 404、登出及两类凭据失效。浏览器 Network 已确认业务请求有 Authorization 且无 Cookie，刷新请求相反；还验证初始化、页面刷新恢复、重新登录和 Cookie 清除。该历史检查不覆盖随后新增的两个指标端点；HTTP 直连也不证明外部 HTTPS 代理，浏览器 WS 凭据传递留 BC-24 核定。

本批最终回归：Management 39 项、Config 110 项、Cargo check、全部目标 no-run、fmt、前端 typecheck/schema 4 项/Vitest 9 文件 47 项/build 通过，当前及目标类型连续两次生成一致，文档检查与 diff 检查通过。Node/Vite 测试按已核实的沙盒 spawn 限制获准在沙盒外运行；未运行完整 Cargo suite、跨平台或性能验收，所有临时服务与运行数据均限定本次 `_fluxdns` 测试目录。

## 系统运行状态内存分析

[`query.rs`](../../../backend/src/management/query.rs) 注册 `GET /api/v2/system/memory` 与 `POST /api/v2/system/memory/snapshot`。GET 只投影现有 OS 历史和成功模块快照，不遍历规则；POST 通过 [`MemoryCollector`](../../../backend/src/management/memory.rs) 触发显式只读分析。两者使用既有 Bearer/no-store，POST 另校验 Origin/Fetch Metadata；不会进入 ConfigStore mutation，也不改变 runtime revision。字段权威仍为 [OpenAPI](../../../frontend/openapi/management-api-v2.yaml)。

[`MetricsOwner`](../../../backend/src/management/metrics.rs) 保留原每秒 RSS/CPU/线程采样；Linux 复用该轮 `/proc/self/status`，每 30 秒再读取有 64 KiB 上限的 `smaps_rollup`。两份文件非原子，同轮不等于同一时刻。RSS/峰值、匿名/文件/共享、PSS/Private Dirty/Swap 各自独立降级；当 `smaps_rollup` 不可用（例如 `NotFound` 返回 `unsupported` 或权限受限）时，`swap_bytes` 回退读取 `/proc/self/status` 中的 `VmSwap`。[`memory_os.rs`](../../../backend/src/management/memory_os.rs) 严格校验 `kB`、重复/缺失字段和溢出，不修正不一致分项；Linux 上另提供 `/proc/self/fd` 打开文件描述符计数。在 Linux glibc 目标下，`MetricsOwner` 后台采样循环每 300 秒检查一次 [`allocator::trim_allocator_if_retained_exceeds`](../../../backend/src/management/allocator.rs)，当 `mallinfo2().fordblks` 超过 4 MiB 时调用 `malloc_trim(0)` 尝试向 OS 归还空闲堆页。非 Linux 复用既有 RSS，其余分项明确 `unsupported`。历史最多一小时/121 份，超过 75 秒未刷新显示观测缺口，不补造样本。

完整分析使用 `spawn_blocking`，单槽拒绝并发排队，遍历与可取消发布锁等待共用 5 秒 deadline（超时返回只读快照专属提示，不混淆配置写操作文案）。超时后 worker 仍持槽至真正结束，但无发布权限；只有存活的请求在 deadline 内、复核 runtime revision 后才能一次提交。失败保留最近成功结果及安全失败原因，不用部分结果替代成功；仅保留最近两份成功快照。响应在释放槽前固定，避免下一客户端的采集状态污染本次成功回执。

| 能力 | 代码实现 | 正式入口接线 | 验证证据 | 已知限制 |
| --- | --- | --- | --- | --- |
| OS 实测与历史 | `memory_os::parse_linux` / `MemoryHistory`、`MetricsOwner` | 原受监督进程采样任务；GET 读取历史 | parser/窗口/过期/重启隔离用例已编写；实际执行结果见本节验证记录 | Linux 实机 proc/API 对照尚待验收，不能以 Windows 或 fixture 代替 |
| 规则已知载荷 | [`resource::analyze_rule_memory`](../../../backend/src/resource/rule_memory.rs)，经 prepared/coordinator 的只读 roots 取得 initial/worker/policy 索引 | POST blocking worker；真实 Arc identity 含 DAT 子索引去重 | 共享 Arc、真实 clone、已加载 selector、initial 独占保留、预算与溢出用例已编写 | 最多 4096 行/100 万访问；不重新解析文件，不证明完整进程引用关系 |
| 模块计数 | [`memory_sources.rs`](../../../backend/src/management/memory_sources.rs)、Moka/EventHub/Stats/Resolution/DetailShard 只读 accessor | `app::run_command` 挂接生产 owner；EventHub 经 handler 传入，避免强引用环 | owner/锁竞争/弱队列探针用例已编写 | 竞争为 busy；禁用或已关闭队列省略，不用容量上限当占用 |
| 采集安全与契约 | `MemoryCollector`、[`contract/memory.rs`](../../../backend/src/management/contract/memory.rs) | Bearer GET/同源 POST，不走配置操作 | 单槽/取消/超时/发布锁/成功回执、HTTP 与跨端 fixture 用例已编写 | 未完成执行的 Rust 检查不能视为通过；Linux DNS 并行负载验收待做 |

`rule-payload-v1` 在 [`RuleIndex`](../../../backend/src/resource/rules.rs) 冻结为紧凑扁平域名集合时一次性计算并缓存已知载荷字节（不含 allocator 元数据、Arc 控制块或解析工作区），快照采集按真实 `Arc` identity 去重并 O(1) 读取，避免逐条遍历触发 Swap-In 超时。行以稳定 resource/selector 归属并合并持有者；retained 只表示 initial 独占可达，不按 revision 推断副本。

2026-12-25 增量更新（内存占用与采集超时治理）：
- Linux 启动入口在初始化 Tokio 运行时前调用 `prctl(PR_SET_THP_DISABLE, 1, ...)`，并配置 jemalloc `dirty_decay_ms:1000,muzzy_decay_ms:0,narenas:2,tcache_max:4096,thp:never,metadata_thp:disabled`（`gnu` 目标另启用 `background_thread:true`；全 Linux 维持 `_rjem_` 前缀确保 OpenWrt `musl` 静态链接兼容）；
- [`allocator.rs`](../../../backend/src/management/allocator.rs) 在 Linux `gnu` 目标下同步采集 `glibc mallinfo2()`（`glibc_allocated_bytes`/`glibc_retained_bytes`/`glibc_mmap_bytes`/`glibc_arena_bytes`）并在归还时联动 `arena.4096.purge`、`arena.4096.decay` 与 `malloc_trim(0)`；`free_retained_bytes` 剔除 jemalloc `active` 与 `metadata`，避免周期回收误触发；
- [`RuleIndex`](../../../backend/src/resource/rules.rs) 的 `exact`/`suffix` 改为零依赖最小化有限状态自动机（[`fst.rs`](../../../backend/src/resource/fst.rs) `FstDomainSet`，编译期使用扁平字符串缓冲原地去重排序与 256 KiB 固定 4 路注册表替代临时 `BTreeSet`），`keywords` 使用连续字节缓冲，支持零分配后缀切片匹配；远程与本地文件型规则集在 `work.rules_path` 中额外落盘带 SHA-256 完整性与限额/selector 校验键的预编译二进制缓存（`.compiled`），恢复与 304 复用路径先以 64 KiB 缓冲流式核验源文件内容哈希再直接载入二进制缓存，显著压低 OpenWrt 等极小内存设备的常驻与启动峰值内存；[`policy/plan.rs`](../../../backend/src/policy/plan.rs)、[`dns/policy.rs`](../../../backend/src/dns/policy.rs) 与 [`orchestrator.rs`](../../../backend/src/resource/orchestrator.rs) 全程复用 `Arc` 消除刷新深拷贝，启动期远程规则集改为串行编译以削平峰值；
- [`reqwest_http.rs`](../../../backend/src/upstream/reqwest_http.rs) 移除启动期无用校验 client 并将 DoH 客户端池收紧为 8、空闲连接上限 4/host；[`fetcher.rs`](../../../backend/src/resource/fetcher.rs) 改为按需惰性构造资源 HTTP 客户端；[`metrics.rs`](../../../backend/src/management/metrics.rs) 在线身份表改为按需扩容。

2026-12-06 增量更新：内存快照扩展为 7 个模块（新增 `connections`）并新增 `MemoryCounterKind::MeasuredBytes` 区分引擎实测字节与计费/预算字节：

- `dns_cache`（`cache-payload-v1`）：在统一 2 秒 deadline 内扫描 Moka 可见条目，返回紧凑 wire 载荷估算字节，以及 `entries`、`fresh_entries`、`stale_entries`、`expired_retained_entries`、`weighted_size`、`max_weight`、`cache_hits`、`cache_misses`、`cache_evictions`、`covering_index_keys`。
- `sqlite`（`sqlite3-memory-v1`）：经 [`allocator.rs`](../../../backend/src/management/allocator.rs) 调用内嵌 SQLite 的 `sqlite3_memory_used()` / `sqlite3_memory_highwater(0)` 输出实测字节，并附带统计库连接池总数/空闲数、明细活跃租约/预算与复用当日写入连接状态（`cached_detail_writer`）。
- `allocator`（`glibc-mallinfo2-v1`）：Linux glibc 下通过 `mallinfo2()` 输出活跃堆（`uordblks`）、arena 未归还空闲堆（`fordblks`）、`mmap` 映射（`hblkhd`）、arena 总量（`arena`）与累计 `malloc_trim` 次数；非 Linux glibc 平台保持 `not_collected`。
- `statistics_queues`：在原有队列与活跃事件计数外增加 `committed_batches`（内存已提交批次台账长度）。
- `connections`：输出入站活跃 TCP/DoH 会话数（`StreamSessionGuard` RAII 计数）、上游 DoH `reqwest` 客户端池计数、WebSocket 连接数、进程线程数与 Linux 打开文件描述符数（`open_fds`）。

采集仍保持只读语义，不触发 `run_pending_tasks`、清空缓存、规则重载或内存回收；不返回域名正文、凭据或对象地址。Linux `mallinfo2`/`malloc_trim`/`/proc/self/fd` 与容器实机观测尚待 Linux 环境验收，不能以 Windows 测试代替。

2026-11-13 工程验证（Windows，Rust 1.98.0，`ddbc49b` 加工作树）：`cargo fmt --check` 与 `git diff --check` 通过；在线 `cargo check --locked` 多次停在 crates.io 索引更新，离线 check、定向 `cargo test ... memory` 和严格 Clippy 均因缺少 `web-sys` 在依赖解析阶段失败，未进入编译。网络排查发现 Windows 吊销查询离线，单次进程选项调整未解除 Cargo 索引阻塞；未修改锁文件、依赖版本或全局配置。上表 Rust 用例只有源码证据，不是运行通过记录。Linux 实机 proc/API 数值及采集期间 DNS 连续性仍由[活动计划](../../plans/runtime-memory-analysis.md)跟踪；本轮前端证据见[系统页内存分析](../frontend/pages.md#系统页内存分析)。

## P1 服务与进程指标（2026-09-08）

[`metrics.rs`](../../../backend/src/management/metrics.rs) 提供进程级唯一 `MetricsOwner`。UDP、TCP 和 DoH GET/POST 在入站基础校验完成且 `Runtime` 成功接纳后调用同一计数入口；上游重试、single-flight 分支和被容量拒绝的请求不会重复或提前计数。请求窗口使用 661 个有界秒桶保留当前不完整秒：QPS 为最近 60 秒请求数除以 60，RPM 为最近 600 秒请求数除以 10；同时在秒桶内累计响应客户端耗时（`record_client_response`）与发往上游耗时及成功次数（`record_upstream_exchange`，覆盖前台回源与后台乐观刷新、忽略已取消请求），输出 `client_avg_response_ms` / `client_avg_response_10m_ms`、`upstream_avg_response_ms` / `upstream_avg_response_10m_ms`、`upstream_requests_60s` / `upstream_requests_10m`、`upstream_success_rate_60s` 以及逐秒输出的过去 60 秒滚动加权 `client_latency_trend` / `upstream_latency_trend`（与 60s 标量卡片同口径；连续 60 秒无样本时返回 `no_samples`，不伪造 `0 ms`）。快照的逐秒趋势输出已完成的最多 660 个秒桶和最多 10 个分钟桶（延迟趋势最多 600 个秒桶，增量帧落后超过 600 秒时重发全量基线以保证 60 秒前瞻完整）。660 秒上限比十分钟绘图窗口多带 60 秒前瞻样本，使窗口最左一分钟也能按完整 60 秒窗口求和，不必退化成部分窗口。

[`MetricsOwner`](../../../backend/src/management/metrics.rs) 同时持有进程内有界聚合器 [`RealtimeAnalytics`](../../../backend/src/management/analytics.rs)（`1h` 按 60 个分钟桶、`24h` 按 24 个小时桶保存，每小时客户端上限 512、域名上限 1024），无论 `dns.resolve_log.enable` 是否开启均记录请求来源、协议、QTYPE、RCODE、客户端与域名计数及上游调用指标。`GET /api/v2/service/overview` 优先通过 [`DetailShardStore::aggregate_overview_report`](../../../backend/src/storage/detail_query.rs)（单次聚合扫描 + `AND source = 'upstream'` 过滤 + `top_clients` / `top_domains` / `qtypes` / `timeline`）读取落盘详情，并在 `resolve_log` 关闭、窗口无落盘数据或分片存储读取降级时自动回退到 `RealtimeAnalytics`，通过 `data_source`（`detail_store` / `memory_fallback` / `empty`）与 `detail_status`（`ready` / `disabled` / `degraded`）显式告知前端。

针对 Docker / 容器卷 / NAS 挂载环境，[`detail_shards.rs`](../../../backend/src/storage/detail_shards.rs) 仅检查受管目录与分片文件本身是否为符号链接（不再误拒宿主机祖先路径软链），Unix 侧移除过严的 `nlink != 1` 拒绝并保留 `(dev, ino)` 受保护文件冲突校验，只读池在 WAL `-shm` 无法建立时回退至 `create_if_missing(false)` + `PRAGMA query_only = ON`，并将按日锁升级为 `RwLock` 降低读写竞争；启动时执行 `startup_write_probe` 并在写入 worker 失败时按 30 秒节流输出 `tracing::warn!`。

在线身份只保留 SHA-256 脱敏 key 与最后出现秒。有效 `client_id` 优先，否则使用规范化后的有效 IP；ID、IPv4 和 IPv6 使用不同域前缀，IPv4-mapped IPv6 归一为 IPv4。表容量固定 4096，容量丢失影响的 60 秒窗口返回 `observation_gap`；进程启动未覆盖 60/600 秒时返回 `warmup` 和 `observed_seconds`，没有请求只有在完整窗口后才报告真实 0。该路径不依赖详情开关，也不把原始身份写入统计库或 telemetry label。

生产 `DnsService` 只启动一个受 Supervisor 管理的 `management.metrics` 任务，每秒更新共享进程快照。Windows 使用既有 `windows-sys` 的 ProcessStatus、Threading 和 ToolHelp API 读取 RSS、进程 CPU 时间与线程数；Linux 条件编译实现读取 `/proc/self/status`、`/proc/self/stat` 和 `/proc/stat`，本批未在 Linux 实测。首次 CPU 样本返回 `warmup`，直接读取失败返回 `sampling_failed`，非 Windows/Linux 返回 `unsupported`，超过 3 秒未刷新返回 `observation_gap`；DNS 请求不等待 OS 采样。

`GET /api/v2/service/metrics` 与 `GET /api/v2/system/runtime` 复用同一 `MetricsOwner`、RSS 与 CPU 快照并要求 Bearer，HTTP 用例核对两个端点的 RSS 与 CPU 取值一致。受控时钟测试覆盖精确窗口、趋势、NAT、同 IP 不同 ID、unknown、mapped IPv4、容量恢复和采样缺口；跨 transport 真实 socket 测试核对 16 个接纳请求只计 16 次，Windows 测试读取真实 RSS/CPU/thread。

Windows 使用当时 debug binary、`_fluxdns/p1-metrics-http-20260908/` 独立配置和 loopback 端口 `18123`/`15399` 完成生产链启动：配置 validate 通过，Bearer 请求两个指标端点均为 200，QPS/RPM/在线身份在未满窗口时返回 `warmup` 与覆盖秒数；两处 RSS 值相同且大于 0，CPU/thread 可用且非负。该历史检查发生在 BC-12 前，不能作为新增配置端点证据；Linux、浏览器、性能和 BC-24 WebSocket 本批未验证。

## P4 实时事件与断线补齐（2026-09-09）

[`events.rs`](../../../backend/src/management/events.rs) 提供正式 `POST /api/v2/events/ticket` 和 `GET /api/v2/events`。ticket 端点要求内存 Bearer、精确 Origin/Fetch Metadata，签发 30 秒单次随机凭据；每 session 最多 4 个、全局最多 128 个。浏览器把 `fluxdns.v1` 和 `fluxdns.ticket.<ticket>` 作为 subprotocol 发送，服务端只协商回显 `fluxdns.v1`。upgrade 拒绝错误 Origin、缺失/重复/无效 ticket 和任何 query；Cookie 与 Authorization 都不参与 upgrade 鉴权，ticket 消费后不可重用。

长连接由独立容量 owner 管理：全局 32 个、每 session 4 个连接；每连接 8 个订阅、128 KiB 入站帧、每分钟 64 条入站消息、64 条或 1 MiB 发送队列、15 秒 ping、45 秒无有效 pong 空闲和 5 秒单次写超时。握手后每个心跳持续检查 SessionStore；登出、到期或认证内容变化以 4401 关闭，慢消费者/队列或写超时以 1013 关闭。指标订阅在订阅时先推一份全量快照，并在同一把锁内取得该订阅的增量游标（游标按秒序和分钟序记录下一批待补桶），避免首帧重复或漏秒；之后每秒只推新增的秒桶与分钟桶，订阅游标落后于环形缓冲可补范围时改推全量快照重建基线，绝不发送带洞增量。两条推送路径都读取同一 MetricsOwner，不为连接启动新的 OS sampler。

记录事件 owner 消费 `DetailShardStore` 的 commit 后广播并使用与 HTTP 相同的 `QueryFilter`/目录快照投影。共享 replay 受 60 秒、5000 条和保守 JSON 估算 8 MiB 三个边界约束；订阅同时提交 snapshot cursor 与 retention revision。epoch 不同、cursor 已过期、提交通知缺口、缓冲溢出或共同保留 revision 变化分别返回明确 `resync_required`，不拼接不连续数据。服务停止先停止 collector、撤销 session 并关闭连接，不让网络发送反压 DNS/detail writer。

Rust 真实 socket 测试覆盖 HTTP ticket、Origin、URL token、Cookie-only、ticket 单次消费、指标消息、登出 4401，以及查询 HTTP cursor 基线、在线 push、断线写入、重连 replay 和 retention revision 变化 resync；有界 owner 测试覆盖连接/订阅/帧/入站速率、慢消费者、心跳和 replay 淘汰。Windows `_fluxdns/p4-live/` debug embed 进程又完成真实登录、Bearer 指标、UDP DNS、HTTP 历史、WS 在线 push、断线 replay 和登出 4401。最终 Cargo 全量为 844 passed、3 ignored，fmt 与全目标 `webui-embed` check 通过；Clippy 的两项 P4 告警已修复，当时 `-D warnings` 被开工基线已有的 6 项告警阻断，P5 已全部处理并通过严格 Clippy。浏览器证据见[前端应用](../frontend/application.md#p4-共享实时连接2026-09-09)。外部 HTTPS 反向代理、Linux/macOS、真实网络慢读者饱和、约 10 客户端和 2ms 性能未验证。

## 首次用户写入

`post_setup` 完成凭据检查与 hash 后，通过 [`ConfigStore::create_initial_user`](../../../backend/src/config/store.rs) 写入，成功写盘后才发布用户快照与 session。实际链为：

```text
store write lock (busy -> OPERATION_BUSY)
 -> users must still be empty; disk digest must equal current document
 -> writer::set_webui_users (replace only webui.users)
 -> ConfigV2::parse + resolve_config_v2, exactly one new user
 -> disk::write_atomic(source), then mirror
 -> publish document (runtime revision unchanged) -> update auth / issue session
```

[`writer::set_webui_users`](../../../backend/src/config/writer.rs) 用条目级写回只替换或追加 `webui.users` 子键；子键定位无法自证时整段替换 `webui`，`webui` 段缺失或含锚点时拒绝。写回结果须与原文仅 `users` 不同且通过严格解析，store 再确认只新增该用户。磁盘与内存不一致、写锁竞争或已有用户都明确拒绝，不覆盖外部修改。setup 不撤销会话，也不递增 runtime 代次。不再有 setup journal、跨进程文件锁或启动恢复；旧版本遗留旁文件只告警，见[配置参考](../configuration.md#配置读写与磁盘同步2026-11-26)。

## 查询数据流

| API 主题 | 实际数据来源 | 限制 |
| --- | --- | --- |
| service metrics（v2） | `MetricsOwner` 的请求窗口、在线身份和共享 RSS/CPU 快照 | 暖机、容量截断及采样缺口显式不可用；不返回原始身份 |
| system runtime（v2） | `MetricsOwner` 的共享 OS 采样快照 | 仅 Windows 实测；Linux 条件编译实现未实测 |
| events metrics（v2 WS） | `EventServices` 读取共享 MetricsOwner | 订阅全量基线 + 每秒增量，游标落后时退回全量；独立连接/队列/心跳预算；会话持续复核 |
| events queries（v2 WS） | DetailShardStore commit stream、共享 replay 与 active 目录快照 | 绑定 HTTP cursor/retention revision；缺口或水位变化要求 resync |
| config state/system/modules（v2） | active ConfigStore 与同 revision RuntimeSnapshot | 系统字段白名单；模块集合最多 1024，revision 冲突返回 503 |
| retention（v2） | 生产 RetentionCoordinator、stats layout、详情分片与 manifest | 主文件加 WAL；下一次为服务器时区本地 01:00；只读不触发回收 |
| queries（v2） | active ConfigStore 目录快照与 DetailShardStore 跨日读口 | 过滤先于 keyset 分页；原始/历史事实不重匹配；cursor 绑定过滤、水位和进程 epoch |

[`DetailShardStore`](../../../backend/src/storage/detail_query.rs) 提供 v2 历史查询，复用分片 lease、共同水位、稳定 ID 和签名 cursor；Management 不再创建旧单库只读 pool。查询有固定 5 秒 deadline，日期和页大小预算由 v2 schema 与 storage 共同校验。

查询详情可供所有已认证用户读取 qname、有效 client IP、配置标识、upstream provenance 与有界 answer；DNS wire、request digest、route 文本和 SecretRef 不进入 API。core duration 的历史缺失值不会补造。

## 旧 Management API 退出（2026-09-09）

认证 setup/login/refresh/logout/session 已切至唯一 `/api/v2/auth/*`；原始 Bearer、刷新 Cookie、Origin、限流和会话撤销机制继续复用。所有错误使用 v2 ErrorEnvelope，认证/请求边界的稳定错误码已补入 OpenAPI。旧 overview/runtime/health/statistics/resources/system/query DTO、`legacy_redacted` 投影、ManagementStorageRead 与 SqliteManagementReadModel 已删除。

`ProcessMetrics` 从同一 MetricsOwner 返回程序 version、started_at_ms、uptime、RSS、CPU、线程、采样时间和进程主机环境 `host`，系统运行页面只需这一响应，不展示旧兼容 API 能力清单。`host` 在 owner 构造时采集一次：架构、逻辑核心与进程 ID 直接取 `std`；Windows 从 `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion` 读产品名、显示版本、主次版本号与构建号 UBR，Linux 从 `/etc/os-release` 与 `/proc/sys/kernel/osrelease` 读发行版名和内核 release，macOS 等非 Windows/Linux 平台从 `/System/Library/CoreServices/SystemVersion.plist` 读产品名、产品版本与构建号；主机名在 unix 上调用 POSIX `gethostname`（只声明系统 C 库符号，不新增依赖），Windows 用 `COMPUTERNAME`。读不到或读空的字段返回 `null`，不用空字符串或推测值代替，文本按 OpenAPI 上限截断。回归新增 os-release/plist 解析、空值与截断断言：`cargo clippy --all-targets --all-features -- -D warnings`（Windows msvc）与 `cargo fmt --check` 通过；Linux/macOS 分支未在本机编译（本机只有 windows-msvc target）。回归新增旧版本 GET/POST、HTML Accept 仍返回 JSON 404，以及认证错误反序列化检查。内嵌 binary 的完整验收由 P5 联合验证记录。

Windows / `1c58a82` 加本次工作树：`cargo test --manifest-path backend/Cargo.toml management:: -- --test-threads=1` 49 项通过（含真实 HTTP/WS adapter）；前端 99 项 Vitest、4 项 OpenAPI 契约、typecheck/build、文档与 diff 检查通过。一次默认并行 Management 测试在已输出多项成功后异常退出 `0xc0000409 STATUS_STACK_BUFFER_OVERRUN`，未产生失败断言；串行复核成功，不据此认定该 Windows 并行异常已修复。

## 服务端展示时区

[`observability::timezone::display_timezone`](../../../backend/src/observability/timezone.rs) 用进程级 `OnceLock` 冻结时区；bootstrap 与 `MetricsOwner` 共用同一结果，日志输出和运行时读取不再重复解析。展示时区来源按以下顺序选择：

1. **显式 `TZ`**：始终最高优先级，即使值无效也不读取 UCI 或系统时区。空值视为 UTC；支持数据库提供的 IANA 名称/别名、前导冒号及 `zoneinfo/` 路径中的名称，但不读取任意环境指定文件。
2. **OpenWrt UCI**：仅在未设置 `TZ`、目标为 Linux 且存在 `/etc/openwrt_release` 时，启动阶段执行一次固定命令 `/sbin/uci -q get system.@system[0].zonename`。不经过 shell，不读取 `timezone` 中的 POSIX 规则，也不依赖 `/etc/localtime` 或 `/tmp/localtime`。输出按 UTF-8 解码并去掉两端空白；读取失败、名称为空或无效时直接回退 UTC，不用通用探测掩盖配置错误。
3. **其他平台的系统时区**：没有显式 `TZ` 且未识别为 OpenWrt 时，沿用 `TimeZone::try_system()`。

名称查询先使用 Jiff 当前数据库；查询失败时通过 `TimeZoneDatabase::bundled()` 补查内嵌规则。后端 [Cargo manifest](../../../backend/Cargo.toml) 始终启用 `tzdb-bundle-always`，因此缺少系统 zoneinfo 或系统库仅缺少某个条目时，显式 `TZ` 和 UCI 名称仍可解析，不要求精简固件另装时区数据。系统库可用的规则保持优先；内嵌数据随二进制依赖更新，不跟随设备 tzdata 自动升级。对外名称取数据库解析结果的 IANA 名称，不要求保留输入别名。

降级沿用现有 API 原因码：非法编码为 `invalid_tz_encoding`；UCI 名称为空，或显式/UCI 名称无效、所有规则来源均无法解析时为 `invalid_tz`（显式空 `TZ` 仍按原约定使用 UTC，不告警）；UCI 命令启动/退出失败或通用系统探测失败为 `system_timezone_unavailable`；系统结果缺少 IANA 名称为 `unsupported_timezone`。无名称 TZif、纯固定偏移和非 IANA POSIX 规则不作为页面时区。所有降级统一使用 UTC；[`init_bootstrap`](../../../backend/src/observability.rs) 在 subscriber 安装成功后输出一次 `timezone_fallback` WARN，仅包含固定原因码，不回显环境值、UCI 原值、命令错误或系统路径，WebUI 沿用同一原因告警。

修改 `TZ`、UCI 或系统时区后必须重启 FluxDNS；页面重试只重新读取当前进程快照，不触发系统重新探测。

受 Bearer 保护的 `/api/v2/system/runtime` 由同一 owner 返回展示时区及可空降级原因，精确字段以 [OpenAPI](../../../frontend/openapi/management-api-v2.yaml) 为准；Rust/JSON 夹具与生成类型同步维护。前端入口接线见[页面时区](../frontend/pages.md#服务端展示时区)。所有整数时间戳、历史数据、统计 UTC 日及 retention 调度代码不变；非法 TZ 时既有 retention 的下一调度时间可能为 null，本次展示回退不声称修复该独立边界。

定向回归覆盖 UTC、上海、IANA 别名、非法 TZ、系统路径与不可用/无名称系统时区，验证日志与 ProcessMetrics 共用冻结结果及 HTTP 字段接线；独立进程环境测试避免在并发单测中改全局 TZ。2026-11-11，Windows / Rust 1.98.0，基线 `2f41904` 加工作树：默认 feature 串行全量 950 项通过、5 项忽略，全 feature 串行复测 952 项通过、5 项忽略；fmt 与全部 target/feature 的 Clippy `-D warnings` 通过。首轮全 feature 在既有日志热切换用例中以 `0xc0000409 STATUS_STACK_BUFFER_OVERRUN` 异常退出、没有断言失败；该用例定向及同命令全量复测通过，不据此认定既有 Windows 异常已修复。未运行 Linux/macOS 实机或 Docker；页面验证见[服务端展示时区](../frontend/pages.md#服务端展示时区)。

2026-11-11 时区别名 CI 回归（历史配置，内嵌兜底新增前）：用户提供的失败日志显示 `US/Eastern` 被解析为 UTC，而旧用例固定期望原别名，结果为 940 项通过、1 项失败、5 项忽略。核对锁定的 Jiff 0.2.35：当时 manifest 只启用默认 feature，内嵌库用于 Windows/wasm，Linux 默认依赖系统时区数据库；未核实失败 runner 的 tzdata 包组成，不能将此次结果推广为 Linux 均不支持该别名。`resolve` 通过可注入名称查询分别严格覆盖“数据库返回规范名”和“名称不可用”两条路径，验证展示名称、时区对象、降级原因与禁止系统回退；不硬编码别名映射或放宽断言。当前生产名称查询已增加上文的内嵌规则兜底。

本轮本机证据：Windows / mise Rust 1.98.0，基线 `27b2290` 加工作树；`cargo test --offline --locked --manifest-path backend/Cargo.toml observability::timezone:: -- --test-threads=1` 5 项通过；`cargo test --offline --locked --manifest-path backend/Cargo.toml --all-features -- --test-threads=1` 复测 954 项通过、5 项忽略；`cargo fmt --manifest-path backend/Cargo.toml -- --check` 与全部 target/feature 的 Clippy `-D warnings` 通过。首轮全 feature 再次在既有日志热切换用例处以 `0xc0000409 STATUS_STACK_BUFFER_OVERRUN` 异常退出，无断言失败；该用例定向与全量复测通过，但异常原因未解决。本机串行结果不等于 Actions 默认并行验证；未重跑远端 Actions，也未执行 Linux/macOS 或容器验收。

2026-11-12 OpenWrt 时区回归：Windows / mise Rust 1.98.0，基线 `df5ea79` 加工作树；`cargo test --offline --manifest-path backend/Cargo.toml observability::timezone:: -- --test-threads=1` 12 项通过，包含无系统数据库的 UCI/显式 TZ、来源优先级、空/无效名称、命令失败、编码失败和独立进程启动告警脱敏；`cargo tree --offline --locked --manifest-path backend/Cargo.toml --target x86_64-unknown-linux-musl -e features -i jiff-tzdb` 确认 musl target 启用内嵌库。UCI 输出与读取失败通过注入覆盖，没有修改本机系统配置；本机未安装 Linux/musl target，未交叉编译、连接 OpenWrt 或部署二进制，不把依赖树与 mock 结果视为设备验收。

同轮 `cargo test --offline --locked --manifest-path backend/Cargo.toml --all-features -- --test-threads=1` 961 项通过、5 项忽略、0 项失败；`cargo clippy --offline --locked --manifest-path backend/Cargo.toml --all-targets --all-features -- -D warnings`、`cargo fmt --manifest-path backend/Cargo.toml -- --check`、项目文档检查和 `git diff --check` 均通过。未运行前端套件、Docker 或远端 Actions；API 字段及前端行为未修改。

## 静态资源与证据

[`assets.rs`](../../../backend/src/management/assets.rs) 在 `webui-embed` 下通过 `RustEmbed` 派生的 `WebAssets` 读取 `frontend/dist`，排除 map，处理 MIME、ETag、HEAD、条件请求和 fallback；打包脚本另行检查 dist/index.html，仓库没有自定义 `backend/build.rs`。

启用 embed feature 时，`ensure_available` 检查内嵌 index。**未启用该 feature 时检查返回 Ok，Management API 仍可启动，但没有 SPA 资源**：接受 HTML 的前端 fallback 返回 503，普通资源缺失返回 404。不能写成默认 binary 必须有 SPA 才能启动管理端。打包行为与历史 Windows 证据见[交付实现](../delivery.md)。

| 能力 | 代码实现 | 正式入口接线 | 验证证据 | 已知限制 |
| --- | --- | --- | --- | --- |
| setup/auth/session | router、AuthState、SessionStore | ManagementService -> DnsService | P1 Bearer 定向测试；P4 ticket/WS、登出 4401 与浏览器 Network/Storage | 未验证外部 HTTPS 代理 |
| users 首次写入 | `writer::set_webui_users`、ConfigStore 写锁与磁盘确认 | setup 写入；无启动恢复，watcher 不对账 | 2026-11-26 writer/store 单元测试；真实进程 setup 201 后用户写入源文件 | 完整跨平台 crash/权限矩阵待验收 |
| 配置/保留/历史/指标 v2 API | ManagementQueryService + DetailShardStore + MetricsOwner + RetentionCoordinator | app 注入 active ConfigStore、真实 coordinator/telemetry/metrics/retention/detail store | P5 release 的真实 SQLite、UDP/TCP/DoH 与 Bearer HTTP，见联合验收 | 外部 HTTPS 代理未验证 |
| v2 实时事件 | EventServices + ticket/session + replay owner | `/api/v2/events/ticket` 与 `/api/v2/events` | Rust 真实 socket；Windows UDP/HTTP/WS；浏览器 ticket/WS/reconnect | 外部 HTTPS、真实网络慢读饱和及跨平台未验证 |
| v2 配置保存与磁盘操作 | ConfigStore 条目级写回 + ServiceHost/ServiceControl | `/api/v2/config/save`、`/reload`、`/persist` 同步返回 | 2026-11-26 真实进程条目级保存、外改重新加载、409 冲突/覆盖、只读文件 `persisted: false` 后 persist、启动级字段重启，见[配置保存与磁盘操作](#配置保存与磁盘操作2026-11-26) | Linux、磁盘满和外部 HTTPS 代理未验证 |
| 内嵌 SPA | assets + build feature | bind 前 ensure_available | P5 release 三阶段打包、12 路由四档视口与浅深样例，见联合验收 | Actions/Linux/macOS 发布未验证 |
| 列表删除、入站引用、诊断与改密 API（2026-12-24） | [change.rs](../../../backend/src/config/change.rs)、[writer.rs](../../../backend/src/config/writer.rs)、[store.rs](../../../backend/src/config/store.rs)、[config_query.rs](../../../backend/src/management/config_query.rs)、[diagnostics.rs](../../../backend/src/management/diagnostics.rs)、[detail_query.rs](../../../backend/src/storage/detail_query.rs)、[policy.rs](../../../backend/src/dns/policy.rs)、[session.rs](../../../backend/src/management/session.rs)、[router.rs](../../../backend/src/management/router.rs) | 全部注册于正式 `/api/v2/*` 路由，受 Bearer（写/诊断额外要求 Origin/Fetch Metadata）与 `DiagnosticsGuard` 保护；[management-api-v2.yaml](../../../frontend/openapi/management-api-v2.yaml) 与 [management-v2.json](../../../backend/tests/fixtures/management-v2.json) 同步 | 2026-12-24 Windows（Rust 1.98.0）：`cargo fmt --check`、`cargo clippy --offline --locked --all-targets --all-features -- -D warnings` 与 `cargo test --offline --locked -- --test-threads=1`（954 通过、0 失败、5 忽略，含 `config::change` 删除校验及 `management::` 73 项契约/路由测试）通过；`pnpm run test:contract:v2` 10 项通过 | 尚未针对新增诊断/改密/刷新接口执行独立 live 进程 HTTP 联调或跨平台（Linux/macOS）验收 |

本页 2026-09-05 原核对仅有静态证据；后续 P1 的运行证据分别列在对应小节。已执行的 Bearer HTTP/浏览器验证不等于反向代理或完整配置事务故障矩阵均已验证。

当前完整默认/全特性 Cargo、前端和 Windows release 联合结果统一见 [WebUI 联合验收](../webui-acceptance.md)。原文分阶段测试数量只说明对应历史基线；旧 overview/单库 API 及其专用用例已删除，不作为当前查询证据。
