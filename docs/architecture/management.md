# Management 设计

> 文档状态：有效
>
> 适用范围：独立管理面、认证与会话、HTTP/WS API、初始化写入和 SPA 安全边界
>
> 最后评审：2026-10-04（局部：文本包含搜索与配置快照等待；其他范围沿用 2026-09-09）
>
> 2026-11-06 局部评审：配置单次保存、无状态影响预览和文件确认；其余范围沿原评审记录。
>
> 2026-11-10 局部评审：QueryRecord 可空 ECS、HTTP/WS 统一投影、载荷预算与详情授权边界；其余设计沿历史范围。
>
> 2026-11-11 局部评审：进程运行时返回服务端展示时区和明确 UTC 降级原因，与日志共用启动快照；整数时间契约不变。
>
> 2026-11-12 局部评审：展示时区增加 OpenWrt UCI 来源与内嵌规则兜底，沿用安全原因码；不改变其他管理或 retention 契约。
>
> 2026-11-13 局部评审：系统页只读内存分析、OS 历史与手动模块采集分离，以及超时/取消无晚到发布；其余设计沿历史范围。
>
> 2026-11-26 局部评审：配置读写重构——同步保存、reload/persist、摘要版本与磁盘状态、首用户写入；外部差异与组合采用下线。其余设计沿历史范围。
>
> 2026-12-24 局部评审：WebUI 交互重构配套 API 增量——配置模块列表项支持通过 `POST /api/v2/config/save` 内 `action: "delete"` 执行安全删除（不新增顶层 HTTP `DELETE`），模块读取补充 `inbound_references` 入站引用反查；新增 `GET /api/v2/config/summary`、`GET /api/v2/service/overview`、`POST /api/v2/diagnostics/route-simulate`、`POST /api/v2/diagnostics/upstream-test`、`POST /api/v2/resources/refresh` 与 `POST /api/v2/auth/change-password`。主动探测与刷新接口沿用 Bearer、Origin/Fetch Metadata 与并发/频控/超时上限，改密沿用写锁与全会话撤销后轮换当前会话语义。
>
> 2026-12-25 局部评审：实时指标暖机阈值统一缩短至 10 秒并新增 `no_samples` 区分无样本态（详规见[实时指标、规则集与 Hosts 交互规范](../rules/metrics-and-resources.md)）；Linux 运行目标切换至 `tikv-jemallocator` + `tikv-jemalloc-ctl` 探针以治理空闲堆滞留；新增按资源名寻址的受控本地文件型 Hosts 在线读写接口 `GET/POST /api/v2/hosts/{name}/content`（仅限已配置 `type: "file"` 资源、拒绝符号链接、带写锁与磁盘哈希冲突检测、原子写盘后立即热刷新）。

## 设计结论

Management 使用独立 HTTP listener 与 Axum router，不扩展 DoH 的有界 DNS parser。框架类型限定在 adapter 内；Runtime、Storage、Resource 和 DNS ports 只暴露领域类型。读数据通过 snapshot 或 `DetailShardStore`，不让 handler 持有 SQLx pool。

认证、配置、保留、历史、指标和实时事件统一使用 [v2 OpenAPI](../../frontend/openapi/management-api-v2.yaml)。旧 API 不重定向、不兼容，统一返回 JSON 404；认证与新页面必须成套切换。

v2 配置读写以 `ConfigStore` 的内存文档为唯一权威，模块严格白名单，`name` 为管理/引用键，`client_id` 只负责请求身份，普通编辑只有显式提供新值时才修改；历史记录保留写入时的旧 ID，不迁移、不重写，修改后旧记录与当前名称的关联随之断开。唯一的配置版本是正文 SHA-256 `config_digest`；配置先运行时应用后写盘，磁盘与内存的关系只投影为 `in_sync`/`modified`/`missing`/`unreadable`。外部变化只提示，只有显式 reload 才应用。正式链路已把 Bearer/Origin、handler、`ConfigStore`、typed client 与 SPA fallback 一并接入；不新增角色管理。

外部差异 Drawer 与组合采用已下线，由“重新加载”“写入磁盘”和保存冲突时的“重新加载后继续编辑”取代：后者依靠条目级写回，在外改基础上只替换本次编辑的条目。

服务指标在所有 transport 的同一 Runtime 接纳边界计数，使用进程级有界窗口和脱敏在线身份，不依赖详情存储。进程 RSS、CPU 和线程由一个受监督采样 owner 定期更新，HTTP 与后续 WS 只能读取同一快照，不能按页面或连接重复启动 OS 采样；暖机、容量截断、读取失败、平台不支持和观测中断必须显式不可用，不能填零伪装。

`/system/runtime` 的展示时区只描述进程启动时选择的 IANA 名称及安全降级原因，日志和页面使用同一权威；显式 `TZ` 优先，未设置时 OpenWrt 使用 UCI `zonename`、其他平台尝试系统时区。名称查询以系统规则优先、内嵌规则兜底，非法配置或缺少 IANA 名称时明确告警并退回 UTC。完整来源与失败契约见[服务端展示时区](../implementation/backend/management.md#服务端展示时区)。浏览器可用性由前端校验，不维护手工地区白名单。变更需重启；不向未认证入口公开进程信息，不返回环境或 UCI 原值、系统路径及命令输出，不改数据库、统计 UTC 日及现有 retention 调度语义。

内存分析将 OS 实测、已知载荷估算、计费权重和预算分别建模，不能把模块合计解释为 RSS，也不能以未归因空间判断泄漏或碎片。OS 历史复用唯一进程 owner，30 秒一轮、最多一小时/121 份真实样本；缺测不补零。普通 GET 只读已存结果，完整模块遍历只由显式 POST 触发，沿用 Bearer、Origin/Fetch Metadata 与 no-store，不属于配置 mutation，不变更 runtime revision。

完整分析在 DNS 热路径之外单槽执行，遍历与发布共用 5 秒预算；worker 持有槽位直到实际结束，但没有发布权。请求取消、超时或提交前 runtime revision 改变时，不发布半份或晚到快照。只保留最近两次成功模块快照，成功响应在释放槽位前冻结。规则按实际共享索引身份去重，使用编译期冻结缓存的紧凑载荷字节估算（O(1) 读取，避免触发冷规则页换入）；Linux 运行目标保持带 `_rjem_` 前缀的 `tikv-jemallocator` + `tikv-jemalloc-ctl`（兼容 OpenWrt `musl` 静态链接），采集真实活跃堆与可归还空闲页（版本标识 `jemalloc-stats-v1`）并支持周期/按需 `arena.4096.purge`/`decay`，在 Linux `gnu` 目标下同步采集 `mallinfo2()` 与调用 `malloc_trim(0)` 治理 C/SQLite 堆滞留，非 Linux 平台明确未采集；内存分析接口自身不维护/清空缓存、不重载规则。实现与验证边界见[内存分析](../implementation/backend/management.md#系统运行状态内存分析)。

实时事件使用独立的有界 WS owner。浏览器先以业务 Bearer 向同源 ticket 端点换取 30 秒单次凭据，再通过 `Sec-WebSocket-Protocol` 传递；服务端协商响应只保留固定协议名，不能回显 ticket。upgrade 必须精确校验 `public_origin`，不接受 URL query token、业务 Cookie 或 Authorization 后备。握手后持续复核同一 SessionStore，登出、到期、用户认证变化和 shutdown 都回收连接；长连接不受普通 HTTP 15 秒 timeout 误杀，但仍受连接、订阅、帧、队列、心跳和写入预算约束。

解析记录只在详情事务 commit 后按 `stream_epoch + sequence` 发布。HTTP 快照返回 commit cursor 与共同保留 revision，订阅携带二者，服务端只在 epoch、水位和 replay 范围连续时补发；任何进程重启、cursor 缺口、缓冲溢出或保留 revision 变化都返回 `resync_required`。客户端必须按稳定记录 ID 去重并重新读取 HTTP 权威快照，不能把 event time 当游标或宣称无限回放。

请求级 ECS 是受保护解析详情的一部分，request、upstream、cache_match、refresh 四组事实来自执行时的原始 query、实际选中 leaf/response、实际命中候选与关联任务，不按当前配置恢复旧事实。独立可空 ecs_json 与基础行同事务持久化，execution_json 的严格字段集合保持不变；一次 commit 后冻结，不增加按 ID 回写事件。search、detail、WS push/replay 使用相同 QueryRecord 投影，字段缺省/null 兼容旧记录。新增载荷参与既有 replay 估算与真实出站字节限额，超限明确关闭或 resync，不静默裁掉 ECS；原有鉴权、Origin、会话和 retention 边界不扩大。精确 schema 由 OpenAPI 维护，接线与兼容证据见[请求级 ECS 统一投影](../implementation/backend/management.md#请求级-ecs-统一投影)。

域名、当前客户端名称、请求 IP 采用 ASCII 忽略大小写的字面文本包含搜索，HTTP 历史、WS 在线和 replay 共用规范化及过滤语义。完整 IP 仍先规范化，地址片段不是 CIDR 查询；`%`、`_`、`*` 不解释为通配符。全部过滤在服务端分页前完成，客户端名称先解析为完整当前目录 ID 集合。包含搜索以时间窗口、页大小和 deadline 限制成本，不引入额外全文索引。

配置读取无锁返回当前文档，不读磁盘；文档自带 runtime 代次，与 coordinator 当前代次不一致时仍返回可重试的 `SERVICE_UNAVAILABLE`。写请求只携带变更和两个显式标志（`overwrite_disk`、`confirm_retention_shortening`），不携带版本、operation ID 或验证票据。保存、重新加载、写入磁盘与首用户 setup 共用一把进程内写锁，竞争时立即返回 `OPERATION_BUSY`。

保存同步返回最终结果：磁盘已被修改且未选择覆盖时返回 `CONFIG_FILE_CHANGED`（附 `disk.status`），缩短历史保留范围未确认时返回 `CONFIRMATION_REQUIRED`，变更或布局非法返回 `VALIDATION_FAILED`，prepare 或换代失败返回 `APPLY_FAILED` 且旧 Runtime 不变；成功响应带 `persisted`，`false` 表示已生效但未写入磁盘、重启后丢失，并由全局提示提供写入磁盘。列表模块支持通过 `action: "delete"` 删除条目，删除仍经完整 `ConfigV2::validate` 与依赖检查（仍被引用或删除最后一项必需配置会被拒绝），不提供顶层 HTTP `DELETE` 端点。模块读取额外投影 `inbound_references` 供前端在删除前提示影响范围。

新增聚合与诊断端点均受 Bearer 保护（写/触发类额外校验 Origin/Fetch Metadata）：`GET /api/v2/config/summary` 返回各模块计数、名称与数据面摘要；`GET /api/v2/service/overview` 基于只读详情分片汇总 1h/24h 来源分布、缓存命中率与上游平均延迟/成功率；`POST /api/v2/diagnostics/route-simulate` 在内存纯执行完整路由决策树，不发网络请求；`POST /api/v2/diagnostics/upstream-test` 受全局并发上限与单用户频控保护，按真实配置协议与代理向目标上游或上游组发起有界探测；`POST /api/v2/resources/refresh` 主动刷新指定或全部 Hosts/规则集并返回逐项安全诊断；`POST /api/v2/auth/change-password` 校验原密码与新密码强度后原子更新 `webui.users` 中目标用户 Argon2id hash，撤销该用户其余会话并轮换签发当前会话凭据。handler 在独立任务中执行保存，HTTP 断开不中断已开始的换代与写盘；换代回执丢失按 runtime 代次判定，不产生“结果未知”。同条目后提交覆盖，其他条目保留，旧名称缺失和新名称冲突明确拒绝。不提供 validate 预览，保留策略 preview 只采样并返回预览，不要求配置版本。旧请求封套与旧路由（apply、validate、operations、files）严格拒绝，前后端必须成套更新。

## 生命周期与失败

- `webui.enable: false` 时不创建管理服务；启用时必须成功绑定，不能静默退化为仅 DNS 服务。
- 启动不恢复配置事务，旧版本遗留 journal 旁文件只告警；配置严格校验、DNS/management endpoint 冲突检查和依赖准备失败均阻止启动。
- 管理 accept loop 与连接纳入 Supervisor。单连接/请求错误局部失败，不可恢复入口错误或重试耗尽触发进程优雅关闭。
- 停机撤销 session、停止新请求并在统一预算内 drain。management 不能无限延长 DNS/Storage 的关闭时间。
- listener 与浏览器 origin 属于进程配置，变更需重启：保存和 reload 照常采纳新值，Runtime 保持启动值，系统运行状态页提示需重启。已应用的用户或 password hash 变化撤销既有 session，普通配置和用户排序变化不撤销；首用户 setup 不撤销刚签发的 session；仅观测外部文件不能发布认证或回收会话。

## 初始化与配置事务

```text
users empty -> setup_required
  -> validate credentials -> generate password hash
  -> ConfigStore write (source + mirror) -> publish auth snapshot -> issue session -> ready
```

`GET auth/setup` 只返回 required/ready，不泄漏用户名或数量。setup 只允许空用户状态一次性创建首用户；写锁竞争、已有用户或磁盘与内存不一致必须显式冲突，不能覆盖配置。

初始化只经 writer 替换源 YAML 的 `webui.users`，不序列化 `ResolvedConfig`，不解析并落盘 SecretRef 值；候选重新严格解析并确认只新增该用户，原子写入源文件后再写镜像，写盘失败时不发布认证。完整写入不变量唯一维护于 [Config 设计](backend/modules/config.md#12-配置文档与写锁)，实际接线和限制见[管理端实现](../implementation/backend/management.md#首次用户写入)。

密码不 trim 或 Unicode 改写。新 hash 使用独立随机 salt 的 Argon2id，兼容验证既有 bcrypt；参数固定于代码并接受平台性能验收，不提供任意调弱的配置。明文、hash、token 不进入 Debug、日志、metrics 或错误正文。

## 会话与同源安全

- 登录后的业务接口只接受 `Authorization: Bearer <access_token>`，不回退到 Cookie 或 URL query。访问 token 与刷新凭据分别使用至少 256 bit 随机熵，服务端复用同一有界会话权威；不引入 JWT、角色或第二份认证数据库。
- 初始化、登录和同源 POST 刷新接口可以返回短期 access token，前端仅在内存保存；普通 session、配置和业务响应不返回认证 token。刷新凭据只经 HttpOnly Cookie 传输，不能当作 Bearer；Cookie 不再直接授权业务请求。
- Cookie 固定 `HttpOnly`、`SameSite=Strict`、`Path=/`，不设置 `Domain`。HTTPS origin 使用 `__Host-fluxdns_session` 与 `Secure`；HTTP origin 使用 `fluxdns_session` 且不能设置 `Secure`。
- session 同时受绝对/空闲期限、全局/单用户容量限制；退出、显式认证内容更新和进程重启使相关 session 失效。具体常量以 [session.rs](../../backend/src/management/session.rs) 为准。
- 并发刷新复用当前访问凭据，临近过期才换发；旧访问凭据只保留到原期限，避免在途请求或其他 tab 被提前注销。退出/会话失效同时撤销关联凭据；前端拒绝迟到刷新结果恢复已结束会话，也不让旧请求的 401 清除新登录。业务请求收到 401 时先换发访问凭据并重放一次，只有刷新凭据也失效才结束登录态；5xx 与结果未知不重放。会话存在期间前端以同一刷新接口保活，界面空闲不再触发服务端空闲回收。
- Management 在同一独立 listener 提供 HTTP 与 WS；`public_origin` 是浏览器唯一可接受的绝对 HTTP/HTTPS origin，不含凭据、路径、query 或 fragment。WS origin 与 ticket 签发也使用这个权威。
- 同源判断不能根据 `X-Forwarded-Proto` 或 `X-Forwarded-Host` 放宽。Origin/Fetch Metadata、限流、大小/并发/超时保护必须在统一边界实施。
- 前端不能把密码、hash、token 存入 URL、localStorage、sessionStorage 或查询缓存。认证响应使用 no-store，访问 token 在进入 AuthProvider 前剥离；业务写请求的未知结果不触发自动刷新重放。未经另行评审不增加通用写 API。

HTTP 直连不提供传输加密，只适用于 loopback/可信隔离管理网；真实浏览器与反向代理观察的证据边界见[管理端实现](../implementation/backend/management.md)。

## 路由、数据与静态文件

路由优先级是 setup/auth、正式 `/api/v2/*` 配置/历史/指标、WS ticket 与 upgrade、未知 `/api/*` 的 JSON 错误、内嵌静态资源、满足条件的 SPA fallback。只有接受 HTML 的无扩展名 GET/HEAD 前端路径可以回退 `index.html`；资源缺失和未知 API 不得伪装成成功页面。

API 使用统一 request ID、错误 envelope 和有界安全错误；错误正文不返回 SQL、绝对配置路径、SecretRef、hash、token 或 backtrace。仅认证专用成功响应返回 access token，刷新凭据永不进入正文。查询使用只读连接、固定模板、参数绑定、分页和时间窗口上限。

2026-11-08 局部评审：稳定错误码与可选安全诊断分离，HTTP 失败与保存结果共用诊断投影，字段以 [OpenAPI](../../frontend/openapi/management-api-v2.yaml) 为准。诊断只由类型化错误生成受审查文案和安全数字/枚举，可附管理面已有的资源标识；不得直接回显底层错误链。2026-11-26 起不再有异步操作或 operation ID；前端不能把 `persisted: false`、超时或网络中断解释为配置未生效，也不能据此自动重放写入。实现和证据见[安全错误诊断](../implementation/backend/management.md#安全错误诊断与操作关联)。

所有 authenticated WebUI 用户可以读取 canonical qname、有效 client IP、真实配置 ID、upstream provenance 与有界 answer。该授权范围不等同普通日志/metrics允许这些内容。不读取旧版脱敏详情；新记录的缺失或截断状态必须据实展示。始终禁止 DNS wire、request digest、route 原文与秘密配置进入 API。

静态响应提供 CSP、`nosniff`、正确 MIME、ETag/HEAD/条件缓存；HTML 与 API 使用保守缓存策略，带内容 hash 的资源可长期缓存。生产构建不包含 source map 或 mock worker。是否真的在无外部资源机器上可用由[交付证据](../implementation/delivery.md)证明，不能由 `webui-embed` 名称推断。
