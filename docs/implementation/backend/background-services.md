# 后台服务实现

> 文档状态：有效
>
> 适用范围：资源刷新、解析完成事件、统计/详情、缓存持久化和观测的实际所有权
>
> 最后核对：2026-09-09（P5 当前布局、旧路径退出、Clippy 和 Windows 主链路验收）
>
> 核对基线：`417cc32`；当前完整回归见 [WebUI 联合验收](../webui-acceptance.md)
>
> 2026-09-06 增量核对：仅更新连接/负载驱动、命令和本次开发验证；其余正文保留上述历史核对范围
>
> 同日文档收口：经用户确认结束剩余验证专项，仅维护已知边界和引用；不新增运行结论，不重跑历史测试
>
> 2026-09-08 增量核对：BC-11 已核对 schema v9、共同水位、每日 scheduler、manifest 物理回收与生产 owner；其余正文保留原核对范围
>
> 2026-11-07 增量核对：`eedc312` 加本次工作树，仅核对 V4-S01 的触发器 DDL 连接生命周期及旧 schema 回归；生产连接池、事务和重试语义不变
>
> 2026-11-08 增量核对：`de39a28` 加本次工作树，仅核对 dat selector 按需加载在 prepare、remote 恢复/抓取与 file/remote 刷新链路的接线
>
> 2026-11-08 增量核对：`3d1a92e` 加本次工作树，仅核对 remote 刷新在 304/200 路径各解析一次及 304 后解析失败不补发请求
>
> 2026-11-10 ECS 增量核对：基线 `d7c7792f4c8c44961e4d004c74a29b53e225552d` 加工作树，仅核对独立 ECS trace/投影、日分片可空扩列和历史兼容；其余范围沿历史日期。
>
> 2026-11-13 详情积压增量核对：基线 `0736080` 加工作树，仅核对详情写库失败后的 pending 上限、周期重试与取消/输入关闭；验证范围见下文 Storage。

## 资源准备与刷新

[`PreparedRuntime::prepare_with_policy_core_and_remote_resources`](../../../backend/src/runtime/prepared.rs) 装配 [`ReqwestResourceFetcher`](../../../backend/src/resource/fetcher.rs)，先形成 file hosts/rule-set 和 remote rule-set 的可用 snapshot，再创建 core。remote 数据由 [`remote.rs`](../../../backend/src/resource/remote.rs) 恢复或抓取并持久化，解析器在 [`resource/rules.rs`](../../../backend/src/resource/rules.rs) 与 [`hosts.rs`](../../../backend/src/resource/hosts.rs)，不是请求时解析原始文件。

dat 规则集的 [`load_rule_set`](../../../backend/src/resource/loader.rs)、`fetch_remote_rule_set` 与 `restore_remote_rule_set` 都从 `ResolvedRuleSet.selectors` 取引用集合并以 `DatSelection::Only` 解析；file/remote 刷新 worker 持有同一 `ResolvedRuleSet`，因此刷新也只编译被引用的 selector。被引用 selector 缺失时刷新失败并保留旧 snapshot。原始文件或 body 在解析期间仍完整读入内存，解析结束即释放；常驻部分只有被引用 selector 的索引。

`auto_update` 对应的 worker 由 [`service.rs`](../../../backend/src/service.rs) 的 `run_resource_refresh_loop` 纳入 Supervisor，通过 coordinator 查询当前活动实例。刷新在 per-resource epoch/CAS 边界发布，并合并 Policy 内容与 runtime metadata；旧候选/旧 runtime 结果不会直接覆盖新实例。2026-12-06 起，`PreparedRuntime::refresh_resource` 在新快照发布后同步替换 `resource_snapshots`/`host_resource_snapshots` 中对应资源条目，避免启动初始 `Arc<RuleIndex>`/`Arc<HostsIndex>` 长期滞留造成双份规则索引占用，并顺带尝试调用 `trim_allocator()` 归还临时解析峰值堆页。失败保留旧 snapshot，stale/retry 由 [`scheduler.rs`](../../../backend/src/resource/scheduler.rs) 与 [`refresh.rs`](../../../backend/src/resource/refresh.rs) 管理。

Policy 的 matcher/version/hash 先一起发布，随后单独更新 Runtime metadata，不是跨对象原子事务。fetcher 支持有界 ETag/Last-Modified 条件请求，结果区分 `Modified`/`NotModified`；拒绝重定向和其余非成功状态。2xx body 有界读入内存，解析成功才保存 content/manifest。

manifest v2 保存源身份 digest、fetcher 代际及不透明验证器，不保存原始 URL。只有本地 pair 完整、身份及代际匹配才发送条件头；304 返回后再次检查 pair，更新 manifest 与成功状态，不重写 body。失去条件基础时最多补发一次同 deadline 的无条件请求，再次 304 明确失败。URL/代理身份/格式变化不能复用旧验证器，新 fetcher scope 也隔离同 ID 的配置或凭据变化。兼容旧 manifest v1 内容恢复，但首次刷新无条件获取；详见 [Resource](../../architecture/backend/modules/resource.md)。[`fetch_remote_rule_set`](../../../backend/src/resource/remote.rs) 在条件请求前只调用 `read_verified_pair` 核验本地 pair 并取验证器；304 后重新核验，再经 `parse_rule_content` 解析一次本地内容，解析失败直接返回、不补发无条件请求；200 只解析新 body。每次刷新恰好解析一次，同一时刻也不会同时持有旧内容的两份临时索引；本地文件读取与 hash 校验仍保留。

## 完成事件与后台分发

> 2026-09-22 增量核对：`2b3b160` 加本次工作树，仅核对响应/缓存执行事实与详情投影；其余历史验证边界保留。

[`ResolutionRuntime::start_with_metrics`](../../../backend/src/resolution.rs) 在进程级创建 ingress、cache commit 和详情投影队列。`ResolutionPublisher::try_publish` 无等待接收 `ResolutionEnvelope`，`run_dispatcher` 尝试分发 cache candidate、更新 stats、交给启用的 writer 聚合请求指标，再在启用详情时尝试入队；各项失败独立计数。

`run_cache_worker` 执行异步缓存 CAS，`run_detail_projector` 构造有界详情并提交 writer。这些任务句柄由 `ResolutionRuntime` 持有，随 service 关闭，不是请求线程中的 SQLite 或详情格式化操作。

[`RequestTrace`](../../../backend/src/dns/trace.rs) 在实际 UDP/TCP/DoH 入站创建，记录完整请求接收的单调时钟起点；[`ResponseHandle::respond`](../../../backend/src/ports/inbound.rs) 在 encoder 成功完成写出后冻结响应微秒耗时，失败、取消和未记录明确区分，不将后台刷新、连接空闲或客户端 ACK 计入。原有 `duration_millis` 和 `dns_core_duration_micros` 仍在 core 完成时冻结，用于总/主链耗时及现有聚合统计。

同一 trace 关联普通 cache candidate 与 optimistic refresh：`CacheCommitCandidate::observe` 在无等待发布前设置写入任务；`schedule_optimistic_refresh` 设置刷新任务及实际回源目标/出口。guard 按真实 CAS 结果保存 inserted/updated/conflict/rejected/failed，队列拒绝、取消或丢弃保存 dropped；去重 follower 标记 coalesced，不声称它新建了刷新任务，已无须刷新标记 skipped。实际得到写回候选时 guard 另存写入响应类 `response_class` 与写入 TTL `ttl_secs`（见[DNS 管线](dns-pipeline.md#cache-与-ttl)），用于区分刷新拿到的是新记录还是仍为空应答；进入实际回源的后台刷新另存 `duration_us`（发起回源至写回完成或失败退出的微秒耗时），`coalesced`/未回源 `skipped`/`dropped`/`unrecorded` 保持为空。刷新路由与旧 cache producer provenance 独立，lookup miss/expired 不等价于写入成功。

详情 projector 用 owner 持有的 `JoinSet` 最多并发等待 128 个请求的响应与缓存终态，每项最多 6 秒；超时字段记为 unrecorded，慢刷新不串行阻塞后续详情。该等待不进入 DNS 主链，stats/telemetry 仍在 dispatcher 即时消费。记录包含完整执行事实后一次写入并通过既有 commit/replay 增量推送，因此后台刷新较慢时详情记录可晚于客户端响应出现；本次没有另建按请求更新的事件流。shutdown 中 JoinSet 随 owner 取消，保留现有 ingress/详情丢弃计数边界。

[`RequestTrace`](../../../backend/src/dns/trace.rs) 的内存聚合将 execution 与 ECS 分开，`settled_observation` 在原 6 秒预算内冻结同一 watch 快照；已知 request、前台和 cache_match 保留，未知刷新到期标 deadline，已取得交换不因后续写入等待而抹掉。`run_detail_projector` 保持 128 并发、一次详情提交，无同 ID 回写或第二类 WS 更新。持久化 `RequestTraceSnapshot` 字段集合与 `execution_json` 的 4096 字节和损坏语义不变。

[`ResolveDetailRecord::set_ecs`](../../../backend/src/storage/resolve_log.rs) 在后台按 [`MAX_ECS_JSON_BYTES`](../../../backend/src/dns/ecs.rs)（4096 UTF-8 bytes）校验和编码观测；writer 同一事务写 `execution_json` 与独立可空 `ecs_json`，成功后才发布 commit。写 lease 先校验受管路径/layout/day/对象，再幂等增加缺失可空列；只读缺列/NULL 返回未记录，不创建、迁移或回填历史。ECS 非法、超限或损坏只降级该字段并记录固定安全原因，其他字段的原有严格损坏规则不放宽。旧版已知字段读取逻辑由基线夹具实际回读验证，新增列不要求回退删列；旧写入省略列保留 NULL。

commit 内存投影和 SQLite 历史读取都携带同一 ECS；replay 的保守字节估算包含 ECS 上界，实际出站序列化仍受既有队列预算。子网只进入受保护详情；领域类型和 DTO 使用安全 Debug，普通日志、metrics 与错误正文不输出地址或 wire。字段权威及 HTTP/WS 转换见[Management 实现](management.md#请求级-ecs-统一投影)。

2026-11-10 ECS 增量的工程结果与取消运行时验收边界见 [ECS 工程验证](management.md#ecs-工程验证与边界)。开发阶段曾显式运行 release 的 `benchmark_udp_resolution_observation_profile`：每类 1000 个、并发 1 的本机 UDP 样本，详情开启时 `detail_accepted=3002`、`detail_dropped=1040`、`detail_failed=0`。该辅助样本早于最后的观测开关与焦点修复，不是最终发布性能验收，也不能支持详情零丢失或生产 SLO 承诺；既有有界队列及丢弃计数语义不变，不以 DNS 低延迟掩盖详情丢弃。

2026-09-22 验证：Windows 后端全量 807 项通过、4 项既有忽略；全 target/feature Clippy 无警告。新增覆盖响应耗时冻结、失败发送、guard 丢弃、等待上限、真实刷新更新和旧分片读取/扩列后稳定 ID。本机独立夹具验证 UDP/TCP/DoH、HTTP 详情、新建/命中缓存及真实 60 秒 TTL 过期后的乐观缓存更新；WS 推送、断线 replay 与会话撤销使用项目脚本验证。未重跑忽略的性能/长期压力专项，不外推到远程网络。

service 在 core 返回时冻结 port 字段 `duration_millis` 和 `dns_core_duration_micros`：前者从 transport 接入计时点到 core 完成，后者仅 core 主链；都不包含响应编码/写回或后台排队、详情投影和数据库写入。DoH 总耗时可能包含入站 TLS 与 HTTP 读取/解析。dispatcher 的 `attempt_outcome` 维度也来自这一请求终态，不是独立的逐 upstream attempt 事件。

transport 捕获的可选原始 `client_id`/有效 client IP 随 `ResolutionDetailSource` 进入详情链。Policy 在当次 Runtime 内把 `ClientMatchObservation` 冻结为 `Id` 或 `Ip` 来源及匹配时的客户端 ID；事件消费与后续 reload 不重新查询客户端目录。stats 的客户端维度只消费该冻结 ID，不读取可变管理名称；请求原始身份不进入 telemetry label 或事件 `Debug`。生产 v2 配置为每个客户端提供唯一 `client_id`，因此 ID/IP 命中都能冻结同一个身份；旧历史不补造或重匹配。管理端修改某客户端的 `client_id` 后，新事件冻结新 ID，已写入的详情与统计仍归属旧 ID，二者不合并。

## Storage

[`StorageRuntime::open`](../../../backend/src/storage/service.rs) 在 DNS bind 前打开统计 SQLite，并构建独立的详情日分片 registry/writer；`database` 始终必需，关闭 `resolve_log` 不关闭聚合统计，也不会创建新的详情目录或文件。

[`StatsPersistenceWorker`](../../../backend/src/storage/stats.rs)、[`statistics.rs`](../../../backend/src/storage/statistics.rs) 与 [`ledger.rs`](../../../backend/src/storage/ledger.rs) 负责 epoch、待提交批次和幂等去重；内存中的 `BatchLedger::committed` 最多保留最近 512 条（`MAX_RETAINED_COMMITTED_BATCHES`），防止未触发保留裁剪时内存台账单调增长。SQLite adapter 在同一事务内更新聚合和 ledger，成功后 ack；普通不可用保留 pending 重试，pending 内存保护或不可恢复错误通过 service/Supervisor 处理。

2026-12-25 增量核对（轻量 ETL 预聚合）：新分片及可写打开的既有分片幂等初始化 [`0004_detail_rollups.sql`](../../../backend/migrations/detail/0004_detail_rollups.sql) 中的 `rollup_state`、`rollup_timeline_5m`、`rollup_hourly_summary`、`rollup_hourly_dims`、`rollup_hourly_client` 与 `rollup_hourly_domain`（保持 `detail_meta.layout_version = 1` 不变）。`write_records_pooled` 在每次批写事务内（5 秒或满 128 条）检查 `rollup_state.cursor_row_id` 连续后同步内存折叠并 `UPSERT` 增量；`StorageRuntime` 在 `dns.resolve_log.enable=true` 时另启动低优先级后台回填任务，按日期倒序每次以 2,000 行短事务补齐历史旧分片并在历史日追平后标记 `complete=1`（单日分片完成回填后触发一次分配器归还）。管理面 `GET /api/v2/service/overview` 对 `24h`（按小时整点对齐）、`7d`、`30d` 优先读预聚合表并带 5 秒内存缓存（未回填完的旧分片自动回退原始 `resolve_log`），只读临时分片连接页缓存统一收紧为 1 MiB（`-1024`），且将聚合超时（`detail_status="timeout"`）与存储不可读写（`detail_status="degraded"`）区分返回。

详情由 [`resolve_log.rs`](../../../backend/src/storage/resolve_log.rs) 投影，再交 [`detail_shards.rs`](../../../backend/src/storage/detail_shards.rs) 的唯一有界 detail worker 批写。worker 按事件 UTC 日选择 `<records_path>/YYYY-MM-DD.sqlite3`，满批立即提交，低流量尾批由周期 flush 处理；一次事务只处理队首同日记录。2026-12-06 起，detail worker 通过 `write_records_pooled` 复用当日单连接写入池（`cached_writer`），避免每 5 秒重复开关 SQLite 连接池与后台线程引发的 glibc arena 碎片；跨日切换、退役（`begin_retirement`）、水位发布（`begin_retention_publication`）、租约腾让、写入异常及 worker/store 停机时均会显式关闭该复用连接。统计库与详情分片连接统一设置 `PRAGMA cache_size = -1024`（每连接约 1 MiB 页缓存上限）。registry 仍以日锁串行同一分片、全局最多 4 个活动单连接 pool，读 lease 缺文件时不建库，retirement 先阻止新 lease 再等待已有 lease。`writer.rs` 是内存 contract 实现，不是正式 SQLite writer。[`detail_query.rs`](../../../backend/src/storage/detail_query.rs) 提供跨分片 storage 读口并已由 BC-13 的正式 v2 历史 API 消费；旧单库 Management 读模型已删除。

详情 worker 的 `pending` 最多保留 `max_batch` 条；满批写库失败后禁用接收分支，仅沿原 flush 周期重试，不能继续把 channel 搬入内部积压。默认 channel 为 1024 条、批次为 128 条，因此该 writer 的稳定积压最多 1152 条；事务中的临时批次副本及上游 projection 队列另有各自边界，这不是进程 RSS/堆字节上限。channel 满时 `try_write` 继续无等待返回 `ResourceExhausted`，由现有 resolution 失败计数记录；保留已接纳记录供恢复后顺序补写，不阻塞 DNS 或统计。取消或满批状态下输入已关闭时，worker 将有界余量交回原 shutdown，剩余 deadline 内排空或显式返回写入错误，不新增配置或持久化格式。

[统计主库初始化 SQL](../../../backend/migrations/0001_statistics.sql) 直接创建 v2 layout、当前 schema 9、统计/ledger 和共同保留状态，不创建旧单库详情表，也不执行旧版升级。已有 v2 标记和 schema 9 的库直接校验并重开；未标记或其他 schema 拒绝，不转换或清库。新详情文件使用 [`migrations/detail`](../../../backend/migrations/detail) 的 layout v1：`detail_meta` 固定版本和唯一 UTC 日，`resolve_log` 保持当前有效字段，日归属 trigger 约束记录只能属于该文件日期；时间、耗时及 client ID/IP、历史匹配 ID、qname 使用查询索引。两类 SQLite 均使用 WAL、NORMAL synchronous 和 busy timeout；统计库保留串行 operation lock，详情连接由 registry lease 管理。

主库首次初始化在一个事务执行完整 SQL、layout 和 metadata；版本不符直接失败。`connect_with_deadline` 将建目录、连接和初始化纳入 open 的同一预算；随后 `startup_write_probe` 在独立事务中实际更新 metadata 并回滚，不提交统计或详情。详情目录只在首个写 lease 时创建；已有日期文件必须声明匹配的 layout/day 和完整表、索引、trigger，普通外部 SQLite 或路径/文件身份异常会被拒绝。失败/超时不产生可服务 lease。

停机时 `run_until_stopped` 关闭详情输入并将剩余 worker/队列交回 owner；正在执行的批次先结束，其余详情不抢先排空。`StorageService::shutdown` 提交统计并关闭主 pool，随后 `StorageRuntime` 用剩余时间排空分片详情、拒绝新 lease 并等待活动连接归还。启动/停机 deadline 不重置，但不能强制中断已进入 OS/SQLite worker 的操作；超时不伪装为成功或零丢失。

2026-11-13 Windows、Rust/Cargo 1.98.0，基线 `0736080` 加工作树：新增 `failed_detail_writer_*` 三项在修复前均复现越界接收/积压，修复后全部通过，覆盖持续失败与 channel 拒绝、满载取消、存储恢复后全部记录有序且不重复提交、输入关闭后交回队列和 shutdown 补写；失败次数通过测试专用通知同步，不用固定等待时长推断。真实 SQLite 回读使用独立 `_fluxdns/p2-detail-shard-tests/` 夹具，故障由目录占住分片文件路径构造，不代表真实磁盘满或权限故障验收。`cargo test --manifest-path backend/Cargo.toml --locked --offline --bin fluxdns` 的 `storage::`、`resolution::`、`service::tests::` 筛选分别通过 85、7、68 项，最后一组保留 4 项手动忽略，筛选范围有交集；最终完整默认 binary 测试（`-- --test-threads=4`）为 978 passed、0 failed、5 ignored，all-targets Clippy（`-D warnings`）、格式、文档及 diff 检查通过。未修改个人配置、schema 或 API，未部署或运行线上磁盘故障验收。

### 业务时间存储

2026-09-09 / `6595cef` 加 BC-27 工作树：统计库直接初始化当前 schema，单库详情 writer/配额、旧迁移 SQL 和 `ResolveBatch` 已删除。首次完整串行 Cargo 回归为 813 通过、2 个旧表断言失败、3 忽略；将断言改为检查统计库确实没有详情表后，`cargo test --manifest-path backend/Cargo.toml storage:: -- --test-threads=1` 的 72 项全部通过，覆盖真实 SQLite 重开、旧库拒绝、锁/空间故障、时间边界、日分片、保留与关闭。没有执行个人数据迁移或删除。

| 表 | 当前字段 | 类型与单位 |
| --- | --- | --- |
| `storage_meta` | `created_at_utc_millis`、`migrated_at_utc_millis` | `INTEGER`，Unix UTC 毫秒，非负 `i64` |
| `stats_batch_ledger` | `committed_at_utc_millis` | `INTEGER`，Unix UTC 毫秒，非负 `i64` |
| 日分片 `resolve_log` | `event_time_utc_millis` | `INTEGER`，Unix UTC 毫秒，非负 `i64`；生产只写日分片 |
| `stats_daily_total` / `stats_daily_dimension` | `day_utc` | `INTEGER`，epoch 起算的 UTC 自然日编号，语义不变 |
| 日分片 `detail_meta` | `day_utc`、`created_at_utc_millis` | 文件归属的 epoch UTC 日和 layout 创建时间 |
| 日分片 `resolve_log` | `duration_millis`、`dns_core_duration_micros` | `INTEGER` 耗时，分别为毫秒/微秒；只保存实际测得的主链耗时 |

新写入由 `system_time_utc_millis` 转为 `i64`，亚毫秒截断、epoch 前归零，溢出显式错误。时间列具有 integer 类型与非负约束；旧字符串时间转换、详情配额 writer、`ResolveBatch` 单库操作与兼容 DTO 已删除。

分片 writer 用整数毫秒计算 UTC 日；文件内 trigger 再校验 `event_time_utc_millis / 86400000 == detail_meta.day_utc`。生产 v2 只接受详情 `enable`，批写不执行历史 `COUNT`、按年龄/条数 `DELETE` 或 `VACUUM`。BC-10 的 `RetentionCoordinator` 按配置 R/G/T 冻结详情主文件+WAL 大小、在 stats 事务内发布单调共同水位、清理旧统计与确认 replay floor 以前的 ledger，并登记待物理回收详情日；stats pending 和迟到详情均受同一水位约束。BC-11 的唯一 `RetentionScheduler` 已由 `StorageRuntime` 正式持有：每分钟用 Jiff 重读服务器时区，按本地 01:00 单日运行，失败五分钟重试，启动核对补跑，shutdown 先停止该 owner。manifest 回收等待分片 lease、checkpoint/关闭后删除确切主文件和 sidecar，失败持久化 attempts/安全错误码；缓存路径是 protected file，不参与采样或删除。BC-09 storage 读口已按日 lease、分页前 filter、稳定 ID 和双向 keyset cursor 查询，并在事务 commit 后发布独立序列通知；正式 v2 HTTP 与 WS 都消费该提交读口。

## Cache persistence

[`snapshot.rs`](../../../backend/src/cache/snapshot.rs) 实现独立 `FDCS` 完整快照格式。写入从生产 [`MokaCacheStore`](../../../backend/src/cache/moka.rs) 的弱一致视图按批次上限取得可见记录，批外编码并直接顺序写入同目录临时文件；不复制完整缓存或维护第二份 entry 集合。文件头记录独立版本、生成 UTC 毫秒、记录数、body 长度和覆盖 metadata/body 的 SHA-256，正式替换前 `sync_all`；Windows 使用 `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`，失败清理本轮临时文件并保留上一份快照。

`open_cache_snapshot` 在返回 reader 前先以调用方文件字节预算和 deadline 验证完整长度/摘要，随后 `CacheSnapshotReader` 分批解码；逐条复用现有 key/entry codec，按绝对 expiry/stale-until 扣除停机时间，隔离过期、损坏和不兼容记录。同一快照使用有界 SHA-256 key 集合去重，记录数上限为 100000、单条上限为 2 MiB；这些是内部恢复保护，不是磁盘配额或 Moka/RSS 一比一承诺。

[`CacheSnapshotOwner`](../../../backend/src/cache/snapshot_owner.rs) 是唯一进程级持有者。正式 app 在 Policy core 完成 prepare 后、listener bind 前把 `FDCS` 分批恢复到该 core 的 Moka；缺失、损坏、不兼容、超时或内存预算不足分别形成冷启/部分恢复状态，不阻止启动。恢复完成后 owner 启动一个周期 worker；内存 commit 不再产生逐条磁盘队列，Moka 仍是运行权威。

BC-26 后生产 loader 直接消费 v2 `dns.cache.persistence.enabled/path/snapshot_interval`，快照启用与全局内存池开关相互独立。旧 `persistence.max_size_bytes` 不再属于生产 schema；旧 SQLite cache adapter 已删除。

[`RuntimeCoordinator`](../../../backend/src/runtime/coordinator.rs) 只登记一个 owner，并核对它与活动 revision/Moka source 一致。reload 在候选发布前校验新路径，Runtime CAS 成功后同步递增 generation 并切换 source；不从磁盘恢复候选，也不让旧写任务覆盖新代。发布前再次检查路径链接/文件身份及受保护文件 alias。shutdown 先排空历史和当前 [`LateCacheFinalizer`](../../../backend/src/cache/service.rs)，再在同一总 deadline 内 best-effort 写当前 Moka 的最终快照；Cache health 分别汇总 finalizer 与 snapshot gap，不记录 key、response、路径或底层原始错误。

旧 CachePersistenceRuntime、SQLite/FDCP adapter、逐条增量队列及其专用 port 已删除。新快照需要的 canonical record 编解码保持原实现并移入 [`codec.rs`](../../../backend/src/cache/codec.rs)，由 FDCS 文件协议复用；确定性 [`MemoryCacheStore`](../../../backend/src/cache/memory.rs) 仍服务内存契约测试。finalizer 只负责有界内存提交任务，周期/最终持久化由独立快照 owner 完成。

2026-09-09 / `785811b` 加 BC-27 工作树：完整串行 Cargo 测试 789 项通过、3 项按原规则忽略。FDCS 重启恢复、损坏/预算/TTL、owner generation、finalizer 和分片/保留继续通过；删除的是旧持久化契约专用测试。相邻停机健康测试使用词法作用域释放 MutexGuard 后才 await，消除原 `await_holding_lock` 告警。该回归不代替 release 2ms 或约 10 客户端验收。

Windows `_fluxdns/p2-cache-tests/`、`_fluxdns/p2-cache-owner-tests/` 和 `_fluxdns/p2-cache-owner-policy-tests/` 真实文件测试覆盖流式往返、停机 TTL、损坏/未知版本/文件预算、失败保留旧文件、周期跳过未变化代、预算缩小后的部分预热、reload/clear 代际仲裁与清理后不复活、路径 hard-link/alias、超时 shutdown，以及两个真实 `PolicyDnsCore` 之间的 `FDCS` 重启命中。后者直接核对文件头且确认没有 SQLite `-wal`/`-shm` sidecar；未执行真实权限/磁盘满、Unix 或个人配置启动。

BC-07 交付验证在 Windows、Rust/Cargo 1.98.0 执行：全量 `cargo test --locked -- --test-threads=4` 为 807 passed、0 failed、3 ignored；另以 `service::tests::`、`app::tests::`、`runtime::coordinator::tests::` 和跨 Policy core 重启用例定向核对接线。三个 ignored 仍是手动性能与 1024-session 专项。本轮未运行 Linux、真实磁盘故障、完整 v2 冷启/重启、浏览器或核心 2ms 性能验收。

## Observability

2026-12-25 增量核对（日志滚动与指标分离）：主服务日志（`logs.path`，承接 `kind=log` 与去重后的 `kind=health` 状态变化）与同目录独立指标日志（`metrics.log`，承接 `kind=metric`）统一使用 [`observability/rotation.rs`](../../../backend/src/observability/rotation.rs) 的 `DailyRotatingFile` 按展示时区自然日写前原子归档（`<stem>.YYYY-MM-DD[.n][.<ext>]`），并支持可选 `logs.retention_days`（`1..=3650`）热更新与过期归档自动清理。`telemetry_flush_task` 仍每 5 秒刷出日志与健康状态变化，周期指标快照改为每 60 秒仅落盘发生变化或首次采集的 series（shutdown 仍刷出完整最终快照），连续重复的 `healthy` 心跳不再刷盘；`TypedTracingLayer` 补齐 `operation` 与 `error_class` 安全诊断字段。

[`observability.rs`](../../../backend/src/observability.rs) 的 `TelemetryWriter`、`StructuredTelemetryOutput` 和 health registry 使用低基数、有界内存与安全 typed event；Application 在配置校验后切换正式日志目标和过滤器。P1 日志 owner 接线后，正式 app 始终创建 writer；`logs.enable` 只影响日志接纳及文件输出，不关闭指标和 health，见[日志热切换](#p1-日志热切换2026-09-07)。

2026-11-07 增量核对（`1c98be1` 加本次工作树，仅日志时间输出）：`StructuredTelemetryOutput` 的 log、原始 metric、聚合快照和 health 共用 `format_log_time`，将可读 `time` 写在 JSON 行首；聚合快照不再交由顶层 `serde_json::Value` 按键排序。`LogTimer` 使 bootstrap 文本日志使用同一格式。格式化复用既有 Jiff，在输出阶段按服务器时区转换，时区不可用退回 UTC；log 保留事件发生时间，超出时间库范围返回安全 `PortError`，不伪造 epoch。字段顺序、时间口径及旧 `occurred_at_ms` 的迁移边界见 [Observability 日志格式](../../architecture/backend/modules/observability.md#3-日志格式)，不改变数据库/API 时间、指标聚合、输出 fallback 或停机流程。

本轮 Windows 验证：`cargo test --manifest-path backend/Cargo.toml --locked observability:: -- --test-threads=4` 的 30 项通过，覆盖三类 JSON 及聚合快照时间在首字段、JSON 转义、毫秒截断、UTC/东八区、epoch 前时间、DST 重复小时、超范围错误、真实文件追加和 stderr fallback；`cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings` 通过。测试临时文件限定在 `_fluxdns/test-temp/`；本轮未执行后端全量、Linux/OpenWrt 实机或线上部署验收。

2026-11-11 展示时区补充核对（基线 `2f41904` 加工作树）：日志格式化改为读取启动时冻结的 [`display_timezone`](../../../backend/src/observability/timezone.rs)，与 Management 元数据共用 IANA 名称和 UTC 降级结果，不再逐条调用系统时区探测；修改环境或系统时区需重启。输入优先级、固定偏移/POSIX 限制及验证边界见[服务端展示时区](management.md#服务端展示时区)。这不改变上文独立 retention scheduler 的系统时区读取与调度行为。

P5 新目录 release 冷启回归发现日志文件早于其父目录创建，已统一通过 `open_log_file` 创建所需父目录并以追加模式打开。bootstrap 与热切换预开共用此入口；既有文件不截断，父路径为文件、权限或其他 I/O 失败继续返回错误。Windows 定向 Observability 25 项通过，包含缺失父目录、重开追加和非法父路径；修复后的内嵌 release 已从新目录完成启动及首次管理员初始化。

[`service.rs`](../../../backend/src/service.rs) 为启用的 writer 创建 `TelemetrySampler`，在既有 5 秒周期 flush 前采样：

- 从同一个 `ResolutionPipelineMetrics` Arc 读取 accepted，将与共享游标的差值记录为 `ResolutionEventsAccepted`；仅成功后推进游标。重复采样、reload 与最终采样不会重复累计，源倒退/溢出明确报错。
- 将采样时的事件队列长度覆盖为 `WriterQueueDepth`。无 Resolution owner 只生成这一项；正式 app 的 `logs.enable=false` 仍保留同一个 writer/sampler 和周期任务，但不创建日志文件。

`TelemetryWriter` 持有 [registry.rs](../../../backend/src/observability/registry.rs) 的有界聚合器。周期采样保留上述两个 series，dispatcher 的 `record_resolution` 另更新固定 14 项：两个请求/core latency histogram、六种 outcome 和六种 cache status 计数。聚合共享 128 series 上限，不进入日志队列、不保存原始样本或按请求值生成标签。单事件更新先检查全部溢出，再整体发布；失败和关闭后 record 增加固定 `rejected_metrics`，不递归写故障事件。

周期 flush 处理开始时的有限事件批次，再输出最新聚合快照；输出中的 Counter/histogram 是 writer 实例内累计值、Gauge 是瞬时值。histogram 输出微秒 unit、count、sum 和固定累计桶，字段/精度见 [Observability](../../architecture/backend/modules/observability.md)。失败保留内存聚合，下次允许重复输出同一累计值，消费者不能把快照直接相加。快照和事件输出不持有 registry/state 锁，正在输出的事件预留容量，失败重新入队不突破事件上限。正式 health 只有 `TelemetryHealthRecord` 一套，旧 `EventWriter`/旧事件与重复 health 模型已删除。

最终 shutdown 在 Resolution、Cache finalizer、Storage 回收后再次采样，随后关闭 writer 输入、排空事件并输出最终累计值；所有步骤使用既有总预算。主输出失败可走 stderr fallback，双输出失败在进程内更新 health，完整 flush 成功可恢复状态。同步底层 Write 无强制中断保证；resolution ingress gap、详情丢弃、cache commit outcome 和数据库 persistence gap 也仍分别计量。

请求 instrumented core 和 Resolution publisher 不新增同步聚合调用；新指标只在后台 dispatcher 消费现有完成事件，`f732cd64` 的异步观测与缓存移交保持不变。`accepted` 仅代表 ingress 成功入队，histogram 则统计已消费并被指标接受的事件，都不是所有 DNS 请求或持久化成功数。详情或日志关闭不停止请求指标；测试可独立不注入 telemetry，这不等于正式 app 的 logs 开关。TypedTracingLayer 仍不建立完整 request/group/attempt span 树，本轮也不新增独立 attempt 事件流。

### P1 日志热切换（2026-09-07）

[`LoggingOwner`](../../../backend/src/observability/logging.rs) 复用既有 bootstrap filter handle、共享输出目标和 `TelemetryWriter`。app 即使从 `logs.enable=false` 启动也安装一次 typed tracing layer，将相同 writer 注入 Management、Storage/Resolution 和 service，再通过 `attach_logging` 校验 owner 与 writer/活动 logs 配置一致。不重复安装全局 subscriber，不因日志开关重置指标、health 或采样游标。

`DnsService::reload_prepared` 在绑定/发布前预开日志输出。文件打开移到单槽 `spawn_blocking`；超时放弃等待，但 worker 直到真实退出才释放槽位，不积压阻塞任务。仅变更 level 且 enable/path 不变时复用当前文件句柄；关闭日志不访问目标路径。预开可能创建空文件，不代表运行配置已应用；取消或失败不按路径删除日志文件。

发布前尝试取得 writer flush 和输出锁，Busy 时不等磁盘 flush、不执行 Runtime CAS。reload filter 失败不发布 Runtime；CAS 失败恢复旧 filter，输出目标仍是旧句柄，补偿失败使用独立 `LoggingCompensation` 返回，不能伪装为普通拒绝。CAS 成功后同步切换输出、直接 LogSink 的级别过滤及 owner 配置，再放行新服务任务；其中不再进行可失败的文件打开。关闭或收紧 level 会丢弃不再符合条件的排队日志，指标/health 保留；已接纳且仍符合新级别的排队日志允许写入新路径。

只有 service-aware 应用路径可切换日志。保留的 coordinator-only `reload_runtime_from_path` 在 prepare 前拒绝日志变化，没有挂接日志 owner 的 service 也拒绝变化；不能只更新 Runtime 的 logs 字段而不更新输出。文件 watcher 仍只提示，不因此恢复自动 reload。

Windows 定向证据：Observability 24 项通过，包含全局 subscriber 独立子进程、真实日志文件/Windows 占用失败、off/on、level/path、filter 失败和补偿失败区别；`service::` 筛选 70 项通过、3 项保持原有忽略标记，`app::` 13 项、`management::` 18 项通过。`cargo check`、全部测试目标 `--all-targets --no-run`、fmt 和文档检查通过；未改 schema、前端或依赖，本批未重跑前端验证。真实 UDP/SQLite service 联合测试通过连续五次日志切换和坏路径拒绝，DNS 持续查询，writer、sampler 和 Resolution metrics Source Arc 保持相同。测试目录为 `_fluxdns/p1-logging-tests/`、`_fluxdns/p1-logging-dns-tests/`；既有临时文件测试运行时将 TEMP/TMP 限定到 `_fluxdns/test-temp/`。

2026-09-08，v2 ConfigMutationOwner 已把组合/单模块 apply、ServiceControl 回执和应用后持久化接到该日志 owner。真实 Bearer HTTP 将 logs 从关闭切为 `debug` 和新路径，Runtime revision 递增、双配置文件同步，重启后继续使用新配置；当时父目录缺失的拒绝行为已由 P5 统一建目录修复取代。P3 日志表单又在真实内嵌浏览器完成 validate/apply/operation/回显，外改 logs 与 Hosts 可一次组合采用。filter/CAS 补偿失败测试使用真实 reload handle 和故意撤销的测试 subscriber，不能视为生产 subscriber 曾失效。日志目标与其他受保护文件的完整物理 alias 防护、OS 文件调用强制中断、Unix、日志轮转、磁盘满和性能仍未验证。

## 能力与证据

| 能力 | 代码实现 | 正式入口接线 | 验证证据 | 已知限制 |
| --- | --- | --- | --- | --- |
| remote/file 刷新 | 条件 fetch、manifest v2、epoch/CAS、scheduler | async prepare + service resource task | loopback 200/304 与真实条件头；重复 304、坏 pair/响应、旧 manifest、换代及同预算重试 | 未执行真实远程/代理组合 |
| dat selector 按需加载 | `collect_rule_set_selectors`、`DatSelection`、`RuleIndex::parse_dat_with_limits` | loader/remote 恢复与抓取、file/remote 刷新 worker | 2026-11-08 Windows `cargo test` 全量通过，含选择性索引、计数口径、未引用只校验结构、缺失 selector 诊断、引用变化判定为资源变化；本机 release 加载 Loyalsoldier `geosite.dat` 的内存对比见[配置参考](../configuration.md#14-rule_set) | 未在 Linux/glibc 部署环境复测内存 |
| remote 刷新单次解析 | `read_verified_pair`、`parse_rule_content` | `fetch_remote_rule_set`（prepare 恢复失败后的抓取与 remote 刷新 worker） | 2026-11-08 Windows `cargo test` 全量通过；测试线程内计数确认 304 与 200 各解析 1 次，304 后缺少 selector 只发 1 次请求并返回解析错误 | 未对真实远端或代理复测 |
| stats/detail | 统计 schema v9 + v2 layout marker、详情分片 layout v1、registry/lease、稳定 ID、跨日 cursor、commit stream、共同水位/manifest/run state、StorageRuntime、ResolutionRuntime | app 从 v2 配置打开独立统计库/records_path 并恢复水位；唯一 01:00 retention owner 消费配置 R/G/T | 真实布局初始化/重开/旧库拒绝、R/G/T、水位、调度与回收回归 | HTTP/WS 待 BC-13/25；未验证 Linux、真实权限/磁盘满 |
| cache 二进制快照 owner | `FDCS` header/SHA-256、Moka 分批导出/恢复、周期 worker、generation | app 从 v2 enabled/path/interval 启动恢复 + coordinator reload + service shutdown | Windows 真实文件、跨 Policy core 重启、周期/预算/损坏/alias/代际/超时定向测试 | 未验证真实权限/磁盘满或 Unix |
| telemetry lifecycle / 聚合 | histogram、typed writer、registry、sampler | dispatcher + app/service 周期及最终 flush | 固定桶/标签、溢出原子性、拥塞下聚合、关闭详情、输出重试、reload 与最终快照 | 没有 exporter/逐 attempt 流；长期负载与全部输出故障未验收 |

## 本次验证

本节保留时间整数迁移批次的既有结果。后续契约验证工作树的入口、证据类别和运行结果见[契约验证运行入口](#契约验证运行入口)，不要把两个工作树的计数或性能样本拼接为同一轮。

2026-09-08 P2 BC-08 验证在 Windows x86_64 使用 Rust/Cargo 1.98.0，真实 SQLite 文件位于仓库忽略的 `_fluxdns/p2-detail-shard-tests/` 或既有独立临时 `work.path`，用例结束仅清理各自唯一目录。`cargo test --manifest-path backend/Cargo.toml --locked storage:: -- --nocapture` 运行 75 项通过；完整 `cargo test --manifest-path backend/Cargo.toml --locked` 为 815 passed、0 failed、3 ignored，`--all-targets --no-run` 通过。覆盖两个 UTC 日和迟到记录、layout metadata/trigger、只读 lease 不建库、最多一个连接的受控场景、退役与关闭等待、外部 SQLite/硬链接拒绝，以及生产主库不新增详情和 v1 `max_records=3` 时 300 条分片记录全部提交。该结果不包含 Linux、真实权限/磁盘满、跨日 cursor 或保留删除。

同日 P2 BC-09 使用真实 `_fluxdns/p2-detail-query-tests/` SQLite 分片验证 7 个新增用例，连同 `detail_shards` 定向 15 项通过；完整 Cargo suite 为 822 passed、0 failed、3 ignored。覆盖跨日/同毫秒稳定次序、前后 cursor 不重不漏、分页前复合过滤、duration 全局归并、稳定 ID 重启一致、cursor filter/direction/process/watermark/完整性失效、按 ID 定位、空读不建库、deadline，以及 commit 前无通知、commit 后递增和失败事务不通知。共同水位持久化/回收、Bearer HTTP、WS replay、Linux、真实权限/磁盘满、浏览器和性能未在本项验证。

同日 P2 BC-10 使用真实 `_fluxdns/p2-retention-tests/` stats SQLite 与详情分片新增 4 项 retention 用例，并增加 1 项正式 `StorageRuntime` 重启回归；storage 定向 87 项通过，完整 Cargo suite 为 827 passed、0 failed、3 ignored，全部测试目标编译通过。覆盖 R/G/T 的 R=1/3/7/30、G=0、`S<T`/`S=T`/`S>T`、截止日等号、范围/大小溢出，主文件+WAL 口径，lease 排空，事务失败不提前发布，水位单调不回退，stats pending 重放、迟到详情丢弃、manifest/ledger replay floor、schema v1-v7 前向失败恢复和生产 owner 重启恢复。尚未验证 01:00/时区/DST、物理删除与重试（BC-11）、Linux、真实权限/磁盘满、完整 v2 冷启或浏览器/性能。

同日 P2 BC-11 增加 3 项 retention 调度/回收测试并扩展生产 owner 与 migration 回归；7 项 retention 定向、91 项 storage 定向均通过，完整 Cargo suite 为 830 passed、0 failed、3 ignored，全部测试目标编译通过。受控墙钟覆盖 01:00 前后、跳过/重复小时、回拨、时区日期变化、retry gate 和跨重启单日一次；真实 stats SQLite 加 3 个详情日覆盖逻辑水位后 checkpoint/delete、注入删除失败记录 failed/attempts、重试 reclaimed、状态范围/时间，以及独立 cache 文件字节不变。Clippy 未新增告警，`-D warnings` 仍被 BC-11 前已有的 6 项 lint 阻断。未验证 Linux 实机、真实权限/磁盘满、发布二进制跨 DST 的长时间运行、完整 v2 冷启/重启、Bearer HTTP/WS、浏览器或约 10 客户端及 core 2ms 性能。

2026-09-05 在 Windows x86_64 使用项目 mise 管理的 Rust/Cargo 1.98.0；命令从仓库根执行，`CARGO_HOME=backend/.cargo-home`、构建物在 `backend/target`。测试使用代码内嵌配置，临时 `work.path`、数据库与证书由测试夹具在 `_fluxdns/test-temp` 下产生，端口为动态 loopback，不使用个人配置或远程服务。

完整测试命令为 `cargo test --manifest-path backend/Cargo.toml --locked --quiet -- --test-threads=4`，运行前将 TEMP/TMP 指向 `_fluxdns/test-temp`；结果为 642 通过、0 失败、2 个手动 profile 默认忽略。缓存/Storage/资源夹具也使用 `_fluxdns/tests/`。本次新增时间转换边界、v5→v6 数据/ledger/自增序列保留与重开、删空后的高水位、四类异常时间回滚、新值 INTEGER 约束、数字排序/范围/清理和时间索引用例；v1 升级和实际 writer 类型读取同样回归通过。前次获批契约的异步主链、late-result、bootstrap、资源条件请求、指标与 panic 安全测试继续通过。

交付静态检查 `cargo check --manifest-path backend/Cargo.toml --locked`、`cargo fmt --manifest-path backend/Cargo.toml -- --check`、`pwsh -File .agents/skills/project-doc-maintenance/scripts/check-docs.ps1` 与 `git diff --check` 均通过；文档检查覆盖 42 份 Markdown、522 处链接与引用，不验证外链网络或产品语义。

本机性能对比入口为 `cargo test --manifest-path backend/Cargo.toml --locked service::tests::benchmark_udp_telemetry_sampling_profile -- --ignored --nocapture`。它使用 debug 构建、4 个 runtime worker、单 UDP client，每秒一批 1,000 次 hosts 查询，至少覆盖两个 5 秒采样周期；保留真实 Resolution/SQLite 后台任务，JSON 输出写 sink，不测磁盘日志吞吐。延迟只统计实际请求，不含批次间等待，输出的 sequential_qps 不能视为整段负载吞吐。

下列手动 profile 是本次时间迁移前、已提交 `43671f1` 的单轮样本；本轮未重跑两个手动 profile，不从旧样本推断 v6 迁移成本、发布性能提升或稳定回归百分比：

| 模式 | 计时样本 | 平均 / p50 / p95 / p99（ms） | 最终资源状态 |
| --- | --- | --- | --- |
| 关闭 telemetry | 12,000 | 0.143020 / 0.126200 / 0.255300 / 0.322900 | source accepted 12,100（含预热），0 series，无 telemetry 任务 |
| 开启 telemetry | 12,000 | 0.153684 / 0.133200 / 0.255100 / 0.331400 | 同样 accepted 12,100，16 series，最终队列 0，输出 77 项，rejected_metrics 0 |

本次不修改 Storage 积压预算，不把短时 profile 外推为稳定压力通过；积压保护与长期恢复的证据边界见[验证范围与收口](#验证范围与收口)。真实远程、真实磁盘满/权限/介质故障、Unix 信号、发布硬件 SLO 和长期 RSS/CPU 压测均未执行；SQLite 写锁和 trigger 故障只证明已列出的本地分支。

## 契约验证运行入口

### Windows WebUI 主链路验收

`pwsh -File script/test-backend-contracts.ps1 -Suite WebUI` 复用下述记录器，以 `--release --locked` 单独执行 `service::tests::acceptance_p5_warm_core_with_background_work`。该手动用例在普通 Cargo suite 中忽略，显式执行时拒绝 debug/非 Windows 环境；不使用旧 UDP 往返 profile 的客户端计时。

夹具使用正式 v2 loader、Policy core、10 个 `127.0.0.1..10` UDP 客户端及客户端 IP 索引、真实详情/统计 SQLite、Resolution dispatcher、Telemetry 采样和 FDCS owner。每个客户端预热后发出 100 次查询，间隔 50ms；同时执行 1 秒快照周期、受管旧日空分片的真实逻辑退役/物理回收以及 Runtime revision 1→2 的热更新。最后通过正式分片查询口回读全部 1000 条，核对稳定 ID 无重复、每个客户端恰好 100 条、ingress 无丢弃和后台完成事实。

耗时复用 `EventPublishingDnsCore::resolve` 对 `resolve_with_completion` 的生产测点，包含该边界内 Policy、cache 和内部观测，排除客户端 socket I/O、边界外 codec 和完成事件发布。报告全部请求数/命中率，以及命中样本的 P50/P95/P99/max 和每一条 `>2000μs`；任何超出均使测试失败。热更新建立新 core 后允许冷 miss，不能删去这些请求再宣称 100% 命中。

2026-09-09 Windows、Rust 1.98.0 首轮有效 release 结果：1000 请求、990 次命中（99%），P50/P95/P99 为 5/37/44μs，max 56μs，超过 2ms 为 0；1 个真实分片已回收，快照在请求窗口内成功写入，Runtime revision=2，完整用例 10.15 秒。脚本证据位于 `_fluxdns/contract-validation/20260909T034945513Z-56004/`，逐样本超限列表及统计位于其 stdout 和 `_fluxdns/test-temp/fluxdns-p5-core-acceptance-81840-1/core-report.json`。此前夹具缺少必需策略规则的首次执行在发出流量前失败，已修正；不算有效性能样本。该结果只证明当前 Windows 短时低并发场景，不外推其他硬件、Linux、远程链路、真实磁盘满或长期压测。

[`script/test-backend-contracts.ps1`](../../../script/test-backend-contracts.ps1) 是显式本机验证与证据收集入口，不安装工具、不改变用户配置，不运行真实磁盘故障、远程请求、Unix 信号或长期性能实验。从仓库根目录执行：

```powershell
pwsh -File script/test-backend-contracts.ps1 -Suite Local -Repeat 3
pwsh -File script/test-backend-contracts.ps1 -Suite Connections -Repeat 3
```

`Local` 先执行 fmt/check，再重复 `contract_v` 定向用例，最后执行默认全量回归；`Connections` 只显式选择 V6-C01。两种入口不能互相替代，默认全量测试仍忽略容量实验与两个手动 profile。`-Repeat` 为 1–20 次，`-TimeoutSeconds` 为每个子命令 watchdog（默认 300 秒）；测试内部保留各自业务 deadline 和更短 watchdog。

输出统一写入 `_fluxdns/contract-validation/<UTC-run-id>/`：每条命令有 stdout/stderr，`report.json` 保存模式、命令、实际可执行文件、Rust/Cargo、OS、源码 HEAD、含未提交源码的前后指纹、lockfile hash、elapsed、退出码及 watchdog kill。测试 TEMP/TMP/TMPDIR 固定到 `_fluxdns/test-temp`。非零退出、watchdog kill、空测试筛选或运行期间源码变化均失败，不生成虚假通过记录；中间失败日志保留。连接、task 与数据库清理由用例断言，原始数据库夹具允许留在忽略目录，不声称脚本已逐个删除文件。

### Storage 用例

| 用例 | 前置与故障点 | 断言与边界 |
| --- | --- | --- |
| v2 布局 | `sqlite::tests::v2_layout_initializes_reopens_and_rejects_legacy_database` | 新库直接初始化、当前 v2 重开、旧库拒绝且不创建单库详情表 |
| v2 部分文件 | `unmarked_partial_layout_is_rejected_without_initialization` | 未标记的非空/部分 schema 拒绝，不当成新目录初始化或补造数据 |
| V4-M03 | `contract_v4_newer_schema_is_rejected_without_mutation` | 比当前 schema 更新的文件被拒，schema SQL 与版本保持原样；不自动降级 |
| V4-S01 / V9-S-local | `contract_v4_midnight_late_events_and_repeated_sqlite_recovery`；真实 SQLite，固定 DDL 连接执行三轮 trigger 失败/解除/重试，独立观察连接保留旧 schema | `day_utc` 从午夜两侧事件时间计算日桶；乱序与 late event 分属两个 epoch，失败不写 ledger，恢复后无重复总数，pending/gap 清除，重开及 integrity check 通过。trigger 不等价 disk-full 或介质 I/O 故障 |
| V4-S02 | `stats::tests::contract_v4_pending_event_limit_preserves_active_epoch`；内存 backend 拒绝提交 | 分别达到 65,535/65,536 pending events，再产生两条 active event，保护错误保留 pending 与 active；batch 数上限继续复用原 64-batch 用例 |
| V4-S03 | `storage::service::tests::contract_v4_sql_stages_share_shutdown_budget_and_reclaim_owner`；正式 StorageRuntime、真实日分片 SQLite，SQL 前/已 INSERT 未提交/已提交待回收 × 放行/截止超时 | 当前详情事务先回收，owner 尚未进入统计提交；正常释放后 stats/detail 均完成，超时报告失败且不延长预算。未提交详情回滚、已提交详情保留，pending 统计可在显式新预算下幂等恢复；主库无详情新行、channel/句柄/lease 回收及 integrity check 均断言 |
| P2-S08 | `detail_shards::tests` 与 `storage_runtime_separates_stats_and_writes_all_details_to_day_shards`；真实 UTC 日文件、迟到/错误日、缺失读取、外部库、连接和退役交错 | 文件名和 metadata 日一致，错误日由 trigger 回滚；只读不创建、连接受全局上限、shutdown 等待 lease；全部详情进入分片，主库没有详情表 |
| P2-S09 | `detail_query::tests`；真实双日 SQLite、同毫秒记录、前后 cursor、复合 filter、重启和 commit gate | 稳定 ID 跨重启不变；keyset 分页不重不漏且 filter 先于 limit；cursor 绑定上下文/进程/水位；事务 commit 前不通知，失败不推进提交序列；空读不建库 |
| V4-S04 | `stats::tests::contract_v4_concurrent_flush_wait_preserves_deadline_and_active_epoch`；显式持有上一轮 flush 的串行锁 | 新调用的 20ms 预算耗尽即返回 Timeout，未提前交换 active epoch；放锁后可且仅可提交一次 |

旧升级矩阵与单库配额 adapter 测试已删除；当前字段/INTEGER 约束、时间排序/索引、主库 operation lock/pool wait 和幂等 ledger 由现有真实 adapter 用例覆盖。分片满批/尾批和 stats-first shutdown 由 P2-S08/V4-S03 覆盖。V4-S03 的暂停点仅在 `cfg(test)` 的单个分片 store 实例启用，分别位于真实 SQL 前、commit 前和 commit 后；不把同步点或 Tokio future 取消描述为可强制抢占 SQLite 系统调用。

V4-S01 在 [`sqlite.rs`](../../../backend/src/storage/sqlite.rs) 中固定一条连接执行全部 `CREATE TRIGGER` / `DROP TRIGGER`，不再让连接池在 DDL 之间选择可能持有旧 schema 的连接。另一条观察连接在每轮触发器存在时查询 `sqlite_schema`，删除后不刷新，保留旧视图到下一轮；统计 worker 仍通过原连接池执行真实事务、回滚和幂等重试。两条测试连接都在 `shutdown` 前归还，避免关闭等待；不增加 `IF NOT EXISTS`、sleep 或容错重试，也不改变生产 pool 大小。

2026-11-07 Windows x86_64 / Rust 1.98.0，基线 `eedc312` 加本次工作树：临时负向对照让第二轮 `CREATE TRIGGER` 改用持有旧 schema 的观察连接，实际 SQLx 测试复现 `trigger reject_contract_stats already exists`；最终移除此分支并固定 DDL 连接后，`cargo test --manifest-path backend/Cargo.toml --locked --all-features storage::` 的 74 项通过，该恢复用例在 `--all-features` 下定向重复 20 次均通过，完整 `cargo test --manifest-path backend/Cargo.toml --locked --all-features` 为 856 passed、0 failed、4 ignored（既有手动性能/容量专项）。`cargo fmt --manifest-path backend/Cargo.toml -- --check`、`cargo clippy --manifest-path backend/Cargo.toml --locked --all-targets --all-features -- -D warnings` 及作为内嵌资源前置的 `pnpm --dir frontend run build` 均通过；测试运行时文件限于 `_fluxdns/`。本轮没有修改生产逻辑或 workflow，未复跑 Ubuntu Actions、Linux/OpenWrt 或忽略的专项。

V4-S04 在修复前等待至 200ms watchdog，而没有在 20ms 调用预算内结束。[`StatsPersistenceWorker::flush`](../../../backend/src/storage/stats.rs) 现对 `flush_lock` 的排队使用原 deadline，超时返回 `Timeout / stats_persistence.flush_lock`；拿锁后的 epoch、pending、ledger 与提交顺序保持不变，没有增加重试、持久化主链或内存上限。

### 环境与结果边界

2026-09-05 的实施环境为 Windows x86_64，mise 解析 Rust 1.98.0，当时 HEAD 为 `f65fb3f8bd68e1a40ca041d9a380859b44a3da0c`，验证包含该批未提交工作树；最终源码指纹和实际命令以本地报告为准。使用合成配置、动态 loopback 与本地 SQLite，不读取个人配置、凭据、共享数据库或任意公网端点。

2026-09-05（UTC）的 Local runner 实际结果：27 项新增默认测试重复 3 次均通过；完整回归 **669 通过、0 失败、3 忽略**（两个既有手动 profile 和新 V6-C01）。`cargo fmt --check` 与 `cargo check --locked` 同轮通过。Connections 模式另行重复 3 次通过，两个协议每轮均记录 accepted 1,023/1,024、超额等待 1、恢复 1、停机请求数 0 和端口重绑成功；这是独立重复运行，不是连续长期容量结论。

本轮原始输出位于 `_fluxdns/contract-validation/20260905T161832928Z-43588/`（Local）及 `20260905T162144439Z-28988/`（Connections）。两个报告的源码前后 SHA-256 指纹均为 `5C3A2860385D2541F66B2C1EFE77CAC08C46F31039BC45235D835CA8A6E5F838`；源码未在两组验证间变化。修复前的复现错误与最小修复分别记录于本节和[生命周期](lifecycle.md#契约验证补充)，不拼接不同源码状态宣称最终通过。

### 验证范围与收口

2026-09-06 经用户确认，结束后端契约验证专项的剩余测试工具开发与环境验收，移除活动计划及索引，不归档、不保留跳转副本。尚未实施的故障/远程/Unix 专用编排、联合恢复对账、OS 资源采样和长期性能对照不再作为本专项的活动待办；它们仍是未实现或未验收范围，不能标为完成或通过。今后需要重新开展时，按新的目标和授权另行确定范围，不因本次收口自动执行。

已实现的生产修复、现有测试和 `contract-load` 工具保留，入口与实际证据继续由本页、[DNS 管线](dns-pipeline.md#契约验证补充)及[生命周期](lifecycle.md#契约验证补充)维护。配置语义、异步响应主链、owner/失败升级策略、共享 deadline 与资源预算不变；body 断流维持现有 `Internal`/不可重试行为，具体限制见[Adapter 支持矩阵](dns-pipeline.md#adapter-支持矩阵)，不再保留分类调整待办。

下表集中记录未验收边界。“尚未指定/核验环境”不代表断言用户没有环境；结束专项也不等于取得目标环境证据。本次未安装代理、驱动或工具，后续任何实际实验仍遵守[环境规范](../../rules/environment-usage.md)和[本地测试规范](../../rules/local-testing.md)中的工具、授权及本地数据边界。

| 未验收范围 | 当前证据不能证明什么 | 实现与证据入口 |
| --- | --- | --- |
| 网络分支 | 已 poll read/握手取消不证明 OS connect 挂起取消或跨 OS 终态；截断 body 的 Internal/不可重试按现状保留 | [Adapter 支持矩阵](dns-pipeline.md#adapter-支持矩阵) |
| 真实介质故障 | SQLite trigger/锁不证明 disk-full、权限拒绝或介质 I/O 失败；没有各故障类型的显式驱动和获准介质记录 | [Storage 用例](#storage-用例)、[Cache persistence](#cache-persistence) |
| 连接与代理 | 已补连续重连/reload/rebind 与慢 body/畸形连接；不证明 OS 句柄趋势、TLS 混合容量、external TLS 终止链或真实出站 SOCKS | [真实会话边界](dns-pipeline.md#真实会话边界) |
| 远程资源 | loopback 条件请求不证明真实远程端点的 validator、pair/代际与刷新/reload 交错；没有可控目标和专用编排驱动 | [资源准备与刷新](#资源准备与刷新) |
| Unix 信号 | Windows/内部取消不能证明真实 PID 的首/第二信号、预算耗尽退出和端口/数据库终态；没有真实信号编排驱动 | [Shutdown 与错误](lifecycle.md#shutdown-与错误) |
| 持续积压恢复 | 已有多阶段/多周期流量入口；三个 trigger 周期或流量阶段切换不证明真实故障下的长期容量保护与 Cache/连接/owner 联合恢复 | [Storage 用例](#storage-用例)、[跨平台负载驱动](#跨平台负载驱动) |
| 长期负载 | 已有跨平台 Rust 发送与有界报告入口；短时 smoke 不证明 release SLO 或 RSS/句柄长期稳定，对照编排、资源采样和阈值未冻结 | [跨平台负载驱动](#跨平台负载驱动)、[本次开发验证](#本次开发验证) |

### 跨平台负载驱动

[`contract-load`](../../../backend/examples/contract-load/main.rs) 是独立 Cargo example，可直接编译为 Windows、Linux、macOS 等目标支持的可执行文件。它只使用现有 Tokio、Reqwest/Rustls、Hickory、Serde 和 SHA-256 依赖，不改变主程序 CLI、生产 YAML、发布 workflow 或默认二进制集合；运行编译后的文件不要求安装 Rust 或 PowerShell。没有新增 OS 专属调用，实际编译平台仍以本次记录为准。

从仓库根目录构建；跨目标构建须事先具备对应 target/linker，不自动安装：

```powershell
cargo build --manifest-path backend/Cargo.toml --locked --release --example contract-load
cargo build --manifest-path backend/Cargo.toml --locked --release --example contract-load --target <target-triple>
```

本机产物为 `backend/target/release/examples/contract-load[.exe]`；显式 target 的产物多一层 `<target-triple>/`。命令为 `contract-load CONFIG.json [REPORT_ROOT]`，报告根目录默认 `_fluxdns/contract-validation/`。每次创建独立目录，已有文件不覆盖，不自动启动/终止服务、修改配置、施加故障或触发 reload。

合成 [service.yaml](../../../backend/examples/contract-load/service.yaml) 和 [smoke.json](../../../backend/examples/contract-load/smoke.json) 使用 loopback 端口 15353/18080、合成 hosts 和根目录 `_fluxdns/contract-load-service/`；它们不是个人配置或服务默认配置。先核对端口空闲，在单独终端启动合成服务，再显式运行驱动；结束后关闭本次服务：

```powershell
cargo run --manifest-path backend/Cargo.toml --locked --bin fluxdns -- run --config backend/examples/contract-load/service.yaml
cargo run --manifest-path backend/Cargo.toml --locked --example contract-load -- backend/examples/contract-load/smoke.json
```

配置由 [`config.rs`](../../../backend/examples/contract-load/config.rs) 严格反序列化，未知字段/缺失参数拒绝，未提供隐式长时负载。自定义配置和原始结果保持在 `_fluxdns/`：

| 字段 | 行为与边界 |
| --- | --- |
| `targets` | 1–16 个不重复 ASCII `alias`，协议为 `udp`、`tcp`、`doh-get`、`doh-post`；UDP/TCP 要求显式 IP:port，DoH 要求 HTTP/HTTPS URL，不支持 userinfo、预置 query、fragment |
| `queries` | 1–4,096 条固定 `name`、`record_type`、`expected_rcode`、`min_answers`；轮流跨 target/query 组合，不记录原始域名/地址 |
| `phases` / `cycles` | phase 显式给 `alias`、`duration_ms`、`qps`；1–64 个阶段重复 1–100 轮，总发送时长最多 24 小时，QPS 是所有 target 的总量 |
| `concurrency` / `reuse_connections` | 并发与 target 数乘积最多 4,096；TCP/UDP 在 worker 内按 target 复用，DoH 复用有界空闲池；关闭复用时每次使用新连接 |
| `timeout_ms` | 1–60,000ms；拨号、TLS、写入、读取共用同一次 timeout，错误/超时后的 TCP/UDP session 丢弃，无额外重试 |
| `sample_interval_ms` | 100–60,000ms，输出累计完成数、错误、在途数、漏发数和成功延迟；桶/汇总内存有界，不保存逐请求样本 |
| `max_errors` / `max_scheduler_lag_ms` | 失败数超过上限停止新增请求；发送调度滞后超过显式 1–60,000ms 上限也停止；已有请求只等待原预算回收 |
| `seed` | 固定 query 起点和 DNS ID 序列，不代表随机工作负载 |

发送采用 open-loop 定时，不追赶历史 tick。过期 tick 计入 `skipped_schedule`，无空闲 worker 计入 `skipped_capacity`；不能把发送侧过载隐藏为较低的目标 QPS。阶段切换不重置在途请求预算，配置的协议比例为 target 等频轮转，负答案须在查询中显式给定期望 RCODE。

[`exchange.rs`](../../../backend/examples/contract-load/exchange.rs) 使用真实 UDP/TCP/HTTP I/O 和 Hickory wire 校验。DoH 禁用系统代理和重定向，保持 TLS 身份校验，使用 HTTP/1.x；响应要求 HTTP 200、正确 media type、最多 65,535 字节。所有协议检查 QR、opcode、ID、question、RCODE、最低答案数、完整 wire，拒绝 TC 截断，不自动发 TCP fallback。只校验这些字段，不证明答案地址逐项正确或缓存/Storage 已对账。

[`report.rs`](../../../backend/examples/contract-load/report.rs) 输出 `samples.jsonl` 和最终 `report.json`，保留 OS/架构、debug 标记、driver/编译时 Cargo.lock/配置 SHA-256、阶段、参数、分协议结果、错误类别/OS code 和清理状态；不输出目标 URL、qname、原始 wire。延迟 p50/p95/p99 只包含成功请求，是固定对数桶的微秒上界；没有成功样本时为 `null`，失败/超时另行计数。`completed_qps` 包含末尾请求回收时间，不能将其当作阶段瞬时 QPS。

Ctrl-C 停止发送并有界回收。退出码 0 表示测量完成且有成功样本、无请求失败/漏发/未归账项；1 表示失败、漏发或提前停止；2 表示配置、I/O 或驱动错误。进程被强制杀死时可能只有 JSONL，不能认为已有完整结果。所有报告固定为 `measurement_only`；CPU/RSS/句柄/磁盘趋势、目标二进制/配置指纹、故障控制、数据对账、候选/对照自动编排仍由外部场景提供，不能仅凭驱动退出 0 关闭 V9/V10。

### 本次开发验证

2026-09-06 按用户调整，仅将可本机执行的编译、轻量驱动验证与文档检查作为本次代码交付检查；不强制新增单元测试或运行全量回归。环境缺口不阻塞本次开发，但仍不称为验收通过。

已执行合成 loopback 的 UDP、TCP、DoH GET/POST 两轮稳态/增压/恢复短时测量：共 160 次请求，每协议 40 次，全部成功，错误、调度漏发、并发漏发和未归账项均为 0，驱动清理完成。原始结果位于 `_fluxdns/contract-validation/load-1788667044207-61892/`；这是 debug 驱动正确性 smoke，不是发布性能结论。合成服务只由本次验证进程创建并在结束后清理，未使用个人配置或远程目标。

最终 Windows x86_64 release binary 再次运行四协议短时检查：连接复用模式 160/160 成功，禁用复用模式 80/80 成功，无漏发/未归账项；故意不匹配的 RCODE 产生 `dns_answer`、`error_limit` 和退出码 1，空目标配置在发送前返回退出码 2。三个报告目录分别为 `_fluxdns/contract-validation/load-1788667857317-37600/`、`load-1788667863443-24896/`、`load-1788667866512-11436/`；所有已启动请求均完成回收。正常测量和预期失败分别记录，不将错误场景的非零退出码当作驱动异常。

扩展后的 Connections 入口以 `-Repeat 3 -TimeoutSeconds 180` 重复三次通过，每次包含 TCP/plain DoH 各三轮连续容量恢复、失败 reload、成功 reuse/rebind 和坏/慢连接子集。原始命令、前后源码指纹及结果位于 `_fluxdns/contract-validation/20260906T035742850Z-54984/`。初次扩展曾在第三轮等待新 session 超时；最终夹具增加 EOF/reset 终态等待，不把 request guard 归零直接作为下一轮的会话释放证据；未据此修改生产 listener。

本次实际执行的静态/构建检查：

| 检查 | 结果与范围 |
| --- | --- |
| `cargo fmt --manifest-path backend/Cargo.toml -- --check` | 通过 |
| `cargo check --manifest-path backend/Cargo.toml --locked --all-targets` | 通过，包含主程序、既有测试和新增 example 的编译检查 |
| `cargo clippy --manifest-path backend/Cargo.toml --locked --bin fluxdns --example contract-load -- -D warnings` | 通过，主程序与独立负载驱动 |
| `cargo clippy --manifest-path backend/Cargo.toml --locked --all-targets -- -D warnings` | 未通过：既有 `storage/sqlite.rs` 的 `DetailSqlTestStage`/`TestGate` 字段触发 `clippy::type_complexity`；本轮未改该文件，不顺手重构 |
| `cargo build --manifest-path backend/Cargo.toml --locked --release --bin fluxdns --example contract-load` | 通过，生成 `backend/target/release/fluxdns.exe` 和 `backend/target/release/examples/contract-load.exe` |
| 文档检查器与 `git diff --check` | 通过，未验证外链或目标环境语义 |

本机已安装的 target 只有 `x86_64-pc-windows-msvc`，本次仅实际编译该目标；未安装其他 target/linker，也未宣称 Linux/macOS 交叉编译、Unix 进程信号、真实代理/介质故障或长期性能验收通过。默认全量单元测试未重跑，没有新增单元测试框架或扩大默认测试集合；生产配置、Cargo.lock、依赖和发布矩阵未修改。
