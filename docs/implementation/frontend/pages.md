# 前端页面与查询实现

> 文档状态：有效
>
> 适用范围：已接入路由、页面数据源、查询状态和实际能力范围
>
> 最后核对：2026-09-30（服务状态趋势图两轴单格候选加密到 1.2/1.25 的局部核对；服务状态指标推送与速率卡片口径沿用 2026-09-27，逐秒 RPM 与 CPU 卡片沿用 2026-09-26，解析记录路由列标签行沿用 2026-09-25，其余沿用原核对范围）
>
> 核对基线：`9555c38` 加本次工作树变更；本轮核对范围仅限服务状态趋势图两轴的刻度取值，其余范围按原日期和基线解释
>
> 2026-10-04 增量核对：`eb428f92cdc3acda836547107ef2f56f6d988249` 加本次工作树；仅核对三项包含搜索、配置读取恢复与策略覆盖编辑，其余范围沿用上述历史记录
>
> 2026-10-06 增量核对：`94dae99` 加本次工作树；仅核对 `/clients` 列表、编辑抽屉与客户端 ID 修改确认的重设计，其余范围沿用上述历史记录
>
> 2026-11-07 增量核对：`1c98be1` 加本次工作树；仅核对局域网 HTTP 下配置操作 ID 与客户端 ID 的共享生成及保存回归，其余范围沿用上述历史记录
>
> 2026-11-07 增量核对：`aa0fedf` 加本次工作树；仅核对上游 JSON 内联映射的格式提示、语法校验和保存拦截，以及 DoH 编辑器的显式 IP/ID 入口说明，其余范围沿用上述历史记录
>
> 2026-11-07 增量核对：`1a226a8` 加本次工作树；仅核对 DoH 文案回归用例的按钮定位优化与测试证据，页面行为和其余历史范围不变
>
> 2026-11-08 增量核对：基线 `bfece26` 加本次工作树，范围限 DoH 编辑器的新路由提示及客户端页面的显式/隐式 ID 地址生成；本次验证见[证据与限制](#证据与限制)，其余历史范围未重新核对。
>
> 2026-11-10 增量核对：基线 `d7c7792f4c8c44961e4d004c74a29b53e225552d` 加工作树，仅核对解析记录六列布局、UTC、分层详情与请求级 ECS；其余页面仍按原核对范围解释。
>
> 2026-11-10 增量核对：基线 `6fde43c7a88e4e4dedd678a6197b7c2bec0cc28d` 加工作树，范围仅限解析详情可见性等待的测试修复，页面行为不变。Windows / Node.js 26.8.1 / pnpm 11.25.0：定向 21 项、默认 worker 配置下完整 45 文件 287 项测试、typecheck 与生产构建通过；未重新验证 Ubuntu Actions 与真实浏览器动画。
>
> 2026-11-10 ECS 自定义兜底增量核对：基线 `f73514297f7df3925ff0f912840210e4acdd1046` 加工作树，范围限五层 ECS 编辑、摘要和诊断契约；验证边界见下文策略覆盖编辑，不刷新既有真实浏览器验收结论。
>
> 2026-11-11 展示时区增量核对：基线 `2f41904` 加工作树，限应用时区入口、三个时间页面及自然日筛选；数据库/API 的 UTC 毫秒契约不变。
>
> 2026-11-12 时区标识增量核对：基线 `ca55de1` 加工作树，仅调整解析记录的列表标题与实时状态时区标识，不改变服务端时区选择、日期筛选或 UTC 毫秒契约。
>
> 2026-11-13 内存分析增量核对：基线 `ddbc49b` 加工作树，范围限系统页新增内存卡片、查询/采集状态、真实样本趋势与口径；本批证据和平台限制见下方内存分析小节，其余页面沿历史范围。
>
> 2026-11-26 配置读写增量核对：基线 `be19359` 加工作树，仅更新配置读取失败表现、操作 ID/未决操作删除及两条能力表行；保存结果与磁盘状态见[前端应用实现](application.md#配置保存与磁盘状态2026-11-26)，其余页面沿历史范围。
>
> 2026-12-24 全站 UI 重构增量核对：12 个受保护页面及登录/初始化页全部去除装饰性副标题与内联长段说明，配置模块统一迁移至右侧 `ConfigFormDrawer`、`SafeDeleteModal` 与真实入站引用计数，并接入 `service/overview`、`config/summary`、`route-simulate`、`upstream-test`、`resources/refresh` 与 `change-password`；验证边界见下方证据表。
>
> 2026-12-25 服务状态报表与折叠侧栏增量核对：修复折叠侧边栏分组标题被 `!important` 样式裁切的问题并统一全站 6px 细圆角滚动条；`/dashboard` 升级为 4+3 顶区（新增响应客户端平均响应时间与上游平均响应时间/请求数）、双模式趋势图（请求速率 / 响应延迟）及同页完整统计报表（`1h/24h/7d/30d`、客户端请求数排行、域名查询排行、时段分布与 QTYPE/RCODE/协议分布），显式区分详情库/内存实时回退/接口错误；`/queries` 支持接收 URL 查询参数（`qname`、`client_name`、`client_ip` 等）实现报表下钻。
>
> 2026-12-25 低噪音系统页、规则集刷新报表、代理一键测速与结构化 Hosts 编辑增量核对：`/system-runtime` 按「避免不必要的辅助标签和说明文字，让布局本身传达信息」原则重构为 4 卡精简 KPI + 去重单行 OS 构成带 + 可点击展开详情的内存模块表 + 对称 5 行「运行环境 / 数据面摘要」；`/rule-sets` 缩窄「位置」列仅展示末尾文件名（悬停看完整路径/URL）、中文化状态胶囊、新增「最近刷新」结果列及下方「刷新记录」日志报表（消费 `GET /api/v2/resources/refresh-logs`）；`/proxies` 新增测速目标预设、「全部测试」及单行一键测试（消费 `POST /api/v2/diagnostics/outbound-test`）；`/hosts` 与 `/upstreams`（Hosts 类型）统一接入 740px 宽抽屉的 [`StructuredHostsEditor`](../../../frontend/src/shared/components/StructuredHostsEditor.tsx) 可视化/原始文本双向编辑器。
>
> 2026-12-25 10 秒暖机、规则覆盖度标识与文件型 Hosts 在线可视化编辑增量核对：[`DashboardPage`](../../../frontend/src/modules/dashboard/DashboardPage.tsx) 与 [`rateTrend.ts`](../../../frontend/src/modules/dashboard/rateTrend.ts) 对齐 10 秒统一暖机门槛并新增 `no_samples`「暂无样本」文案；[`RuleSetsPage`](../../../frontend/src/modules/rule-sets/RuleSetsPage.tsx) 新增「加载范围」列标明「全量」或「忽略部分」及对应计数；[`StructuredHostsEditor`](../../../frontend/src/shared/components/StructuredHostsEditor.tsx) 消除抽屉挂载/格式切换竞态并放宽下划线域名与纯禁用条目校验，[`HostsPage`](../../../frontend/src/modules/hosts/HostsPage.tsx) 接入 `GET/POST /api/v2/hosts/{name}/content` 支持本地文件型 Hosts 默认可视化编辑、冲突提示与保存后即时热刷新；[`memory-model.ts`](../../../frontend/src/modules/system/memory-model.ts) 接入 `jemalloc-stats-v1` 实测探针。
>
> 2026-12-25 顶栏账号迁移、服务状态与解析记录体验升级增量核对：[`AppLayout`](../../../frontend/src/shared/components/AppLayout.tsx) 将账号信息与修改密码/退出登录迁至顶栏右上角下拉菜单，并修复 `.app-header` 行高污染统一顶栏胶囊尺寸；[`SystemPage`](../../../frontend/src/modules/system/SystemPage.tsx) 在页头与「运行环境」首行展示 `v{version}` 版本胶囊；[`OnlineClientsPopover`](../../../frontend/src/shared/components/OnlineClientsPopover.tsx) 接入 `GET /api/v2/service/online-clients`，在服务状态与系统运行状态页支持 60s 在线客户端悬浮预览、点击分页搜索及跳转 `/queries` 预填筛选；[`DashboardPage`](../../../frontend/src/modules/dashboard/DashboardPage.tsx) 统计报表默认切换为 `1h`，美化 4+3 顶部状态卡并将「上游响应」进度条改为回源请求量占比加三列对齐排版；[`QueriesPage`](../../../frontend/src/modules/queries/QueriesPage.tsx) 与 [`QueryEcsSummary`](../../../frontend/src/modules/queries/QueryEcsSummary.tsx) 默认筛选改为「今天」、客户端列支持名称与 IP 点击快筛、重构详情浮窗修复耗时标签重复，并在缓存命中时突出查找网段 `lookup_cidr` 与异构成员 ECS 组合明细。

## 路由与数据源

路由由 [`App`](../../../frontend/src/app/App.tsx) 注册，各模块按 Page -> hook -> api -> shared client 访问后端；全部字段以唯一 [v2 OpenAPI](../../../frontend/openapi/management-api-v2.yaml) 为准。

| 路径 | 代码入口 | 数据/功能 |
| --- | --- | --- |
| `/initialize` | [InitializePage](../../../frontend/src/modules/auth/InitializePage.tsx) | setup 状态与首用户创建、竞争冲突刷新 |
| `/login` | [LoginPage](../../../frontend/src/modules/auth/LoginPage.tsx) | 登录签发内存 Bearer，HttpOnly Cookie 仅用于认证刷新 |
| `/dashboard` | [DashboardPage](../../../frontend/src/modules/dashboard/DashboardPage.tsx) | v2 HTTP/WS 的实时 QPS/RPM、平均响应时间、上游平均响应（含请求数/成功率）、在线客户端/RSS/CPU 紧凑条、双模式趋势图（请求速率 / 响应延迟）与同页统计报表（来源分布、上游响应、数据面摘要、客户端与域名排行、时段与 QTYPE/RCODE/协议分布） |
| `/queries` | [QueriesPage](../../../frontend/src/modules/queries/QueriesPage.tsx) | v2 cursor 查询、身份/来源/Answer、实时缓冲、稳定详情及 URL 参数下钻预填 |
| `/system-runtime` | [SystemPage](../../../frontend/src/modules/system/SystemPage.tsx) | v2 进程采样、版本/启动时间及分层内存分析 |
| `/listeners` | [ListenersPage](../../../frontend/src/modules/listeners/ListenersPage.tsx) | UDP/TCP/DoH 类型化列表、运行状态列与编辑；标题区与 服务状态／解析记录 同构，只显示同步胶囊，不显示 revision |
| `/upstreams` | [UpstreamsPage](../../../frontend/src/modules/upstreams/UpstreamsPage.tsx) | Hosts/DoH/Group 类型化读写及“上游 / 上游组”URL tab；上游组超时用“数字 + 单位”编辑，默认秒 |
| `/dns-settings` | [DnsSettingsPage](../../../frontend/src/modules/dns-settings/DnsSettingsPage.tsx) | DNS/cache/TTL/ECS/详情与 R/G/T 预览保存；存储大小按 KB／MB／GB 可读单位展示 |
| `/strategies` | [StrategiesPage](../../../frontend/src/modules/strategies/StrategiesPage.tsx) | 有序规则和 cache/TTL/ECS 继承/覆盖 |
| `/hosts` | [HostsPage](../../../frontend/src/modules/hosts/HostsPage.tsx) | const/file 来源、运行状态与类型化编辑 |
| `/rule-sets` | [RuleSetsPage](../../../frontend/src/modules/rule-sets/RuleSetsPage.tsx) | const/file/remote 与 json/clash/dat 分支 |
| `/clients` | [ClientsPage](../../../frontend/src/modules/clients/ClientsPage.tsx) | 概览卡与分段筛选、name/client_id 分离与复制、IP/CIDR 折叠、仅列非继承覆盖项；右侧抽屉编辑，ID 修改需勾选确认 |
| `/proxies` | [ProxiesPage](../../../frontend/src/modules/proxies/ProxiesPage.tsx) | SOCKS5 SecretRef env/file/内联 URL；内联形式的密码位以占位符 `FLUXDNS_REDACTED_SECRET` 回显，未改动时后端恢复原密码 |
| `/system-settings` | [SystemSettingsPage](../../../frontend/src/modules/system-settings/SystemSettingsPage.tsx) | 启动字段只读、logs enable/level/path 热编辑 |

12 个目标入口都已进入 router；`/dashboard` 与 `/queries` 已接入 v2 HTTP/WS，`/system-runtime` 接入 BC-23 的 v2 进程查询并统一返回版本与启动时间，其余九个 P3 配置入口接入 v2 typed module API。原 `/runtime`、`/health`、`/statistics`、`/resources`、`/system` 不再注册且返回正常 404；旧页面源码、API/hooks、兼容 fixture 和 v1 类型已删除。

所有配置 Duration 字段（DNS 缓存失败 TTL／乐观回答 TTL／最大陈旧时间／快照周期／TTL 覆盖上下限、Hosts 检查周期、规则集更新周期、客户端与策略 TTL 覆盖、上游组主要超时与回退超时）统一用共享 [`DurationInput`](../../../frontend/src/shared/components/DurationInput.tsx) 的「数值 + 单位」编辑，单位只提供毫秒/秒/分钟/小时/天且默认秒；规则集刷新列等摘要展示经 [`formatDurationText`](../../../frontend/src/shared/config/form-values.ts) 输出可感知单位，回填时把后端回显（紧凑串，或历史配置残留的纳秒串）归一化成紧凑 duration。

上游 Hosts 编辑器选择 JSON 时，由 [`hostsJsonError`](../../../frontend/src/modules/upstreams/hosts-json.ts) 校验严格 JSON 语法和顶层映射对象；输入框下常驻双引号、逗号、禁止注释/末尾逗号的说明，空值显示带条目分隔的示例，并关闭浏览器拼写检查以免混淆语法错误。输入/失焦校验使用 300ms 防抖，切换格式重新校验；错误位置优先取浏览器返回的行列或字符位置，缺少位置时仅显示通用中文提示，不回显解析器中的原始映射片段。保存统一经 `Form.submit` / `onFinish`，校验失败保留草稿且不发送 apply；通过后提交原文，不自动格式化或改写内容。Hosts 行格式不应用 JSON 规则，IP/记录类型等业务约束仍由后端校验；本批不扩展其他 JSON 输入入口或新增编辑器依赖。

监听入口的 DoH 路由编辑区在 [`ListenersPage`](../../../frontend/src/modules/listeners/ListenersPage.tsx) 常驻说明：裸路径可以不带 ID 或追加一个非空 ID 段，无需分别添加两种入口；显式 `{client_id}` 模板的 ID 必填，固定段优先，同样段结构下显式模板优先于裸路由隐式 ID。该提示不自动改写既有路由；实际匹配、配置校验、canonical route ID 及其他路由可能捕获短路径的边界以[配置参考](../configuration.md)为准。

客户端的 [`clientRouteTemplates`](../../../frontend/src/modules/clients/client-view.ts) 同时收集显式模板和裸路由的隐式 ID 模板，尾随斜杠沿用已有分隔符；按配置顺序去重后代入新 ID，供确认弹窗显示 DoH 地址。该转换只用于地址提示，不改写监听配置。

## 查询与缓存行为

[`createAppQueryClient`](../../../frontend/src/app/query-client.ts) 默认 staleTime 10 秒、gcTime 5 分钟，重新聚焦/联网可 refetch；mutation 不重试。取消、401、403 不重试，retryable API 错误有限重试并考虑 Retry-After。

配置模块的 `config-v2` 查询通过 [`read-retry.ts`](../../../frontend/src/shared/config/read-retry.ts) 对瞬时 `OPERATION_BUSY`/服务不可用最多重试 3 次，间隔 250/500/1000 ms 加抖动；取消和认证错误不追加该读取重试。已有数据刷新失败时 `PageState.hasData` 保留内容，局部提示读取失败；配置状态无数据时不渲染 `ConfigSyncBadge`，模块数据缺失时新增入口禁用。配置弹窗只在打开时初始化草稿，refetch 不覆盖输入；保存同步返回结果，摘要变化提示与冲突处理见[配置保存与磁盘状态](application.md#配置保存与磁盘状态2026-11-26)。

配置保存不再使用 operation 轮询、未决操作记录或操作 ID；`operation.ts` 与 `pending-operation.ts` 已于 2026-11-26 删除。客户端 `generateClientId` 继续复用 [`generateUuidV4`](../../../frontend/src/shared/uuid/index.ts)，直接使用 `crypto.getRandomValues` 生成 UUID v4，不依赖仅在安全上下文提供的 `crypto.randomUUID`，因此局域网 HTTP 下仍可生成客户端 ID。

dashboard 先取 v2 HTTP 快照再订阅 WS metrics；订阅后的逐秒序列由全量基线和之后每秒的增量帧拼装（[`metricsSeries`](../../../frontend/src/shared/api/metricsSeries.ts)），缺基线、增量与基线不连续或帧内本身有洞时丢弃本地序列并重新订阅，绝不把带洞序列当连续曲线绘图。system runtime 和全局配置状态仍使用 30 秒可见性轮询；页面隐藏时 dashboard 释放订阅，恢复先 refetch。P3 模块页面按 module query key 读取，保存后只失效目标和类型化依赖，不复制整份配置到全局 store。

DashboardPage 的“深色样例/浅色显示”只切换本页 CSS 外观，指标和共享订阅保持不变；离开页面不保存主题。深色文字、缺数提示、双曲线/轴线和按钮采用独立对比色，沿用图表键盘名称与响应式容器。

[`DashboardPage`](../../../frontend/src/modules/dashboard/DashboardPage.tsx) 顶区采用 4 张核心 DNS KPI 卡（实时 QPS、实时 RPM、平均响应时间、上游平均响应）加下方 3 格紧凑系统条（在线客户端、当前内存、CPU 占用）：大号数值与单位分开排版，不可用时保留原始原因说明而不伪造零值。两张速率卡片的主值取窗口内原始计数、不做除法：实时 QPS 是最近一个完整秒的请求数（逐秒桶的末位样本），实时 RPM 是过去 60 秒请求数（滚动求和的末位样本），因此与趋势图两条曲线的末端点同口径；平均值统一取近 600 秒窗口，平均 QPS 由后端 `rpm` 标量 ÷ 60 得到、平均 RPM 直接取 `rpm`，后端 `qps` 标量（近 60 秒均值）不再在本页显示。平均响应时间展示近 60 秒响应客户端均值（ms）及近 10 分钟均值；上游平均响应展示近 60 秒发往上游均值（ms，含前台回源与后台乐观刷新）及 60 秒请求数与成功率。主值与平均值各自独立降级；CPU 与 RSS 复用同一进程采样快照，CPU 以占满一个核心为 100%，多线程可超过 100%。页头“实时连接正常”仅在 WS 为 `open`、快照未过期且查询无错误时出现；过期按本地收到指标的时刻判定，连续 3 个推送周期（3 秒）没有新数据才提示延迟，不与服务端 `sampled_at_ms` 相减。

[`DashboardPage`](../../../frontend/src/modules/dashboard/DashboardPage.tsx) 在趋势图下方直接承载「统计报表」区，提供 `1h / 24h / 7d / 30d` 窗口切换与手动刷新，包含三列分析卡（来源分布环形图、上游响应条与测速入口、数据面摘要与数据源状态徽标）、双列 4 列定宽零横向滚动条排行表（客户端请求数排行支持按客户端/按源 IP、Top 10/20/50 与本地过滤；域名查询排行支持最热门/慢查询/异常 NX、Top 10/20/50 与本地过滤）以及底部时段堆叠柱图和 QTYPE/RCODE/协议分布。点击排行行通过路由查询参数跳转到 `/queries` 自动预填筛选。当详情库未启用、当前窗口无落盘或存储降级时显示温和的内存实时回退提示条；接口失败时显示明确错误提示与重试按钮，不将异常伪装为无数据。

[`MetricsTrendChart`](../../../frontend/src/modules/dashboard/MetricsTrendChart.tsx) 支持在「请求速率 (QPS/RPM)」与「响应延迟 (客户端均耗/上游均耗 ms)」两种模式间切换，均复用同一逐秒时间轴与响应式 SVG 引擎，且均可点击图例切换单条曲线显隐；请求速率模式在同一绘图区显示 QPS 蓝线和 RPM 青绿色线，分别标注左轴请求/秒、右轴请求/分钟；响应延迟模式消费后端逐秒输出的过去 60 秒滚动加权均耗，两条曲线共享单一左 Y 轴（默认 Symlog 对数刻度以兼顾常态低延迟与长尾尖刺，可一键切换线性刻度，且隐藏单条曲线时纵轴按可见系列动态重算），配柔和渐变面积填充、底部 5 秒请求活跃度微条，并在提示框标明「过去 60 秒滚动均值」及区分「无请求 / 无回源」与「暂不可用」；连续 60 秒无样本时仍保持断开不插值。两条速率线都逐秒一个点，RPM 由 [`rateTrend`](../../../frontend/src/modules/dashboard/rateTrend.ts) 把快照逐秒 `qps_trend`（订阅基线加每秒增量拼装出的序列）与页面本地保留的最近 120 秒缓存合并后按过去 60 秒滚动求和得出，同一秒以最新快照为准，因此不依赖后端分钟级 `rpm_trend`：后端快照自带窗口起点前 60 秒前瞻秒桶，窗口最左一分钟也有完整求和窗口，只有服务启动不足 660 秒时才按 warmup 给出已覆盖秒数；缺口秒会让其后 60 秒断线，相邻可用样本间隔过大也断开连线，都不用部分窗口凑数。两个轴独立线性缩放，`axisMaximum` 把单格刻度取为不小于峰值四分之一的最小易读整数值：倍数取 1/1.2/1.25/1.5/2/2.5/3/4/5/6/8/10，小量级下非整数倍数被过滤成 1/2/3/4/5/6/8/10，10 倍量级起为 120/125/150/200/250/300/400/500/600/800/1000；轴上限恒为单格的四倍且不额外留余量，因此两轴刻度始终是整数并与同一组五条网格线对齐；横轴标签按分钟给出并在窄屏放宽到 2/5 分钟。采样时间、时间范围、横轴和提示框统一使用服务端展示时区，偏移按各自时间点计算。窗口外样本不参与刻度或选点，不可用区间不连接，孤立有效样本保留为圆端点；空趋势和全不可用趋势有明确提示。提示框由悬停、点按或键盘聚焦显示，离开交互后收起，避免常驻遮挡窄屏曲线；方向键、Home/End 沿共享时间轴按秒选择各序列最近样本，圆点位于该样本实际时间。ResizeObserver 让 SVG 使用容器像素宽度，保持轴文字大小，并在窄屏减少时间刻度。

[`QueriesPage`](../../../frontend/src/modules/queries/QueriesPage.tsx) 使用 `POST /api/v2/queries/search` 的 opaque previous/next cursor，默认最近 7 天、10 条、发生时间降序，保留 10/20/50/100 条选项；页面显式提交页大小，不改变后端默认值。域名、当前客户端名称、原始/历史匹配 ID、请求 IP、协议、来源、QTYPE、RCODE、结果与缓存状态均在服务端分页前过滤，不伪造页码或总数。query key 包含规范化请求，过滤、排序或页大小变化清除 cursor、实时缓冲和详情。

域名、客户端名称和请求 IP 输入均表示字面包含搜索，输入提示分别为关键词/地址片段；HTTP 与 WS 发送同一过滤条件。匹配和完整 IP 规范化由后端完成，CIDR 不是网段查询，`%/_/*` 不是通配符；前端不按当前页结果做本地过滤。

解析记录自动刷新默认开启。HTTP 快照后共享 events client 携带快照 cursor、retention revision 和同一过滤器订阅 WS 增量，不轮询整个列表，按稳定 ID 去重。默认倒序首页无详情时直接合并；详情打开或浏览历史页时进入 500 条/2 MiB 缓冲，新记录提示并入列表工具栏。完整记录（含 ECS）的实际 UTF-8 JSON 字节参与预算，超限或服务端 resync 重新读取 HTTP 权威快照。关闭自动刷新或页面隐藏时释放订阅，恢复可见先重新同步。

桌面非模态 Popover 冻结 record、ECS、目录 revision 和当前列表；120ms 悬停打开、移出触发器和浮层 180ms 后关闭，点击固定/切换，内部点击和选择文本不关闭，提供复制、固定/取消固定与关闭操作。优先 `rightTop`、自动翻转/调整，外宽约 480px，正文受视口高度限制并内部滚动。Esc 或显式关闭后按稳定 ID 寻找仍可用触发节点恢复焦点，并抑制焦点导致的立即重开；外部指针关闭保留用户新选择的焦点，不抢走筛选输入。`≤760px` 改为记录卡片和 Ant Design 底部 Drawer，保留焦点管理、背景滚动约束及安全区留白；窄屏完整路由只放详情。

默认详情依次展示域名/服务端时区时间、响应码/来源/发送状态/响应耗时、Answer、应答链路、后台缓存活动、客户端与 ECS。原始/历史/当前身份、三种完整耗时、完整时间、记录 ID、目录快照及 ECS 原始值/交换/匹配进入默认折叠的诊断区。Answer owner 与请求名相同不重复显示，不同时保留；发送失败、截断/未保留和历史缺失提示保留，复制不可用时明确提示手工选择。

页面沿用 PageFrame、Ant Design、Lucide 和现有壳层，模块样式位于 [`queries.css`](../../../frontend/src/modules/queries/queries.css)。桌面固定 76px 两行六列：时间、请求、结果、响应耗时、路由、客户端；长值省略，完整事实在详情。列表、详情与日期范围统一采用服务端展示时区。主筛选保留域名、客户端名称、IP、协议和来源；原始 ID、历史匹配 ID、QTYPE、RCODE、结果/缓存状态和排序均保留在高级筛选。

结果第二行只保留来源标签；响应耗时独立右对齐，直接消费 `response_duration_us`，缺失为“未记录”，不补零或由其他耗时相减。总/主链耗时只在诊断区呈现，发送失败不声称成功响应。`formatResponseSummary` 仅在 NOERROR、Answer 状态 available 且 total_count=0 时显示 NODATA；仅 CNAME 仍是实际 Answer，截断和未保留不能伪装为空应答。

路由第一行从 `listener_name` 经策略和上游目标到实际出口；缓存命中沿用缓存生产出口，详情明确它不是当前后台刷新路由。`RouteChain` 根据实际列宽选择完整链路或“入口 → … → 出口”，首尾名称各自可省略，完整内容仍在 title、无障碍名称及详情中保留。第二行显示 `cache_activity`：后台刷新和实际新建/更新/冲突/失败等结果，不能由 miss/expired 推断写入成功；结果标签按 `formatCacheActivityResult` 追加写入结果的响应类与写入 TTL（如“更新缓存 · NODATA 300s”，正应答为“TTL 30s”），用于识别“刷新成功但上游仍返回空应答”，旧记录两字段为 null 时不追加。Hosts 命中不产生写入结果，改为在同一标签行以同级的 `Hosts` 来源标签（`RouteSourceTag`）标注，既不显示无意义的未写入标签，也不留空这一行。后台刷新实际目标、出口与刷新耗时（`cache_activity.duration_us`）在详情「后台活动」行与诊断耗时卡片中单独展示，未回源的合并/跳过或缺失状态由 `formatRefreshDuration` 明确标注。

[`QueryEcsSummary`](../../../frontend/src/modules/queries/QueryEcsSummary.tsx) 仅消费生成 DTO：默认主值优先已观察到的后台刷新，其次为本次上游；明确“后台刷新使用”或“用于上游请求”。fresh、Hosts 和 single-flight 分别显示本次未发送、不适用、未独立请求上游；disabled 的真实上游交换显示“未携带 ECS”及配置来源。Scope 只来自真实 response，缓存匹配独立保留 covering/exact（含各自 `/0`）、无 ECS 桶和 members。旧后端省略或旧记录 null 显示未记录，不读取当前配置补算。原始请求与最终 query/response、来源和 leaf 都可在诊断区查看。

2026-11-10 本轮工程结果及用户取消运行时验收的边界统一见 [ECS 工程验证](../backend/management.md#ecs-工程验证与边界)。固定详情不随同 ID refetch/WS 漂移、外部指针关闭后可连续输入、显式关闭/Esc 恢复焦点均有页面回归；jsdom 行为测试关闭 CSS motion，但 Popover 仍可能短暂处于 `appear-prepare` 且 `opacity: 0` 的准备阶段。[外部点击回归](../../../frontend/src/modules/queries/QueriesPage.test.tsx) 使用 `waitFor` 等待指定详情真正可见后再点击筛选输入框，不将节点存在等同于视觉可见，也不使用固定延时。此类测试不作为真实动画或多视口布局通过证据。

P5 触摸回归发现 Popover 的开闭 key 会替换触发按钮；Escape 关闭后必须在渲染完成时按稳定 record ID 重新取得当前 DOM 节点再恢复焦点，不能缓存即将移除的按钮。新增 TouchA 点击、恶意 Answer 文本、Escape 与焦点恢复联合测试，该轮前端 97 项通过；加入认证缓存回归后的最终套件为 98 项。

[`SystemPage`](../../../frontend/src/modules/system/SystemPage.tsx) 以 `/api/v2/system/runtime` 为进程读数权威：指标区固定为「运行时长／常驻内存／CPU／线程数」四个同构格子（13px 标签、30px 等宽数值、12.5px 口径说明），版本、启动时间、采样时间与采样来源合并为同一卡片内的「运行信息」行，与上方格子共用同一条四列栅格，不再出现 16px 双行日期混进 28px 数值格、或标签列固定 132px 右侧留白的断口。RSS 从十进制 u64 字符串按 BigInt 换算；measurement 不可用时保留后端 reason，不能以零代替。运行时长只从成功响应的 `uptime_seconds` 与前端接收时刻递增，页面隐藏时停止逐秒渲染，重新可见后校正；30 秒轮询或手动刷新会按后端基准重置。同一页再读 `/config/system`（`work_path`）、`/config/state`（活动版本与同步胶囊）、`/config/modules/{listener,dns,hosts,rule_set}`（监听绑定、缓存快照、资源条件）与 `/service/metrics`（在线身份计数），组成「运行环境」与「数据面摘要」两张卡片；进程主机信息随 `/system/runtime` 的 `host` 对象返回，不再单独请求。次级读取失败显示「暂不可用 + 契约错误码」，尚未返回显示占位符，不把加载中渲染成不可用。

[`PageState`](../../../frontend/src/shared/components/PageState.tsx) 与 [formatters](../../../frontend/src/shared/formatters/index.ts) 处理错误/加载和时间/耗时格式；各页面直接展示对应 v2 响应的采样信息，不复制整份后端配置到全局 store。

## 系统页内存分析

[`MemoryAnalysisCard`](../../../frontend/src/modules/system/MemoryAnalysisCard.tsx) 位于现有进程指标与摘要卡片之间；保留原页面结构。顶部独立展示 OS RSS/峰值/PSS/Private Dirty/Swap，只有原始字节分项完整、非负且精确等于 RSS 时绘制构成，读取时差或缺测有原因说明，不归一化凑齐。2026-12-06 起，模块表覆盖全部 7 个模块（新增 `connections` 连接与运行时句柄），并以独立徽标区分 `实测字节 · 引擎探针`（SQLite `sqlite3-memory-v1` 与 Linux glibc `glibc-mallinfo2-v1`）、`已知载荷 · 非完整内存`（规则 `rule-payload-v1` 与 DNS 缓存 `cache-payload-v1`）、`仅运行时计数` 及 `未接入字节探针`；计数项单独标识 `实测字节`/`计费字节，非内存`/`预算，非实占`/`计数`，并基于当前真实快照输出保留索引、乐观缓存分布、高未归还空闲堆与 Swap 等诊断提示。未接入可信字节的模块仍明确未采集，不显示假 0，不与 RSS 合计或计算差额。

[`memory-hooks`](../../../frontend/src/modules/system/memory-hooks.ts) 以独立 query key 可见页 30 秒读取 GET，手动 POST 不自动重试；发起前取消旧 GET，成功直接更新缓存，避免晚到读取覆盖新快照。采集中防重复点击，退出页面 abort 等待，取消提示不保证服务端停止；失败保留历史成功快照并明确不是本次结果。进程身份与父页面不符时隐藏旧样本，delta 仅在同进程、同 runtime revision、相同估算版本且两次模块均可用时显示。

[`memory-model`](../../../frontend/src/modules/system/memory-model.ts) 全程用 BigInt 处理 u64 字节、分项和差值，只把有界绘图比例转 Number。[`MemoryTrend`](../../../frontend/src/modules/system/MemoryTrend.tsx) 仅消费服务端有界真实样本，支持 10 分钟/1 小时和曲线显隐；缺数、倒序或间隔超过服务端 75 秒阈值时断线，不补启动前数据或原型事件。时间范围与页面统一使用服务端展示时区。标签页提供左右键/Home/End 和 roving tabindex；窄屏将模块表转为带标签的卡片，不丢口径与不可用说明。

生产页没有原型的演示状态切换器，也不内置模拟趋势；DEV fixture 单独位于 [`memory-fixtures.ts`](../../../frontend/src/mocks/memory-fixtures.ts)，由明确开启的 MSW 提供，不能替代真实后端/Linux 验收。后端采样与估算排除项见 [Management 内存分析](../backend/management.md#系统运行状态内存分析)。

2026-11-13，Windows / Node.js 26.8.1 / pnpm 11.25.0，`ddbc49b` 加工作树：最终完整 Vitest 51 文件/350 项、v2 schema 10 项、typecheck、生产 build 与生成类型 SHA-256 幂等检查通过。补口径说明后首次回归出现“保留旧索引”全页文本查询二义性，已限定至实际展开详情并完整复跑通过；SQLite DEV 夹具租约预算修正为 count 并保留断言。既有 Node localStorage、Ant Design 弃用与 React key 警告仍存在，不宣称无警告。

本机浏览器加载正式 Vite React 应用、显式 DEV mock：在同源 iframe 的 320/390/768/1280/1600px 真实视口测量均无横向溢出，采集按钮未越过卡片；核对规则展开、方向键 tab、1 小时范围、曲线显隐及单次 POST。当前应用请求入口注入一次 503，确认保留快照且提示历史结果和安全 request ID；延迟响应下连续触发仅发送一次 POST、采集中禁用按钮，取消等待后恢复操作且保留历史快照，测试注入已撤销。报告保存在忽略的 `_fluxdns/memory-analysis-acceptance/`。浏览器面板禁止 CDP viewport override，使用 iframe 断点测量，不冒充独立移动设备验收；补充截图超时，未形成最终截图通过结论。mock 不代表真实后端/Linux 验收；后端依赖阻塞与平台差距见 [Management 实现](../backend/management.md#系统运行状态内存分析)。

## 服务端展示时区

[`ServerTimeZoneProvider`](../../../frontend/src/app/ServerTimeZoneProvider.tsx) 在 [`App`](../../../frontend/src/app/App.tsx) 的认证后壳层统一读取 `/system/runtime`，与系统运行页共用 [`processMetricsOptions`](../../../frontend/src/modules/system/api.ts) 的 query key、10 秒有效期和挂载失败不自动重试策略，避免双入口重复请求或循环重试，不要求先访问系统页。仅首次读取未完成时显示加载，不初始化页面筛选；首次失败放行后，后续重试不再卸载已有页面或清除配置草稿。服务端返回的 IANA 名称经浏览器校验后进入 [`TimeZoneContext`](../../../frontend/src/shared/time/TimeZoneContext.ts)，缺失、不支持、服务端明确降级或初次请求失败时显示原因与 UTC 警告，可手动重试；后台错误仍有有效元数据时继续使用原时区。

[`time-zone`](../../../frontend/src/shared/time/time-zone.ts) 集中处理事件日期/时钟、发生时刻的偏移和公历日期边界；共享 formatter、解析列表/详情/更新时间、系统启动/采样时间以及图表轴/范围/提示框/无障碍描述全部消费同一时区。不使用浏览器本地时区，也不对原始毫秒值加偏移。解析记录默认七个自然日（含今天），原「24 小时」快捷项明确改名「今天」；自定义结束日取下一自然日首个有效时间点，不固定加 24 小时，非法或逆序范围不提交。时区变化通过 keyed 查询内容重建 filter、cursor、详情与实时缓冲；自动刷新、页大小、排序和高级面板偏好保留在 keyed 边界外，不重置其他配置页草稿。

解析记录列表标题和页头实时状态使用 `timeZoneLabel` 的简要模式，直接显示 `UTC+08:00` 一类偏移，UTC 保持显示 `UTC`；悬停通过原生 title 保留服务端 IANA 名称（如 `Asia/Shanghai`）。列表标题按渲染时刻计算当前偏移，实时状态按所展示的更新时间计算偏移；详情继续显示事件发生时刻的完整「IANA 名称 + UTC 偏移」，不把当前偏移套用于跨夏令时的历史记录。实际计算仍使用 IANA 时区，不将偏移字符串作为日期筛选或格式化的时区输入。

2026-11-11，Windows / Node.js 26.8.1 / pnpm 11.25.0，基线 `2f41904` 加工作树：生成类型及重复生成幂等、typecheck、完整单 worker 的 48 文件 317 项测试、9 项 v2 schema 契约与生产构建通过。回归覆盖上海跨日和 UTC、元数据加载/失败重试/浏览器不支持、读取重试保留草稿与首次失败不循环请求、时区变化保留自动刷新/页大小/排序、纽约 23/25 小时日、零点跳时、解析列表/详情/实际请求边界及图表文案；另在 UTC/洛杉矶运行时环境对照上海显示与边界不变。首次完整套件发现双入口立即重复请求，已统一查询选项，保留刷新次数断言并复测通过；新增两项状态保留用例的控件名称按实际大写选项及重试按钮校正后定向、全量均通过。套件仍输出既有 Node localStorage、Ant Design 弃用与 React key 警告。本机只静态校验 Compose YAML 与 TZ 注入，未构建/运行容器，也未完成本轮真实浏览器多视口验收；后端工程结果见[Management 时区](../backend/management.md#服务端展示时区)。

2026-11-12 标识回归：Windows / Node.js 26.8.1 / pnpm 11.25.0，基线 `ca55de1` 加工作树；在 `frontend/` 执行 `pnpm run test src/shared/time/time-zone.test.ts src/shared/formatters/index.test.ts src/modules/queries/QueriesPage.test.tsx src/modules/dashboard/MetricsTrendChart.test.tsx --maxWorkers=1`，4 文件 56 项通过；`pnpm run build`（含 typecheck）通过。新增 6 项格式化断言覆盖 UTC、上海、非整点正负偏移和纽约冬夏偏移，3 项页面用例验证列表及实时状态的偏移文本与原生 title；既有详情完整时区和自然日请求边界断言保留。测试仍输出 Node localStorage 实验性警告。本轮未执行完整前端套件、后端回归、真实浏览器视觉或容器/线上验收。

## 策略覆盖编辑

[`StrategiesPage`](../../../frontend/src/modules/strategies/StrategiesPage.tsx) 使用宽版 `ConfigFormModal` 和有序可折叠规则卡片；Form.List 稳定 key 保持重排后的字段与状态归属，折叠内容仍挂载参与校验。规则层提供 ECS 继承/禁用/客户端地址/自定义/请求 ECS 优先自定义兜底五态，Hosts 分支说明本地回答不发送 ECS，并清除 upstream 残留。后端字段错误通过 [`strategyFieldErrors`](../../../frontend/src/modules/strategies/strategy-form.ts) 映射到规则输入，失败后展开以便修正。

[`strategyToForm/strategyFromForm`](../../../frontend/src/modules/strategies/strategy-form.ts) 保留策略 cache.optimistic、TTL 缺失 enabled、显式禁用和 `0s` 的区别。保存先 `validateFields`，再 `getFieldsValue(true)` 取得隐藏字段；未修改覆盖块保留原 DTO，明确清空 TTL 边界会移除该字段。规则层不增加 cache/TTL，ECS 生效优先级由后端决定。`optimistic.negative_max_age` 映射为可留空的 `cache_negative_max_age`：`0s` 原样往返，原 DTO 缺失且未填写时提交省略该字段，由后端取默认值。

DNS 全局、上游、客户端、策略和规则各 ECS 编辑入口均支持 `client_or_custom`（请求 ECS 优先，自定义兜底）。该模式与 `custom` 都显示并要求 `custom_ip`；提交、回显保留回退值，切换 `client`/`disabled` 后提交省略残留地址，继承仍省略整个对象。客户端和策略摘要明确区分新模式；解析记录保持实际来源 `client_ecs`/`custom`，不把回退描述成客户端地址推导。模式的转发和继承语义以[配置参考](../configuration.md#ecs-优先级)为准。

2026-11-10，Windows / Node.js 26.8.1 / pnpm 11.25.0，基线 `f73514297f7df3925ff0f912840210e4acdd1046` 加工作树：`pnpm run generate:api` 及重复生成幂等检查、`typecheck`、`test:contract:v2`（8 项）、`test`（默认 worker，46 文件 296 项）与 `build` 通过。[五层 ECS 编辑测试](../../../frontend/src/shared/config/ecs-editors.test.tsx) 使用真实页面和 MSW，断言回显、必填拦截、IPv4/IPv6 回退值提交及切换模式清理；策略转换、客户端摘要、解析诊断和跨端 schema 另有定向用例。客户端 ECS 改用受宽度约束的 Select 容纳较长选项，cache/TTL 控件不变。未执行本轮真实浏览器布局或独立后端 HTTP/WS 联合验收；后端证据见[DNS 管线](../backend/dns-pipeline.md#ecs-自定义兜底验证)。

2026-10-04 Windows 验证：完整前端 35 文件 195 项测试、v2 schema 4 项、typecheck 和生产构建通过。最终 debug embed 独立服务完成真实 HTTP/WS/ECS 联合验收，见[Management 实现](../backend/management.md)。本机 Chromium 连接真实服务，在 1440×900、390×844、320×740 验证弹窗无页面横向溢出、正文可滚动和保存按钮处于视口内；另通过已保存 ECS 重新打开、非法 CIDR 从折叠规则自动展开定位、键盘 Enter 切换、规则重排保存后回显，未捕获浏览器运行时异常。截图和测量报告留在本次 `_fluxdns/query-config-1791103465267/`。内置面板截图工具超时，采用独立 Chromium 的 CDP 截图与 DOM 测量；未将截图工具失败记为通过。未验证跨平台、远程代理或生产负载。

## 证据与限制

| 能力 | 代码实现 | 正式入口接线 | 验证证据 | 已知限制 |
| --- | --- | --- | --- | --- |
| 12 入口导航 | route-contract、AppLayout | 三组菜单与受保护路由 | 应用测试；1440×900 真实内嵌浏览器逐路由和 390×844 移动 Drawer | 旧页面/API 已退出；四档最终视口见联合验收 |
| 实时服务状态 | dashboard Page/hooks/chart | v2 metrics HTTP + WS | Vitest；真实 DNS 流量、浏览器指标变化与可访问图表 | 深色样例和真实 OS failure 未复核 |
| 服务状态视觉与品牌更新 | [DashboardPage](../../../frontend/src/modules/dashboard/DashboardPage.tsx)、[MetricsTrendChart](../../../frontend/src/modules/dashboard/MetricsTrendChart.tsx)、[AppLayout](../../../frontend/src/shared/components/AppLayout.tsx) | 原 `/dashboard` 数据链路及 Vite 图标资源 | 2026-09-22：完整前端 26 文件 110 项测试、typecheck 和生产构建通过；Windows Chromium 生产预览在 1600/1024/768/390/320px 验证布局、键盘/指针选点、浅深色、图标资源及模拟 WS 停止后的过期提示 | 浏览器数据为模拟 HTTP/WS；本轮未重新验证真实 DNS 后端和内嵌 release |
| 进程状态 | system Page/hooks/api、formatters | `/system-runtime` 已注册 | FC-14 测试；Windows 真实浏览器/后端可用样本与刷新；P3 窄屏无溢出 | 真实不可用 OS 样本未做浏览器验收 |
| v2 查询与实时记录 | QueriesPage、cursor hooks、realtime buffer | v2 search/detail HTTP + queries WS | Vitest；真实 UDP/SQLite/HTTP/WS、断线 replay/resync | 真实网络慢读饱和和性能未验证 |
| 解析记录重设计与 ECS | [QueriesPage](../../../frontend/src/modules/queries/QueriesPage.tsx)、[QueryEcsSummary](../../../frontend/src/modules/queries/QueryEcsSummary.tsx)、[queries.css](../../../frontend/src/modules/queries/queries.css) | `/queries` 六列/10 条/UTC、分层详情、Popover/Drawer；复用服务端过滤、cursor 与共享 WS | 2026-11-10：完整前端 45 文件 287 项、v2 契约 7 项、生成幂等、typecheck 与 build 通过；后端结果见 [ECS 工程验证](../backend/management.md#ecs-工程验证与边界) | 用户取消独立运行时验收；没有本轮真实浏览器尺寸/动画或完整 HTTP/WS/wire 联合通过结论 |
| 解析记录设计与执行事实 | QueriesPage、RequestTrace、详情投影 | 默认 WS、三项耗时、监听入口和缓存操作结果 | 2026-09-22～23：前端 114 项、schema 4 项、生产构建；Chromium 在 1600/1024/768/390/320px 验证固定行高、首尾省略、浮窗与模拟 WS；本机真实 UDP/TCP/DoH、HTTP/WS 及 TTL 过期刷新验证 | 浏览器使用模拟 API；真实后端使用独立 loopback 夹具，未覆盖远程客户端或生产负载 |
| 稳定详情 | record-keyed Popover、detail formatter | 列表结果与按 ID detail | 持续写入下固定 ID、显式查看新记录、桌面/移动浏览器 | 不重建已过期或历史丢失值 |
| P3 配置管理 | 九个 Page、v2 module hooks、`useConfigSave`、[DiskStatusBanner](../../../frontend/src/shared/components/DiskStatusBanner.tsx) | 十模块读写、保留 preview、磁盘状态提示与重新加载/写入磁盘、保存冲突对话框 | 91 项 P3 Vitest；真实文件/SQLite/UDP/Bearer HTTP/两档浏览器（2026-09 历史结果，当时含文件差异/组合采用）；2026-11-26 同步保存与磁盘状态证据见[配置保存与磁盘状态](application.md#配置保存与磁盘状态2026-11-26) | Linux/macOS 未验证；Windows 主链路结果见联合验收 |
| 监听入口标题区统一 | [ListenersPage](../../../frontend/src/modules/listeners/ListenersPage.tsx)、`ConfigSyncBadge`、[useConfigState](../../../frontend/src/shared/config/hooks.ts)、[index.css](../../../frontend/src/styles/index.css) | `/listeners` 标题区不再消费 `ConfigStateSummary` 的 revision；胶囊读全局轮询状态，编辑禁用仍按模块读取判定 | 2026-09-24：前端 26 文件 115 项 Vitest 与 `pnpm run typecheck`、生产构建通过；新增用例断言同构短句副标题、胶囊 pending 色调、搜索占位、弹窗标题与 revision 不再渲染 | 未在真实浏览器复验 34px／字距／胶囊尺寸等视觉数值；其他配置页仍保留 revision，未一并调整 |
| Duration 单位统一 | [DurationInput](../../../frontend/src/shared/components/DurationInput.tsx)、[form-values](../../../frontend/src/shared/config/form-values.ts)、`DnsSettingsPage`／`HostsPage`／`RuleSetsPage`／`ClientsPage`／`StrategiesPage`／`UpstreamsPage` | `/upstreams` 上游组超时、`/dns-settings` 六个时长字段（缓存失败 TTL／乐观回答 TTL／最大陈旧时间／快照周期／TTL 上下限）、`/hosts` 与 `/rule-sets` 更新周期、`/clients` 与 `/strategies` TTL 上下限改用「数值 + 单位」，默认秒；规则集刷新列改显示 `1 天` 一类文本 | 2026-09-24：前端 27 文件 120 项 Vitest 与 `pnpm run typecheck`、生产构建通过；用例断言 `5000000000ns`→5 秒、`300000000000ns`→5 分钟、`86400000000000ns`→1 天、键入 `1.5` 不被回显改写单位、未编辑字段归一化后提交 `"1500ms"`／`"3s"`、DNS 弹窗四个必填时长字段单位正确、策略弹窗 `0s` 上下限可保存为 `ttl_override.min = "0s"` | 未在真实浏览器复验控件外观；后端字段上下界（如 `failure_ttl` 1s–5m、`snapshot_interval` 1s–1d）仍只在后端校验，前端只拦必填空值、必填零值与不可表示量级；DNS 保存分支与 `/hosts`、`/clients` 弹窗仅由回填断言覆盖，未逐页断言提交报文 |
| 字节单位与输入控件 | [formatters](../../../frontend/src/shared/formatters/index.ts)、[ByteSizeInput](../../../frontend/src/shared/components/ByteSizeInput.tsx)、[form-values](../../../frontend/src/shared/config/form-values.ts)、`DnsSettingsPage`、`SystemPage`、`DashboardPage` | 字节展示统一走 `formatBytes`（1024 进制自适应 `KB`／`MB`／`GB`／`TB`，删除固定 `MiB` 的 `formatBytesMiB`，进程 RSS 一并切换）；`/dns-settings` 内存上限与 T 参考大小改为「数值 + 单位」编辑，回填先只保留数值 ≥ 1 的单位、再取其中能精确表示（小数不超过导出的 `BYTE_DISPLAY_MAX_FRACTION_DIGITS` = 6）的最大单位，无法换算时 emit `undefined` 交由必填规则报错 | 2026-09-24：前端 28 文件 129 项 Vitest 与 `pnpm run typecheck`、生产构建通过；用例断言 `67_108_864`→`64 MB`、`805_306_368`→`768 MB`、`1_572_864`→`1.5 MB`、`807_337_984`→`769.9375 MB`、`807_306_368`→`788385.125 KB`（MB 单位下需 10 位小数，超上限故退 KB）、1 TiB→`1 TB`、`1_048_577` 仍回落整数 `B`，键入 `1500 GB` 后 `validateFields()` reject 且 emit `undefined`、清空输入同样 reject，以及 `bytesToDisplay`→`bytesFromForm` 无损往返 + 回显数值恒 ≥ 1 的属性扫描 | 后端回显非法字节数时控件显示为空但表单值仍是原值（当前不可达，仅由 OpenAPI 上限与后端校验保证）；未做真实浏览器复验控件外观（本轮已取消） |
| 进程状态卡片重排 | [SystemPage](../../../frontend/src/modules/system/SystemPage.tsx)、[index.css](../../../frontend/src/styles/index.css) | `/system-runtime` 把指标格、采样说明、版本与启动时间合并为同一张卡片，并新增「采样时间」指标格（日期 + 时钟两行）；栅格由四列改五列并同步两列/一列断点；按设计稿移除「程序」项，保留「运行中」状态徽标 | 2026-09-24：前端 28 文件 129 项 Vitest 与 `pnpm run typecheck`、生产构建通过（含系统运行状态用例） | 未做真实浏览器视觉复验（五列布局、卡片边框、窄屏断点与去掉的「程序」项未目视） |
| 系统运行状态重设计 | [SystemPage](../../../frontend/src/modules/system/SystemPage.tsx)、[system/hooks.ts](../../../frontend/src/modules/system/hooks.ts)、[system/api.ts](../../../frontend/src/modules/system/api.ts)、[index.css](../../../frontend/src/styles/index.css)、[ProcessMetrics](../../../frontend/openapi/management-api-v2.yaml) 新增 `HostEnvironment` | `/system-runtime` 改为 4 格指标 + 运行信息行，并新增「运行环境」「数据面摘要」卡片；主机环境随 `/system/runtime` 返回，数据面读 `/config/system`、`/config/state`、`/config/modules/{listener,dns,hosts,rule_set}`、`/service/metrics`；手动刷新重取本页全部查询 | 2026-09-27：前端 31 文件 164 项 Vitest、`pnpm run typecheck`、生产构建与 v2 schema 契约 4 项通过；后端 `cargo fmt --check` 与 `cargo clippy --all-targets --all-features -- -D warnings` 在 Windows msvc 通过 | 未做真实浏览器视觉复验（四列栅格、卡片边框与断点未目视）；Linux/macOS 主机采集分支未在本机编译（本机只有 windows-msvc target）；mock 中 `started_at_ms` 晚于 `sampled_at_ms` 的既有样本未调整 |
| 配置页标题区统一 | [PageFrame](../../../frontend/src/shared/components/PageFrame.tsx)、`ConfigSyncBadge`、[index.css](../../../frontend/src/styles/index.css)、九个配置页 | `/dns-settings`／`/system-settings`／`/strategies`／`/clients`／`/hosts`／`/rule-sets`／`/proxies`／`/system-runtime`／`/upstreams` 标题区统一为同构短句副标题 + 全局同步胶囊，不再显示活动/文件 revision；`/system-runtime` 只保留次要按钮「刷新」并把采样时间移入内容区；三处重复标题区 CSS 合并为共享 `.page-heading` 规则，深色样例经 CSS 变量继承 | 2026-09-24：前端 28 文件 129 项 Vitest 与 `pnpm run typecheck`、生产构建通过；`App.test.tsx` 既有断言（各页标题、监听入口无 revision、系统运行状态读数）保持通过 | 未做真实浏览器视觉复验（34px 字号、字距、胶囊尺寸与窄屏 24px 间距未目视）；深色样例仅按变量继承推导；`QueriesPage`／`DashboardPage` 删除页级规则后的回归未目视 |
| Hosts 命中路由列标签 | [QueriesPage](../../../frontend/src/modules/queries/QueriesPage.tsx) 的路由列 `CellStack` 与 `RouteSourceTag` | `/queries` 路由列第二行在 `cache_activity` 标签之后追加同级 `Hosts` 标签，来源仍取自详情记录的 `source` | 2026-09-25：`pnpm run typecheck` 与 `pnpm run build`（typecheck + vite build）通过；`QueriesPage.test.tsx` 用例断言已同步（打开全部断点后按行断言路由列标签行） | 本轮未运行 Vitest，未在真实浏览器复核标签行高度与窄屏省略；`rule_set`／`synthetic` 来源未加同级标签 |
| 负缓存配置与观测 | [DnsSettingsPage](../../../frontend/src/modules/dns-settings/DnsSettingsPage.tsx)、[strategy-form](../../../frontend/src/modules/strategies/strategy-form.ts)、[StrategiesPage](../../../frontend/src/modules/strategies/StrategiesPage.tsx)、[QueriesPage](../../../frontend/src/modules/queries/QueriesPage.tsx)、[DurationInput](../../../frontend/src/shared/components/DurationInput.tsx) 的 `durationNonNegativeRequiredRules` | `/dns-settings` 新增“负缓存 TTL 上限”（必填正数）与“空应答最大陈旧时间”（必填、允许 `0s`）；`/strategies` 乐观覆盖新增可留空的空应答窗口；`/queries` 区分 NODATA 并在缓存变化标签附带响应类与 TTL。OpenAPI 中两字段为可选且不声明 `default`，避免 openapi-typescript 生成为必填 | 2026-10-04：前端 35 文件 197 项 Vitest、`pnpm run typecheck`、v2 schema 契约 4 项通过；新增用例覆盖策略 `0s`/缺失往返、NODATA 摘要与缓存结果文本 | `/clients` 页面没有乐观缓存编辑项，本轮未加入；DNS 设置保存分支与真实浏览器外观未逐项断言；`/dns-settings` 不校验 `negative_ttl_max` 的 1d 上界，仍由后端拒绝 |
| 指标延迟判定改用本地到达时间 | [hooks.ts](../../../frontend/src/modules/dashboard/hooks.ts) 的 `isMetricsStale`、[hooks.test.tsx](../../../frontend/src/modules/dashboard/hooks.test.tsx) | 服务状态页头“实时连接正常/指标更新延迟”改按本地收到指标的时刻（`dataUpdatedAt`）判定，不再用服务端 `sampled_at_ms` 与浏览器时钟相减 | 2026-09-27：前端 31 文件 161 项 Vitest（含新增 4 项：3.5 秒时钟偏移下持续推送保持正常、停止推送超阈值判延迟后恢复、无快照与连接错误分支）与 `tsc --noEmit` 通过；回退到旧公式时 2 项新增用例失败 | 未在真实浏览器或真实后端复验页头状态；3 秒阈值仍是前端常量，后端推送周期变化时需同步调整 |
| 速率卡片主值与平均值口径 | [DashboardPage](../../../frontend/src/modules/dashboard/DashboardPage.tsx) 的 `Metric`／`realtimeReadout`／`averageQps`、[rateTrend.ts](../../../frontend/src/modules/dashboard/rateTrend.ts) 的 `latestReadouts`、[index.css](../../../frontend/src/styles/index.css) 的 `.service-status-foot`／`.service-status-average` | `/dashboard` 两张速率卡片主值改为「实时 QPS＝最近一个完整秒的请求数」「实时 RPM＝过去 60 秒请求数」，卡底右对齐显示近 600 秒平均值（平均 QPS＝`rpm` ÷ 60、平均 RPM＝`rpm`）；后端 `qps` 标量不再显示 | 2026-09-27：前端 31 文件 170 项 Vitest（含新增 6 项：末位读数取原始计数、末端不可用不回退、空序列、主值与平均值分别断言、平均值独立降级、无逐秒样本按暖机降级）、`pnpm run typecheck` 与生产构建通过；`App.test.tsx` 断言更新为「13 请求/秒」「平均 QPS 4.25」「314 请求/分钟」「平均 RPM 255」，回退到旧口径时这些断言失败 | 未做真实浏览器视觉复验（本机工作面板浏览器无法访问本地 Vite 端口）：五列卡片底行在 1440 与窄屏的实际换行、深色样例 `--service-strong` 对比度均未目视；仅在等宽设计稿同字体栈下量得底行合计约 124px < 卡内宽 166px |
| 登录与初始化页重设计 | [LoginPage](../../../frontend/src/modules/auth/LoginPage.tsx)、[InitializePage](../../../frontend/src/modules/auth/InitializePage.tsx)、[index.css](../../../frontend/src/styles/index.css) 的 `.login-*` | 登录页由深色 hero + 浅色卡片改为同侧浅色双栏：左栏品牌章鱼图标 + 蓝色 kicker + 40px 标题 + 三条能力说明（实时运行状态／配置变更可追溯／会话自动续期），右栏白底表单列（26px 标题、40px 输入、44px 主按钮、按钮下方续期说明）；≤900px 隐藏左栏、顶部显示品牌行并把表单改为白底圆角卡片；初始化页沿用同一版式（不含能力清单） | 2026-09-27：前端 31 文件 175 项 Vitest 与 `pnpm run typecheck` 通过，`App.test.tsx` 既有登录/初始化断言（两个标题、三个 label、按钮名、过期提示）保持通过；另在真实 Chromium 用 `_fluxdns/` 下临时 file:// 断点预览实测：1440×900 得 879.7px／560.3px 两列、白底表单列 1px 左边框、卡片 372px 居中于 x=974、三条说明间距 61px 无重叠且未越过页脚、无横向溢出；390×844 得单列、左栏 `display:none`、品牌行与面板同为 #f7f7f8、卡片 342px 圆角 12 带 1px #e0e2e6 边框 | 未在真实浏览器目视 antd 控件外观、密码可见性切换与后端联调登录；断点预览页是手工同步的 markup 副本，与 TSX 存在漂移风险；未覆盖 900px 临界值（898／901）与 320px 极窄屏 |
| 趋势图轴刻度改为整数计数 | [MetricsTrendChart](../../../frontend/src/modules/dashboard/MetricsTrendChart.tsx) 的 `AXIS_STEP_MULTIPLIERS`／`AXIS_INTERVALS`／`axisMaximum`／`integerStep`、[MetricsTrendChart.test.tsx](../../../frontend/src/modules/dashboard/MetricsTrendChart.test.tsx) | `/dashboard` 请求趋势图两轴都是请求计数，单格刻度改为「不小于峰值四分之一的易读整数」，轴上限恒为四倍单格并取消原来的 10% 额外余量；单格倍数再补 1.2/1.25 补上 100→150 的 50% 跨度；两轴仍各自独立缩放，共用五条网格线 | 2026-09-30：前端 31 文件 176 项 Vitest（含 1 项用例：RPM 峰值 86 → 100/75/50/25/0、460 → 480/360/240/120/0、500 → 500/375/250/125/0、906 → 1,000/750/500/250/0、暖机无可用样本 → 4/3/2/1/0）、`pnpm run typecheck` 与生产构建通过；从源码读出候选集与分段数后按同一公式离线复算：改动前规则峰值 21/188/86/906 给 40/400/160/1,600（曲线占 53%/47%/54%/57%），首次整数化给 24/200/100/1,000，本批次把 RPM 峰值 460 由 600 收到 480（77% → 96%）、峰值 500 由 600 收到 500（83% → 100%），RPM 区（峰值 40–4000）最差填充由 66.8%（峰值 401）升到 75.0%（峰值 2401） | 峰值 ≤ 4 时整数刻度只能给 0–4 轴，低流量区间仍偏宽：峰值 1 填充 25%、峰值 5 填充 62.5%，这是「整数刻度 + 四等分」的固定下界；未在真实浏览器复验新刻度观感与窄屏 48px 轴宽下的标签宽度 |
| 客户端页面重设计 | [ClientsPage](../../../frontend/src/modules/clients/ClientsPage.tsx)、[ClientFormDrawer](../../../frontend/src/modules/clients/ClientFormDrawer.tsx)、[ClientIdConfirmModal](../../../frontend/src/modules/clients/ClientIdConfirmModal.tsx)、[client-view](../../../frontend/src/modules/clients/client-view.ts)、[clients.css](../../../frontend/src/modules/clients/clients.css) | `/clients` 概览卡、筛选、列表列与编辑抽屉；额外只读 `listener` 模块生成 DoH 路径提示 | 2026-10-06 原文报告：前端 36 文件 202 项 Vitest、`pnpm run typecheck`、生产构建通过；覆盖客户端编辑及当时的模板地址生成，mock 模式无头 Edge 核对列表、抽屉、ID 编辑与确认弹窗。本轮新增地址语义与验证见下方 DoH 行 | 当时 DoH 地址区块仅单测覆盖，未在浏览器渲染核对；本轮仍未进行真实浏览器验收。复制按钮依赖 `navigator.clipboard`，非安全上下文下只提示失败 |
| 局域网 HTTP 配置保存 | [共享 UUID v4](../../../frontend/src/shared/uuid/index.ts)、[client-view.ts](../../../frontend/src/modules/clients/client-view.ts) | 客户端 ID 经共享随机生成器生成，不依赖 `randomUUID`；当时配置保存、外部变化采用和文件还原的 `createOperationId` 已于 2026-11-26 随 operation 删除，配置保存不再需要操作 ID | 2026-11-07 Windows：完整前端 38 文件 223 项 Vitest、typecheck 与生产构建通过；新增固定随机字节与真实随机源用例，断言 UUID 版本/variant 位、零填充和调用关系；App 用例禁用 `randomUUID` 后完成上游组编辑、只发出一次 apply 并显示成功，操作回读和确认测试保持通过 | 保存验证使用 jsdom/MSW，不代表用户部署实例或真实局域网浏览器验收；未改动 Clipboard API 兼容性 |
| 上游 JSON 格式提示与保存拦截 | [UpstreamsPage](../../../frontend/src/modules/upstreams/UpstreamsPage.tsx)、[hosts-json](../../../frontend/src/modules/upstreams/hosts-json.ts) | `/upstreams` 的 Hosts JSON 内联映射增加格式说明、示例、语法位置提示和顶层对象检查；仅表单校验成功后提交，格式切换重新校验 | 2026-11-07 Windows：新增 19 项校验单测与 3 项页面用例通过，完整前端 40 文件 245 项 Vitest、typecheck 和生产构建通过；覆盖缺逗号、尾逗号、单引号、注释、未闭合括号、非对象顶层、位置文案差异、错误零请求、修正后原文提交和 Hosts/JSON 切换 | 页面验证为 jsdom/MSW；未进行真实浏览器或线上部署验收；不替代后端记录语义校验 |
| DoH 路由提示与客户端 ID 地址生成 | [ListenersPage](../../../frontend/src/modules/listeners/ListenersPage.tsx)、[App.test.tsx](../../../frontend/src/app/App.test.tsx)、[client-view](../../../frontend/src/modules/clients/client-view.ts) | `/listeners` 说明裸路径可选 ID、显式模板必填及优先级；客户端确认弹窗同时支持裸路由和显式模板地址，按序去重、不改配置 | 2026-11-08 Windows，`bfece26` 加本次工作树，Node 26.8.1 / pnpm 11.25.0：`pnpm run typecheck` 通过，`pnpm run test --maxWorkers=1` 完整 42 文件 256 项通过。应用用例保留真实点击、弹窗及四项说明断言；辅助函数测试覆盖隐式/显式去重、根路径、尾随斜杠、中间占位符和原配置不变 | 首次与后端并发跑全量时，初始化和旧分片恢复两个用例未在等待期内找到 Dashboard 标题（254 通过、2 失败）；单 worker 复测全部通过，未放宽超时或断言。验证为 jsdom/MSW，未复跑生产构建、Ubuntu Actions、真实浏览器或线上服务；后端证据见[DNS 管线](../backend/dns-pipeline.md#能力与证据) |
| 全站低噪音 UI 与二级交互升级（2026-12-24） | 12 业务页面 + `LoginPage` / `InitializePage` + `MetricsTrendChart` + `MemoryAnalysisCard` + 6 类二级弹窗组件 | `DashboardPage` 去除局部深色开关并新增三列分析行（1h/24h 来源分布环形图、上游平均延迟与测速入口、数据面摘要与存储占比条）、趋势图支持图例显隐切换；`StrategiesPage`/`UpstreamsPage`/`ListenersPage`/`DnsSettingsPage`/`RuleSetsPage`/`HostsPage`/`ClientsPage`/`ProxiesPage`/`SystemSettingsPage` 统一去除副标题标语，改用右侧抽屉、安全删除、真实 `inbound_references`、`InfoTip` 悬浮说明，并分别接入路由模拟、上游测速、手动刷新资源与管理员改密；`MemoryAnalysisCard` 去除行内冗余长句 | 2026-12-24 Windows（Node 26.8.1 / pnpm 11.25.0）：`pnpm run typecheck`、`pnpm run test:contract:v2`（10 项）、全量 `pnpm run test`（47 文件 333 项）与 `pnpm run build` 通过；`App.test.tsx`、`UpstreamsPage.test.tsx`、`DashboardPage.test.tsx`、`Overlays.test.tsx` 覆盖 InfoTip 悬浮、安全删除拦截/提交、路由模拟、上游测速、命令面板与改密 | 均为 jsdom/MSW 与构建期验证，未执行真实浏览器四视口目视或 live 后端联合交互验收 |

P4 完整 Vitest 为 23 文件 99 项，v2 schema contract 4 项、typecheck 与 production build 通过。Windows 使用 `_fluxdns/p4-live/` ConfigV2 和内嵌 debug binary 完成真实登录、Bearer ticket、UDP/SQLite/HTTP/WS、断线 replay、会话失效、稳定详情以及桌面/390×844 验收，浏览器 Console 无 error/warning。P3 配置验收仍见[前端应用](application.md#p3-联合验收2026-09-08)，P4 安全和实时证据见[共享实时连接](application.md#p4-共享实时连接2026-09-09)。

历史 P5 内嵌 release、四视口、服务状态深色样例、触控证据和 98 项前端回归见 [WebUI 联合验收](../webui-acceptance.md)；本轮视觉更新的验证范围见上表，不将历史内嵌验收作为本轮结果。
