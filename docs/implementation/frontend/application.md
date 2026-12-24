# 前端应用与认证实现

> 文档状态：有效
>
> 适用范围：前端 bootstrap、provider、路由鉴权、HTTP client 与会话回收
>
> 最后核对：2026-09-30（前端测试 setup 收尾清理残留定时器的局部核对；服务状态指标订阅沿用 2026-09-27，逐秒 RPM 与 CPU 字段沿用 2026-09-26，品牌资源与导航沿用 2026-09-22，认证等其余内容沿用 2026-09-09 核对范围）
>
> 核对基线：`e3e21c8` 加本次工作树变更；本轮仅核对前端测试 setup 的定时器收尾清理，其余范围按原日期和基线解释
>
> 2026-11-06 增量核对：基线 `3d44dd4` 加本次工作树，仅核对单次保存、危险影响确认、文件操作与保留预览；旧批次验证记录不代表本次结果。
>
> 2026-11-07 增量核对：基线 `aa0fedf` 加本次工作树，范围限服务更新后的认证入口、页面模块加载失败分类与手动恢复；其余范围沿用原核对记录。
>
> 2026-11-08 增量核对：基线 `bfece26` 加本次工作树，仅核对客户端 DoH 地址提示支持裸路由隐式 ID；验证见[页面与查询](pages.md#证据与限制)，认证等其余范围未重新核对。
>
> 2026-11-08 错误传递增量核对：基线 `d208820` 加本次工作树，仅核对 HTTP/operation 诊断解析与前端错误入口；其余范围沿用原记录。
>
> 2026-11-26 配置读写增量核对：基线 `be19359` 加工作树，重写配置交互基础、配置保存与磁盘状态、系统页需重启提示及相关能力表行；外部差异与组合采用说明随实现删除。
>
> 2026-12-24 UI 交互重构增量核对：工作树新增全站浅/深色 `ThemeProvider` 与 `design-tokens.css`、重构 `AppLayout` 零遮挡顶栏/侧栏壳层及六类二级弹窗/抽屉组件（`ConfigFormDrawer`、`SafeDeleteModal`、`RouteSimulateModal`、`UpstreamTestModal`、`CommandPaletteModal`、`ChangePasswordModal`、`InfoTip`），同步更新 `diagnostics.ts`、`config/api.ts`、`auth/api.ts` 与 MSW 夹具；本轮验证为类型检查、OpenAPI v2 契约、全量 Vitest、生产构建及内嵌二进制编译，未做真实浏览器视觉与跨平台验收。

## 入口

[`main.tsx`](../../../frontend/src/main.tsx) 的 `bootstrap` 仅在 DEV 且 `VITE_USE_MOCK_API=true` 时启动 MSW，再渲染 `AppErrorBoundary -> AppProviders -> App`。[`providers.tsx`](../../../frontend/src/app/providers.tsx) 依次组合 Ant Design、QueryClient、BrowserRouter 与 AuthProvider。

[`App.tsx`](../../../frontend/src/app/App.tsx) 将 `/login` 和 `/initialize` 静态导入入口图，二者在 guard 外；受保护壳层、业务页面和 NotFound 通过 [`lazyPage`](../../../frontend/src/app/lazy-page.ts) 按需加载，由 Suspense 展示加载态。其他页面进入 `ProtectedRoute -> AppLayout`，根路径转 `/dashboard`，未知受保护路径展示 NotFound。受保护壳层消费 [`route-contract.ts`](../../../frontend/src/app/route-contract.ts) 注册 12 个一级路径，具体接线见[页面与查询](pages.md)。

正式路由已全部接线，移除空 pending route 分支、旧占位页面和专用 CSS；登录页按当前能力说明 DNS 管理、配置校验与同步状态，不再标为只读界面。最终内嵌 release 已回读新文案，98 项前端测试与完整三阶段打包通过。

[`AppLayout`](../../../frontend/src/shared/components/AppLayout.tsx) 的桌面侧栏和移动 Drawer 共用[寻址小章鱼 SVG](../../../frontend/src/assets/fluxdns-icon.svg)，[`index.html`](../../../frontend/index.html) 将同一资源设为 favicon。两处均使用 Vite 的 `?no-inline` 资源入口，生成同一哈希 SVG；不依赖生产构建中已禁用的 `public/` 复制，也不携带 mock worker。2026-09-22 的生产预览已验证资源返回成功、两处 URL 一致及移动导航显示；本轮未重新构建或验证后端内嵌 release。

## 服务更新后的页面恢复

后端 session 只在进程内存中保存，重启后失效；前端仍按已有 401/4401 边界清理会话。登录页和初始化页随入口静态加载，避免旧标签在认证失效后才请求已经被新构建替换的认证分片。该改动不持久化服务端 session，也不改变 Cookie/Bearer 协议。

[`lazy-page.ts`](../../../frontend/src/app/lazy-page.ts) 在模块加载函数外统一捕获拒绝（包括动态 JS、CSS 预加载和模块求值失败），包装成保留 `cause` 的 `PageLoadError`。不按浏览器错误字符串猜测原因；模块加载成功后的组件渲染异常不经过该包装。

[`AppErrorBoundary`](../../../frontend/src/app/AppErrorBoundary.tsx) 区分 `PAGE_LOAD_FAILED` 和 `RENDER_FAILED`：前者说明服务可能已更新或连接暂时中断，后者显示普通渲染异常，不再把所有异常解释为“只读会话”。两者均提供手动整页刷新入口；不自动重载、不自动重试失败模块、不写入浏览器存储，避免服务尚未恢复时循环刷新。提示明确刷新会丢弃未保存修改；错误边界替换组件树本身也不提供草稿恢复保证。

应用自己的 Console 诊断只增加稳定分类和组件栈，不主动输出原始 cause、资源 URL、接口数据或 props；原始异常不进入页面或持久化存储。已打开的旧版脚本不会被此次修改热替换，首次升级到修复版本后仍需刷新一次，后续标签才具备新的恢复行为。

2026-11-07 Windows 验证：新增 [`App.recovery.test.tsx`](../../../frontend/src/app/App.recovery.test.tsx) 用“入口加载后移除旧认证模块”的故障注入验证过期回登录和初始化入口；两项在修复前均显示旧全局错误页，修复后通过。[`AppErrorBoundary.test.tsx`](../../../frontend/src/app/AppErrorBoundary.test.tsx) 覆盖正常加载、JS/CSS/非 Error 拒绝、错误分类、安全文案和不重试。定向 5 文件 56 项、全量 42 文件 255 项 Vitest 与包含 typecheck 的生产 build 通过；测试仍有既有 Node localStorage、Ant Design 弃用和 React key 警告。此轮未部署真实服务或重新打包后端内嵌 binary。

同轮使用生产 `dist`、仓库 fixture 和独立 loopback HTTP 模拟服务完成浏览器故障注入：页面已加载后使刷新会话返回 401，并拒绝后续 JS/CSS 请求，仍正常返回登录页，新增代码资源请求和自动重载均为 0；将未加载的解析记录页 JS 返回 404，显示资源加载失败，路径、query 和 hash 保留且无自动重载；恢复资源后点击刷新，只发生一次文档重载并恢复解析记录页。两种路径的 localStorage/sessionStorage 均为空，临时服务已停止。这验证真实浏览器与生产前端资源，不代表真实 Rust 服务的新旧 binary 替换、WS 或外部反向代理验收。

## 认证状态

[`AuthProvider`](../../../frontend/src/modules/auth/AuthProvider.tsx) 首先请求 `authKeys.setup`；只有 setup 为 ready 才启用 session query。两者都关闭自动重试，并以 provider 的 loading/error/setupRequired/session 向页面提供状态。

- 初始化：`initializeMutation` 成功后写入 setup ready 和新 session；[`InitializePage`](../../../frontend/src/modules/auth/InitializePage.tsx) 负责表单与冲突后的状态刷新。
- 登录：`performLogin` 将返回 session 写入查询缓存，清除 sessionExpired 标志。
- API `401`（先用刷新凭据换发并重放，仍失败）或 WS `4401`：统一认证失效边界撤销内存凭据/连接，`onUnauthorized` 取消并清空 QueryClient，设置 sessionExpired、把 session 置 null，由 guard 统一跳转；重新登录不复用上一会话的数据。存在 session 时 AuthProvider 每 10 分钟、页面回到前台和网络恢复时调用同一同源刷新保活，只有保活收到 401 才立即进入该边界。此清理有独立 AuthProvider 回归。
- 退出：`performLogout` 的 finally 取消查询、清空 query client、将 session 置 null，然后跳转 login；即使网络退出失败也回收本地状态。

[`ProtectedRoute`](../../../frontend/src/modules/auth/ProtectedRoute.tsx) 按 loading -> error -> setup-required -> no-session -> Outlet 处理。鉴权错误先显示错误页，不直接假定未登录；跳转携带来源 pathname。

## HTTP client 与类型

[`apiV2Request`](../../../frontend/src/shared/api/client.ts) 固定 `/api/v2` 前缀，认证也使用该版本；默认 10 秒 timeout，支持调用者 AbortSignal、内存 Bearer 和统一错误处理。业务请求使用 Bearer 且 `credentials: omit`，认证专用请求才携带同源 Cookie，详见下节。client 校验 JSON Content-Type、解析错误 envelope，保留 request ID/retry-after 及受限字段错误；非鉴权请求 `401` 通知统一监听者。普通成功值最终是泛型断言，不是完整 OpenAPI 响应运行时 validator。

认证、配置、保留、指标、历史与实时消息均来自 [v2 OpenAPI](../../../frontend/openapi/management-api-v2.yaml) 生成的 [`generated-v2.ts`](../../../frontend/src/shared/api/generated-v2.ts)；[`types.ts`](../../../frontend/src/shared/api/types.ts) 只提供认证与错误的别名。schema 改动后使用 `generate:api`，命令见[前端 README](../../../frontend/README.md)。v1 schema、生成文件、client、fixture 与旧页面已删除。

### 统一安全错误与操作语义

[`errors.ts`](../../../frontend/src/shared/api/errors.ts) 的 `ApiError` 和 `getSafeErrorMessage` 保留原中文通用说明，再追加服务端安全 `diagnostic` 的阶段、资源、说明和原因码；没有诊断时仅使用 client 从已识别错误 envelope 提取的安全 message，固定英文通用失败句不取代中文回退。原始 `Error.message`、`cause`、HTML 或非 JSON 响应体不会进入 UI。诊断文本按 UTF-8 字节限长并清理控制/双向显示字符，关联 ID 仅接受受限标识；字段错误也有界并在统一文案中可见。完整字段与上限仍以 [OpenAPI](../../../frontend/openapi/management-api-v2.yaml) 为准。

[`client.ts`](../../../frontend/src/shared/api/client.ts) 将非 JSON 或 JSON 解析失败的 HTTP 错误按真实状态分类并保留响应头 request ID；HTTP 成功但内容不合法才归入 `invalid-response`。配置保存是同步请求，`persisted: false` 仍说明运行态已经生效，不能显示为拒绝；超时、网络中断或非法响应只回读状态，不自动重放写入。会话刷新与原有 401 重放边界未改变。

[`ConfigFormModal`](../../../frontend/src/shared/components/ConfigFormModal.tsx)、客户端抽屉、[`PageState`](../../../frontend/src/shared/components/PageState.tsx) 与全局配置状态均通过普通 React 文本展示统一文案，不使用 HTML 注入。保留预览错误单独存入 DNS 表单状态，避免被 mutation 外的 catch 吞掉；资源列表展示刷新失败及继续沿用旧内容的语义，辅助引用查询和系统指标刷新错误也不再静默隐藏。

2026-11-08 Windows 验证：Node.js 26.8.1、pnpm 11.25.0，`pnpm run generate:api`、`pnpm run typecheck`、完整 Vitest 44 文件 273 项、`pnpm run test:contract:v2` 6 项及生产构建通过。新增覆盖细分诊断、旧响应回退、字段错误、非 JSON HTTP、关联 ID、部分成功/未知状态、取消后的未决操作、恢复查询预算耗尽仍保留最后一次诊断、UTF-8 长度与控制字符，以及表单普通文本渲染；MSW/jsdom 和 schema 验证不替代真实浏览器或故障文件系统联合验收，后端链路验证见[管理端诊断](../backend/management.md#安全错误诊断与操作关联)。

## P1 Bearer 接线（2026-09-08）

[`auth/api.ts`](../../../frontend/src/modules/auth/api.ts) 消费初始化/登录的 `AuthSession`，access token 仅存于共享 client 的模块内存；返回 AuthProvider/查询缓存前重新投影 `user/expires_at`，不透传 token 或额外 session 字段。业务请求和 `GET auth/session` 只附加 Authorization Bearer、明确省略 Cookie。页面重载后，client 先调用同源 `POST auth/refresh` 恢复访问凭据，不读取 HttpOnly Cookie 或浏览器持久存储。

同一认证代次内所有请求共享一次在途刷新，刷新最多 5 秒且各等待方仍受自己的 10 秒/调用者取消约束。一个请求取消不终止其他等待者；登出/401 增加认证代次并禁止迟到刷新恢复会话，新登录不受旧请求迟到 401 影响。凭据在剩余 2 分钟内、以及保活调用时换发；已发出的请求返回 401 时先换发再重放一次（401 由服务端鉴权在业务处理前返回，重放不会重复执行写操作），只有刷新凭据也失效才结束登录态，此时不再重放；500 和结果未知一律不重放。重放按尝试各自计算 deadline，因此带重放的请求最坏约两倍超时。未到换发窗口的保活仍会更新服务端会话活跃时间，因此界面空闲不再触发空闲回收。登出仍清空本地状态，失败不等于服务端已撤销，沿用上节的错误边界。

mock 的业务 handler 也要求 Bearer，但其 Cookie/Origin 只由测试状态模拟，不充当生产替代。Vite 把 `/api` 透明代理到后端，未硬编码令牌或生产 baseURL；页面、认证与 mock handler 均使用 v2，不提供运行时版本开关。Bearer 测试覆盖并发、取消、迟到结果、写请求 401 换发后重放、500 不重放、刷新凭据失效结束登录态、保活换发、无 token session 投影和登录/登出流程。

真实内嵌 WebUI 的浏览器验证覆盖初始化、页面重载后的 Cookie 刷新/Bearer 业务请求、登出后刷新保持未登录、再次登录及 Cookie 清除。开发者接口只读确认 localStorage/sessionStorage 条目均为 0，`document.cookie` 不可读刷新凭据；Network 只记录请求头是否存在，不输出 token。该验证使用旧壳层的真实后端数据，不证明 FC-01 十二路由、FC-02 公共表单或 v2 配置接口完成。

## P1 应用壳层（2026-09-08）

[`AppLayout`](../../../frontend/src/shared/components/AppLayout.tsx) 从同一 `managementRoutes` 契约生成“监控 / DNS 管理 / 系统”三组 12 个一级入口，使用 Lucide 图标、浅色侧栏、面包屑、当前用户与图标化登出/折叠控件。桌面侧栏独立滚动；小于 720px 时改用 Drawer，不缩放固定宽画布。未知路径不选择任一菜单项，旧 `/runtime`、`/health`、`/statistics`、`/resources`、`/system` 路径不兼容跳转。

`/dashboard`、`/queries` 和 `/system-runtime` 使用 v2 真实指标/记录；其余九个配置入口使用 v2 类型化读写，旧占位页面与空 pending route 分支已删除。`/upstreams` 的“上游 / 上游组”tab 以 `tab=groups` 进入浏览器历史。主题 token 使用浅灰导航、白工作区、蓝色主操作及独立成功/警告/错误色；未增加暗色全站主题。

P5 Windows 内嵌 release 使用全新本地 v2 配置完成初始化，12 个路由分别在 1600×1040、1280×800、768×1024、390×844 直接进入，48 项均呈现预期标题且无页面级横向溢出或错误提示。窄屏导航、Hosts 编辑弹窗、Tab、Escape 与关闭后编辑按钮焦点恢复通过；Console warning/error 为 0。localStorage/sessionStorage 为空，脚本不可读刷新 Cookie，生产没有 service worker 接管。该轮前端 23 文件 96 项通过；后续安全和焦点修复后的 24 文件 98 项、最终快速切换 Busy 恢复和触控限制见 [WebUI 联合验收](../webui-acceptance.md)。

## P1 配置交互基础（2026-09-08）

[`shared/config/api.ts`](../../../frontend/src/shared/config/api.ts) 直接消费生成的 v2 DTO，提供 `fetchConfigState`、`fetchConfigModule`、`fetchSystemConfig` 读取以及 `saveConfig`、`reloadConfig`、`persistConfig` 写入；保存与重新加载的请求超时为 40 秒（后端 prepare 截止 30 秒、HTTP 总超时 35 秒），其余沿用默认 10 秒。写请求由调用方决定发起次数，client 不做 mutation retry。2026-11-26 起删除 validate、apply、operation、diff、restore、retry 调用。

[`query-keys.ts`](../../../frontend/src/shared/config/query-keys.ts) 只保留 `config-v2` 前缀下的状态与模块 key，以及系统运行状态页独立的 `["api", "v2", "config", "system"]`；保存、重新加载、写入磁盘成功后让二者全部失效，不再维护模块依赖表或带 revision 的 key。[`form-values.ts`](../../../frontend/src/shared/config/form-values.ts) 用 BigInt 做字节/duration 精确转换，区分继承与显式值、保留已删除引用占位，并在 variant 提交时只选择白名单字段；IP/CIDR helper 只负责词法检查，冲突和规范化仍以服务端为准。duration 表单换算只提供毫秒/秒/分钟/小时/天，回填按能整除的最大整单位归一化（`5000000000ns` → `5s`、`300000000000ns` → `5 分钟`，非整秒按毫秒精确展开），摘要展示复用同一换算的 `formatDurationText`，提交仍写回紧凑 duration；前端只拦必填字段的空值与零值、非法串和小数位超过后端 9 位上限的组合，TTL 上下限按后端语义允许 `0s`（表示该边界不设限），字段上下界仍由后端权威校验。字节侧对称：`ByteUnit` 只提供 B/KB/MB/GB/TB（1024 进制），`bytesToDisplay` 回填时先只保留数值 ≥ 1 的单位（避免把 64 MiB 写成 `0.0625 GB`），再取其中能精确表示（小数不超过导出的 `BYTE_DISPLAY_MAX_FRACTION_DIGITS`）的最大单位（`67_108_864` → `64 MB`、`1_572_864` → `1.5 MB`、`807_306_368` → `788385.125 KB`），保证用户不动字段时再次保存不改变字节数；`bytesFromForm` 全程 BigInt 并在 1..1 TiB 之外抛错。

[`ConfigFormModal`](../../../frontend/src/shared/components/ConfigFormModal.tsx) 统一受限高度、内部滚动、保存防重、脏关闭确认、安全错误与 request ID 展示，并提供字段路径到 Ant Design Form 的定位转换。它是业务表单容器而非 schema 自动表单；P3 各页面按自身领域上下界和类型分支使用该容器。共享 [`DurationInput`](../../../frontend/src/shared/components/DurationInput.tsx) 用“数字 + 单位”编辑 duration 字段，默认单位为秒，只在回填时换算一次（后端回显为紧凑串，历史配置可能残留纳秒串），避免把人类不可感知的 ns/us 量级暴露到界面；它已覆盖 DNS 缓存 TTL／快照周期、Hosts 检查周期、规则集更新周期、客户端与策略 TTL 覆盖和上游组超时，必填字段用 `durationRequiredRules`，可选边界用 `durationOptionalRules`（留空表示不设置，`0s` 表示该边界不设限）。共享 [`ByteSizeInput`](../../../frontend/src/shared/components/ByteSizeInput.tsx) 用同样的“数字 + 单位”形态编辑字节字段（`/dns-settings` 的内存上限与 T 参考大小），无法换算时向表单 emit `undefined`，由必填规则报错，而不是静默保留上一个有效值。

## 配置保存与磁盘状态（2026-11-26）

[`useConfigSave`](../../../frontend/src/shared/config/hooks.ts) 是所有配置页共用的保存入口，`retry: false`、`networkMode: "always"`，请求期间按钮 loading 并禁用；页面只构造 `ConfigChange`。结果处理：

| 结果 | 前端行为 |
| --- | --- |
| 200 `persisted: true` | 关闭弹窗，提示“配置已应用并同步到文件”，`config-v2` 前缀与系统运行状态查询失效 |
| 200 `persisted: false` | 关闭弹窗，警告“已生效但未写入磁盘，重启后会丢失”并附诊断；全局提示条出现“写入磁盘” |
| 409 `CONFIG_FILE_CHANGED` | 弹出“磁盘配置冲突”：取消 / 覆盖磁盘并保存（二次确认后带 `overwrite_disk: true` 重发）/ 重新加载后继续编辑（调用 reload，保留弹窗与草稿） |
| 409 `CONFIRMATION_REQUIRED` | 二次确认后带 `confirm_retention_shortening: true` 重发 |
| 409 `OPERATION_BUSY` | 提示稍后重试，保留草稿 |
| 422 `VALIDATION_FAILED` / `APPLY_FAILED` | `field_errors` 回填字段，其余错误与诊断显示在弹窗顶部，保留草稿 |
| 网络错误、超时或非法响应 | 提示“结果未确认”，只重新读取状态与模块数据，不自动重发 |

[`ConfigFormModal`](../../../frontend/src/shared/components/ConfigFormModal.tsx) 与客户端抽屉共用 `ConfigFormFeedback`：打开时记录全局与模块 `config_digest`，期间摘要变化只显示非阻断提示“配置已更新，保存时将以当前内容替换本条目”。草稿由模块查询一次性初始化，refetch 不覆盖，也不按同步状态禁用编辑。

[`DiskStatusBanner`](../../../frontend/src/shared/components/DiskStatusBanner.tsx) 挂在 `AppLayout` 下，读取 `useConfigState`（页面可见时 30 秒轮询，窗口聚焦时立即刷新）：`in_sync` 不显示；`modified` 显示“配置文件已在磁盘上被修改（或上次写入失败），与当前运行配置不一致”，提供“重新加载”和“写入磁盘”；`missing`、`unreadable` 只提供“写入磁盘”。“写入磁盘”先二次确认并说明会丢弃磁盘修改；重新加载失败提示校验/读取错误并说明运行配置未更改。[`ConfigSyncBadge`](../../../frontend/src/shared/components/ConfigStateSummary.tsx) 只区分“已同步”和“磁盘不一致”。

已删除 `operation.ts`、`pending-operation.ts`、`external-change.ts`、`external-adoption.ts`、`ConfigFileStatus`、`ExternalChangeBanner`、`ExternalChangeDrawer` 及其测试；`ApiError` 不再携带 operation ID，改为解析 `CONFIG_FILE_CHANGED` 附带的 `disk.status`。

2026-11-26 Windows 验证（Node 26.8.1、pnpm 11.25.0）：`pnpm run typecheck`、`pnpm run test:contract:v2` 10 项、生产构建通过；无其他负载时默认并发 Vitest 46 文件 326 项通过，与 Cargo 构建并行时曾有 1 项既有 ECS 编辑器用例超过 15 秒 `testTimeout`。真实内嵌 release 浏览器验证系统页需重启提示、DNS 配置页无该提示、外改后提示条与徽标出现、提示条重新加载、策略规则上移后保存遇冲突对话框三项选项、“重新加载后继续编辑”后再次保存同时保留外改与本次编辑。

## P1 系统运行状态（2026-09-08）

[`SystemPage`](../../../frontend/src/modules/system/SystemPage.tsx) 由 `/system-runtime` 挂载。进程数据由 [`getProcessMetrics`](../../../frontend/src/modules/system/api.ts) 读取唯一 `/api/v2/system/runtime`，沿共享 Bearer client 展示版本、启动时间、运行时长、RSS、CPU、线程与采样时间；旧 system 请求及管理能力列表已删除。

[`useProcessMetrics`](../../../frontend/src/modules/system/hooks.ts) 复用 30 秒可见性轮询和手动刷新；uptime 只从有效响应基准按接收时刻本地递增，隐藏页不逐秒渲染。RSS 格式化保留十进制 u64 字符串到 BigInt 的精度，并复用配置页同一套字节单位（KB/MB/GB/TB）；后端 measurement 的 `warmup`、`observation_gap`、`sampling_failed`、`unsupported` 原因显式呈现，不映射为零。页面没有 QPS/RPM、停止、重启或日志写操作。

Windows 真实浏览器使用当前 Vite 页面连接 `_fluxdns/fc14-ui-live-setup/` 的 loopback 后端，完成登录、导航、可用进程样本和手动刷新；实际 RSS/CPU/thread 及时间字段正确展示，刷新后 sample/uptime 推进，浏览器日志为空。该证据不覆盖窄屏或真实 OS 采样失败，后者仅由前端 fixture 与 BC-23 后端测试分别覆盖。

## 系统运行状态重设计（2026-09-27）

`SystemPage` 把原先「五列指标格 + Descriptions」的拼接改为三段式：4 个同构指标格、与格子共用同一条四列栅格的运行信息行、以及「运行环境」「数据面摘要」两张并排卡片。指标格固定为「13px 标签 / 30px 等宽数值 / 12.5px 口径说明」三段加 12px 间距，数值基线不再受内容长度影响；运行信息行放版本、启动时间、采样时间与采样来源，替代原先标签列固定 132px、右侧整行留白的 Descriptions；采样时间不再同时出现在指标格与底部说明行。

运行环境来自 `/api/v2/system/runtime` 新增的 `host` 对象（操作系统、内核或构建版本、架构、逻辑核心、主机名、进程 ID）与 `/api/v2/config/system` 的 `work_path`；数据面摘要来自 `/config/state`（“配置版本”栏显示 `config_digest` 前 12 位 + `ConfigSyncBadge`）、`/config/modules/listener`（绑定列表与传输类型）、`/config/modules/dns`（缓存快照状态/代数/文件大小）、`/config/modules/{hosts,rule_set}`（就绪计数）与 `/service/metrics`（在线身份计数，与服务状态页共用同一 query key，命中同一份缓存）。2026-11-26 起 `/config/system` 的 `restart_required` 非空时，页面顶部显示“以下配置已修改，需重启 FluxDNS 后生效：数据库、WebUI 监听、解析详情记录”中的对应项；该提示只在本页出现。主指标仍由 [`useProcessMetrics`](../../../frontend/src/modules/system/hooks.ts) 按可见性 30 秒轮询；`host` 字段缺失显示「暂不可用」且不附错误码，次级读取失败显示「暂不可用 + 契约错误码」，尚未返回显示占位符。手动「刷新」改为重取本页全部查询。

## P2 固定契约与只读基础（2026-09-08）

[`mocks/fixtures.ts`](../../../frontend/src/mocks/fixtures.ts) 新增严格绑定生成 v2 DTO 的服务指标、跨日记录、配置模块、系统白名单和保留状态样本。指标样本包含峰值、warmup 与观测缺口；记录样本包含同毫秒稳定 ID、原始身份与历史匹配分离、缓存生产者和截断 Answer。MSW 对应路由只返回固定契约数据，使用 Bearer 并保持 v2 `field_errors` 错误 envelope，不模拟分页、过滤或运行时 owner 已交付。

[`modules/dns-settings/api.ts`](../../../frontend/src/modules/dns-settings/api.ts) 暴露 DNS、统计、保留状态和正式 preview，[`modules/system-settings/api.ts`](../../../frontend/src/modules/system-settings/api.ts) 暴露系统白名单与 logs 模块读取；两者直接复用 `apiV2Request` 和配置模块 API。P3 页面已替换对应空态并接入编辑；P4 又将服务状态与解析记录接到同一 v2 契约。

## P3 单模块写入与代理配置（2026-09-08）

[`shared/config/hooks.ts`](../../../frontend/src/shared/config/hooks.ts) 统一消费模块 `ConfigRead` 和同步保存，各页面只负责表单与 payload 转换；保存结果分支见上文[配置保存与磁盘状态](#配置保存与磁盘状态2026-11-26)。

[`ProxiesPage`](../../../frontend/src/modules/proxies/ProxiesPage.tsx) 提供搜索、新建和按旧 name 编辑。表单在 env、file 与内联 URL 三类 SecretRef 来源间切换并提交当前分支，列表只显示引用位置和类型化引用数；内联 URL 的密码位以占位符 `FLUXDNS_REDACTED_SECRET` 回显，未改动时由后端从当前文档恢复原密码，只改密码时新值写入文件，不向浏览器泄漏实际秘密。交互测试检查同步保存、旧名称和 SecretRef payload；真实热应用和文件行为见 [Management 验证](../backend/management.md#配置保存与磁盘操作2026-11-26)。

[`HostsPage`](../../../frontend/src/modules/hosts/HostsPage.tsx) 已替换 `/hosts` 空态，读取类型化 `const/file` 来源、引用数和 Runtime ready/stale/failed 状态。表单按来源只提交内联正文或文件路径/更新周期，并保留 `json/hosts` 格式；来源切换不会携带隐藏分支字段。文件来源的检查周期用共享 `DurationInput`（默认秒），回填把后端回显（紧凑串或历史纳秒串）归一化成紧凑串。

[`RuleSetsPage`](../../../frontend/src/modules/rule-sets/RuleSetsPage.tsx) 已替换 `/rule-sets` 空态，区分 `const/file/remote` 与 `json/clash/dat`，并显示远程代理、刷新计划及 Runtime stale/failed 状态。表单只提交当前来源字段；`clash` 保持行格式，`dat` 不作为 YAML/JSON 文本解析，也未增加主动刷新端点。自动更新周期同样使用共享 `DurationInput`；列表刷新列经 `formatDurationText` 显示 `1 天` 这类可感知单位，不再直接输出后端纳秒串。

[`UpstreamsPage`](../../../frontend/src/modules/upstreams/UpstreamsPage.tsx) 已替换 `/upstreams` tab 空态，在同一模块读写 Hosts、DoH 和 Group。DoH 只提交当前 address/bootstrap/connect_ip/proxy/ECS 字段；组成员与 fallback 使用有序结构化名称/权重控件，类型和模式切换不携带隐藏字段。上游组弹窗的主要超时与回退超时改用共享 `DurationInput`，回填把 `5000000000ns` 显示成 `5 秒`，未编辑字段也在回填时归一化成紧凑串，不再把纳秒量级写回候选。嵌套组、循环、模式权重和改名引用仍由后端完整候选权威校验。v2 OpenAPI 同批补充 Listener/Upstream discriminator mapping，生成类型现在使用线上真实 `udp/tcp/doh` 与 `hosts/doh/group`，不再误用 schema 名称作为 type 值。

[`StrategiesPage`](../../../frontend/src/modules/strategies/StrategiesPage.tsx) 已替换 `/strategies` 空态。规则表单保持顺序并区分 Hosts 本地回答和 rule_set+upstream，两类字段互斥；上移、下移和移除均更新整体候选。cache、TTL、ECS 明确区分继承、启用和禁用，不用空值代替继承。启用 TTL 覆盖时最小/最大 TTL 用共享 `DurationInput`，留空表示不设置该边界，`0s` 表示该边界不设限。

[`ListenersPage`](../../../frontend/src/modules/listeners/ListenersPage.tsx) 已替换 `/listeners` 空态。UDP/TCP 编辑地址、端口、策略和可选 Hosts；DoH 编辑有序 route 及多个 endpoint，并按 TLS terminate/external、peer/forwarded_header/proxy_protocol 选择白名单字段。列表从 Runtime 投影显示实际 binding/accepting，保存后的物理冲突、差量重绑和补偿仍由后端 prepare/owner 决定。标题区与 服务状态／解析记录 共用同一套层级（h2 34px、字重 650、字距 -1px、下边距 32px、操作区垂直居中），副标题为同构短句，右上角只保留 `ConfigSyncBadge` 同步胶囊与主操作按钮；胶囊读全局 30 秒轮询的配置状态，与全局提示条结论一致，编辑和保存不受同步状态限制；列名、搜索、空态与弹窗标题统一为中文。

[`ClientsPage`](../../../frontend/src/modules/clients/ClientsPage.tsx) 已替换 `/clients` 空态。页首四张概览卡（客户端数与仅按 ID 匹配数、自定义策略、含覆盖项、IP/CIDR 条目）与列表上方的“全部 / 自定义策略 / 含覆盖”分段筛选共用 [`client-view`](../../../frontend/src/modules/clients/client-view.ts) 的纯函数统计；搜索覆盖名称、`client_id` 与 IP。列表每行展示名称、单行等宽 `client_id` 与复制按钮，IP/CIDR 超过两条折叠为 `+N` 悬停展开、无 IP 时提示“仅按 ID 匹配”，策略区分自定义（实色）与“继承默认”（虚线），覆盖项列只列出未继承的缓存/TTL/ECS（TTL 边界按紧凑单位显示，`0s` 显示为“不限”）。保存成功后对应行短暂高亮。

编辑改为 560px 右侧抽屉 [`ClientFormDrawer`](../../../frontend/src/modules/clients/ClientFormDrawer.tsx)，按“基本信息 / 匹配规则 / 策略与覆盖”分组，缓存/TTL/ECS 用分段控件并在启用 TTL 覆盖或自定义 ECS 时行内展开补充字段；底部显示未保存状态，有改动时关闭需确认放弃。创建时直接输入 ID，并可“生成” UUID v4 形式的随机 ID（基于 `crypto.getRandomValues`，兼容非安全上下文）；编辑时 ID 默认只读（锁图标 + 复制），点“修改”后才可编辑，前端按后端规则预检格式（1-128 个 `[A-Za-z0-9._~-]`）和与已加载客户端的唯一性，“撤销修改”恢复原值。ID 实际变化时标签旁显示“已修改”、字段下方显示校验结果与原 ID，并展示影响提示；保存前弹出 [`ClientIdConfirmModal`](../../../frontend/src/modules/clients/ClientIdConfirmModal.tsx)，列出新旧 ID，并根据监听入口的 DoH 裸路由或显式模板列出带新 ID 的路径（生成与去重规则见[页面与查询](pages.md#路由与数据源)），勾选知情项后才能确认。只有 ID 变化时 payload 才在 `clientEditValue` 结果上追加 `client_id`；name、IP、策略及 cache/TTL/ECS 覆盖按旧 name 提交，历史记录不迁移。TTL 覆盖的最小/最大值使用共享 `DurationInput`，留空表示不设置该边界，`0s` 表示该边界不设限。页面额外读取 `listener` 模块仅用于生成 DoH 路径提示，读取失败时隐藏该区块而不阻塞编辑。

[`DnsSettingsPage`](../../../frontend/src/modules/dns-settings/DnsSettingsPage.tsx) 已替换 `/dns-settings` 空态，分区编辑缓存/快照、TTL、ECS、详情记录和 R/G/T。保留保存前调用正式 preview 获取真实 SQLite/WAL 字节与候选 UTC cutoff，并把结果并入后端 `retention_shortening` 确认；浏览器不自行计算权威水位，保存也不触发立即清理。缓存失败 TTL、乐观回答 TTL、最大陈旧时间、快照周期与 TTL 覆盖上下限统一用共享 `DurationInput`（必填字段要求大于 0，TTL 上下限允许 `0s` 表示不设限），回填不再出现纳秒串；字段上下界仍由后端权威校验。

[`SystemSettingsPage`](../../../frontend/src/modules/system-settings/SystemSettingsPage.tsx) 的 `work/rules/database/records` 活动源路径表达与 WebUI 监听来自 `SystemConfigRead` 且保持只读，不冒充 Runtime 解析后的绝对路径；日志 `enable/level/path` 单独通过 logs 模块单次保存，后端内部完成候选校验、热应用和持久化，不向启动配置字段提供伪编辑入口。

外部差异 Drawer 与组合采用已于 2026-11-26 下线：磁盘外改改由全局提示条的“重新加载”“写入磁盘”和保存冲突对话框的“重新加载后继续编辑”处理，见上文[配置保存与磁盘状态](#配置保存与磁盘状态2026-11-26)。

## P3 联合验收（2026-09-08）

Windows 内嵌 WebUI 连接 `_fluxdns/p3-live/` 的真实 ConfigV2 进程。脚本按依赖对十模块逐一执行 Bearer module GET、validate、202 apply、operation poll 与 GET 回显，全部得到 `applied_synced`。该批的 validate/apply/operation 与组合采用链路已于 2026-11-26 由同步保存取代，当前写接口见[后端 Management 实现](../backend/management.md#配置保存与磁盘操作2026-11-26)。

浏览器在 1440×900 逐项进入 12 个一级路由，均出现正式标题且无 `PendingModulePage` 或页面级横向溢出。日志表单真实保存发出 Bearer module GET、validate 200、apply 202、operation 200 和回显 200；DNS 保留表单确认 preview 200 严格先于 statistics validate/apply。真实外改后的 Drawer 显示 Hosts 与 logs 字段级差异，2 项全局组合采用经确认成功并自动关闭。390×844 下 DNS/Hosts 无页面级横向溢出，导航使用移动 Drawer，表格仅在自身容器滚动，编辑弹窗完整可操作；Console error/warning 为空。

该 P3 批次未实现或验证 WS/P4、P5、BC-27、HTTPS 反向代理、Linux/macOS、磁盘满和约 10 客户端/core 2ms 性能。P4 后续证据见下节；浏览器使用 loopback HTTP 与测试账号，未把 access token 写入日志、文档或浏览器持久存储。

## P4 共享实时连接（2026-09-09）

[`shared/api/events.ts`](../../../frontend/src/shared/api/events.ts) 维护唯一按需 `ManagementEventClient`。首次订阅先用现有内存 Bearer 调用 `POST /api/v2/events/ticket`，再以 `fluxdns.v1` 和 `fluxdns.ticket.<ticket>` 创建同源 WebSocket；URL 不含凭据，业务 Cookie 被省略且浏览器持久存储不保存 token。连接打开后按页面注册 metrics/query 订阅，最后一个订阅退出即关闭 socket；认证代次变化清理连接和退避计时，4401/401 进入已有 unauthorized 边界。

非正常断开且仍有订阅时按 500 ms、1 s、2 s 递增，最高 10 s 重连，每次重新签发 ticket。metrics 每个订阅保留由全量基线和每秒增量帧拼装出的序列，重连或增量与基线不连续（含缺基线、帧内本身有洞）时丢弃本地序列并重新订阅，等新的全量基线重建，不用带洞序列绘图；queries 保留 HTTP 返回的 `snapshot_cursor`、`retention_revision` 和过滤条件，收到 replay 后推进 cursor，收到 epoch/cursor/overflow/gap/retention resync 则重新读取 HTTP 权威首屏。页面隐藏会取消订阅，恢复后先 refetch 再连接，避免把断流补成零值或继续使用过期水位。

[`DashboardPage`](../../../frontend/src/modules/dashboard/DashboardPage.tsx) 已切换 `/api/v2/service/metrics`，显示 RSS、CPU 占用、最近 60 秒 QPS、最近 600 秒 RPM、在线身份及共同时间轴图表；CPU 与 RSS 来自同一进程采样快照，CPU 以占满一个核心为 100%，采样超时按 `observation_gap` 降级。卡片沿用后端 measurement；图表的 RPM 不由快照里的分钟级 `rpm_trend` 绘制，而是把快照逐秒 `qps_trend`（订阅基线加每秒增量拼装出的序列，自带窗口起点前 60 秒前瞻样本）与页面本地缓存的最近 120 秒逐秒 QPS 合并后按过去 60 秒滚动求和，同一秒以最新快照为准，缓存只在快照缺少该秒时补位（跨后端实例的秒点网格不一致时不参与）。自绘 SVG 曲线提供可访问名称/数值表，不跨不可用点或不连续秒点连线；warming 和 observation gap 保留后端语义。`QueriesPage` 的 v2 HTTP/WS、500 条/2 MiB 缓冲与稳定详情见[页面实现](pages.md#查询与缓存行为)。

Windows `_fluxdns/p4-live/` 内嵌 debug binary 的独立真实 socket smoke 覆盖 UDP DNS、HTTP 快照、WS 在线推送、断线 replay 和登出 4401。浏览器验证页面重载后的 Bearer、空 localStorage/sessionStorage/Cookie 可读值、带 Bearer 的 ticket 请求和无 token 的 WS URL；真实 DNS 使 dashboard QPS/RPM/在线身份变化，queries 自动刷新收到新记录。详情打开期间新增记录只进入提示，固定 record ID 不变，显式查看后才更新首屏；1440×900 与 390×844 均无页面级横向溢出，移动 Answer 修复后可读，Console 无 warning/error。页面可见性恢复由组件测试覆盖。外部 HTTPS 反向代理、Linux/macOS、真实网络慢读饱和、约 10 客户端和 2ms 性能未验证。

## 能力与证据

2026-09-07 P0 补充：[`generated-v2.ts`](../../../frontend/src/shared/api/generated-v2.ts) 由 [v2 OpenAPI](../../../frontend/openapi/management-api-v2.yaml) 生成，只有新契约模块消费。现有 `apiRequest`、AuthProvider、Vite 代理、mock 和 App 路由未切换；新增 `apiV2Request` 仅由明确的新版模块调用，不提供运行时 v1/v2 选择开关。

[`route-contract.ts`](../../../frontend/src/app/route-contract.ts) 固定 12 个一级路径与配置模块映射，保留 `/dashboard`、`/queries`；上游组仅为 `/upstreams` 页内 tab。App 与导航消费该表，P3 九个配置入口均已挂载领域页面；路径存在仍不能替代其真实读写与浏览器证据。

[`shared/config/contract.ts`](../../../frontend/src/shared/config/contract.ts) 直接消费生成类型，草稿不携带写入前置版本；`clientEditValue` 默认剔除 `client_id`，修改请求身份由调用方显式追加，`decimalToSafeInteger` 在大整数转表单前检查安全范围。全局磁盘状态由壳层提示条消费 TanStack Query，不另建可变配置权威。

FC-02 定向 Vitest 共 27 项，覆盖 v2 Bearer 路径、字段错误、配置 endpoint、operation 单次发送/回读/unknown、query key/失效、单位/duration/IP/继承/variant 及脏关闭确认；与 Rust 共用的 schema 夹具测试见[交付实现](../delivery.md#前端与接口生成)。这些验证使用 MSW/jsdom，不证明后端配置 route、真实文件、浏览器路由离开或内嵌环境已经接线。

| 能力 | 代码实现 | 正式入口接线 | 验证证据 | 已知限制 |
| --- | --- | --- | --- | --- |
| setup/session gate | AuthProvider + ProtectedRoute | bootstrap 的 provider/router | P1 认证测试及真实初始化/登录/刷新/登出；P3 内嵌深链接重载恢复 | 外部 HTTPS 代理未验收 |
| 部署后页面恢复 | App 静态认证入口、lazyPage、AppErrorBoundary | bootstrap 与全部懒加载路由 | 2026-11-07：先红后绿回归、全量 Vitest、生产包浏览器 401/分片 404/手动恢复，见[恢复说明](#服务更新后的页面恢复) | 浏览器后端为 fixture；未做真实 binary 升级；旧标签首次需刷新 |
| 同源请求/取消 | `apiV2Request`、unauthorized listener | 各 module API 共用 client | 并发刷新/取消/迟到结果测试及真实 Bearer 请求头观察 | 普通泛型响应不是完整运行时 schema 校验 |
| 退出数据清理 | `performLogout` finally、`onUnauthorized` | logout 与 HTTP/WS 认证失效统一回收 | 认证失效清空业务缓存的组件回归、真实登出撤销与重启后登录 | 网络 logout 失败仍不能证明服务端已撤销 |
| P3 v2 配置页面 | 九个领域页面、generated-v2、module hooks | 受保护路由与同步保存 API | MSW/完整 Vitest；2026-11-26 真实 release 浏览器策略规则上移后保存 | 跨平台与原生触控边界见联合验收 |
| 共享实时连接 | events client、认证代次与订阅 owner | v2 ticket + WS | Vitest；真实 ticket/WS、断线 replay、登出 4401 与 Network/Storage | 外部 HTTPS 与真实网络慢读饱和未验证 |
| 服务状态 | DashboardPage/hooks/chart | v2 HTTP metrics + WS metrics | 真实 DNS 流量、指标变化、可访问图表、桌面视口 | 真实 OS failure 样本与深色样例未复核 |
| 系统运行状态布局与主机信息 | system Page/hooks/api、共享 config hooks 与 `ConfigSyncBadge`、[index.css](../../../frontend/src/styles/index.css)、`ProcessMetrics.host` | 4 格指标 + 运行信息行 + 「运行环境」「数据面摘要」卡片 | 2026-09-27：前端 31 文件 164 项 Vitest、`tsc --noEmit`、生产构建与 v2 schema 契约 4 项通过；后端 `cargo fmt --check`、`cargo clippy --all-targets --all-features -- -D warnings`（Windows msvc）通过 | 未做真实浏览器视觉复验；Linux/macOS 主机采集分支未在本机编译；在线客户端与缓存快照复用现有模块读取接口 |
| 解析记录 | QueriesPage/hooks/realtime/detail | v2 HTTP search/detail + WS queries | Vitest；真实 UDP/HTTP/WS、稳定详情与桌面/移动浏览器 | 原生触控限制与性能测点见联合验收 |
| mock 隔离 | bootstrap DEV gate、Vite 构建 | 显式开发变量启用 | 本轮静态 | mock 不证明后端集成或安全验收 |
| 12 路由壳层 | route-contract、App、AppLayout、九个配置页 | 受保护路由与分组导航 | 1440×900 逐路由标题/溢出检查和 390×844 移动导航 | 旧占位/页面/API 已退出，平台边界见联合验收 |
| 配置交互基础 | config api/hooks/query keys/form values、ConfigFormModal | 全局 state 与十模块领域表单的同步保存 | 2026-11-26：Vitest 覆盖保存各结果分支、冲突对话框三项、提示条四态；真实 release 浏览器保存/冲突/重新加载 | 运行时响应仍由后端 schema/owner 权威校验 |
| 磁盘状态与冲突处理 | DiskStatusBanner、`useConfigDiskAction`、`useConfigSave` 冲突分支 | `AppLayout` 全局提示条、各配置页同步徽标 | [DiskStatusBanner 测试](../../../frontend/src/shared/components/DiskStatusBanner.test.tsx)、[保存测试](../../../frontend/src/shared/config/save.test.tsx)；2026-11-26 真实浏览器外改提示、重新加载与“重新加载后继续编辑” | 文件变化以 HTTP 轮询/聚焦刷新发现，WS 只推送摘要变化 |
| 系统运行状态 | system Page/hooks/api、共享 formatters | `/system-runtime` 读取唯一 v2 进程指标及基础信息 | FC-14 测试及 Windows 真实浏览器/后端可用样本；P3 窄屏无溢出 | 真实不可用 OS 样本和 Linux 未做浏览器验收 |
| 测试定时器收尾清理 | [setup.ts](../../../frontend/src/test/setup.ts) 的 `pendingTimers` 包装与 `afterAll` 清理 | `vitest run` 的每个测试文件 setup 生效；release workflow 的 frontend job 在该 setup 上执行 `pnpm run test` | 2026-09-30：改前用临时观测统计，31 个文件中 10 个在收尾时仍有未清理定时器（延迟 0/10/100ms，单文件最多 191 个）；改后 `pnpm run test` 连续两次 31 文件 176 项通过，`pnpm run typecheck` 与生产构建通过，收尾均为清除后归零 | 只包装 `setTimeout`，未覆盖 `requestAnimationFrame`／`setInterval`；本机未复现 CI 的未处理错误（本地观测到 0 次拆除后触发），修复效果需下一次 Actions 运行确认 |
| 全站主题与二级弹窗体系（2026-12-24） | [theme.tsx](../../../frontend/src/app/theme.tsx)、[design-tokens.css](../../../frontend/src/styles/design-tokens.css)、[AppLayout.tsx](../../../frontend/src/shared/components/AppLayout.tsx)、[ConfigFormDrawer.tsx](../../../frontend/src/shared/components/ConfigFormDrawer.tsx)、[SafeDeleteModal.tsx](../../../frontend/src/shared/components/SafeDeleteModal.tsx)、[DiagnosticModals.tsx](../../../frontend/src/shared/components/DiagnosticModals.tsx)、[CommandPaletteModal.tsx](../../../frontend/src/shared/components/CommandPaletteModal.tsx)、[ChangePasswordModal.tsx](../../../frontend/src/shared/components/ChangePasswordModal.tsx)、[InfoTip.tsx](../../../frontend/src/shared/components/InfoTip.tsx) | `AppProviders` 包装全站浅/深色 Ant Design 与 CSS 令牌；`AppLayout` 顶栏左侧提供折叠按钮、`⌘K` 命令面板、全局 `ConfigSyncBadge`、服务端时区偏移与主题切换，侧栏折叠态仅保留居中品牌图标，底部提供改密与登出；9 个配置页统一采用抽屉与安全删除弹窗，[diagnostics.ts](../../../frontend/src/shared/api/diagnostics.ts) 接入新增 6 个 v2 端点 | 2026-12-24 Windows（Node 26.8.1 / pnpm 11.25.0 / Rust 1.98.0）：`pnpm run generate:api`、`pnpm run typecheck`、`pnpm run test:contract:v2`（10 项）、全量 `pnpm run test`（47 文件 333 项，含新增 [Overlays.test.tsx](../../../frontend/src/shared/components/Overlays.test.tsx) 5 项）与 `pnpm run build` 均通过；仅用户显式切换主题时写入 `localStorage`，初始加载保持 `localStorage.length === 0` | 本轮未执行真实浏览器多视口目视、深浅色对比度实测或独立 live 进程端到端验收；既有 jsdom Node `localStorage` 实验性警告与 Ant Design `Alert` 弃用提示仍存在 |

当前完整前端、release、浏览器及端到端证据统一见 [WebUI 联合验收](../webui-acceptance.md)。上节带日期的 P1-P4 数量是历史批次结果；平台与原生触控限制不由 mock 或组件测试替代。

## 认证与系统信息统一 v2（2026-09-09）

BC-27 切换后，初始化、登录、刷新、登出和 session 统一请求 `/api/v2/auth/*`；共享 client 的内存凭据、取消与认证代次规则保持不变。系统运行页从唯一 `/api/v2/system/runtime` 响应读取版本、启动时间和进程采样，删除独立的旧 system query/hook。FC-15 已删除无路由的 runtime/health/statistics/resources 页面、专用展示组件、API/hooks、v1 生成产物和 fixture；公共认证类型只别名到 v2。

## 旧页面退出验证（2026-09-09）

`df1a145` 加 FC-15 工作树：生成唯一 v2 类型后 typecheck、23 文件 96 项 Vitest 和生产 build 通过；删除旧 fixture 的专用断言，保留 v2 查询键、页大小、身份和敏感字段覆盖。后续四档浏览器、深色样例和认证/焦点修复后的完整验证见 [WebUI 联合验收](../webui-acceptance.md)。
