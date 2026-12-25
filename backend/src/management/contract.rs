//! v2 HTTP/WS 公共契约；P0 不注册 handler，不持有运行态或文件写入能力。
#![allow(dead_code)] // P0 契约由测试消费；handler/owner 正式接线时移除此范围许可。

use serde::de::{self, DeserializeOwned, Deserializer};
use serde::{Deserialize, Serialize};
use std::fmt;

pub use crate::config::change::{ConfigChange, ConfigModule};
use crate::config::contract::{ClientV2, DnsV2, StatisticsV2};
use crate::config::model::{
    HostsResourceDto, ListenerDto, LogsDto, OutboundDto, RuleSetDto, StrategyDto, UpstreamDto,
};

mod memory;
pub use memory::*;

pub const API_PREFIX: &str = "/api/v2";
pub const MAX_MUTATION_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CHANGES: usize = 128;
pub const MAX_CURSOR_BYTES: usize = 2048;
pub const MAX_QUERY_BYTES: usize = 16 * 1024;
pub const MAX_QUERY_PAGE_SIZE: u16 = 100;
pub const DEFAULT_QUERY_PAGE_SIZE: u16 = 20;
pub const MAX_WS_FRAME_BYTES: usize = 128 * 1024;
pub const WS_CONNECTION_CAPACITY: usize = 32;
pub const WS_CONNECTIONS_PER_SESSION: usize = 4;
pub const WS_SUBSCRIPTIONS_PER_CONNECTION: usize = 8;
pub const WS_QUEUE_BYTES: usize = 1024 * 1024;
pub const WS_QUEUE_MESSAGES: usize = 64;
pub const WS_HEARTBEAT_SECONDS: u64 = 15;
pub const WS_IDLE_SECONDS: u64 = 45;
pub const WS_WRITE_TIMEOUT_SECONDS: u64 = 5;
pub const WS_INBOUND_MESSAGES_PER_MINUTE: usize = 64;
pub const MAX_ONLINE_IDENTITIES: usize = 4_096;
pub const REPLAY_SECONDS: u64 = 60;
pub const REPLAY_RECORDS: usize = 5_000;
pub const REPLAY_BYTES: usize = 8 * 1024 * 1024;
pub const WS_PROTOCOL_VERSION: u16 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    Required,
    Ready,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupStatus {
    pub state: SetupState,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub user: SessionUser,
    pub expires_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionUser {
    pub name: String,
}

macro_rules! token {
    ($name:ident, $max:expr) => {
        #[derive(Clone, Debug, Eq, PartialEq, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);
        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl TryFrom<String> for $name {
            type Error = &'static str;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                if value.is_empty()
                    || value.len() > $max
                    || !value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-._:".contains(&byte))
                {
                    return Err("invalid bounded opaque token");
                }
                Ok(Self(value))
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Self::try_from(String::deserialize(deserializer)?).map_err(de::Error::custom)
            }
        }
    };
}

token!(Revision, 128);
token!(Cursor, MAX_CURSOR_BYTES);
token!(RecordId, 128);

/// 大计数按十进制 u64 字符串传输，拒绝溢出、前导零及科学计数法。
#[derive(Clone, Debug, Serialize)]
#[serde(transparent)]
pub struct DecimalU64(String);

impl From<u64> for DecimalU64 {
    fn from(value: u64) -> Self {
        Self(value.to_string())
    }
}

impl DecimalU64 {
    pub fn as_u64(&self) -> u64 {
        self.0
            .parse()
            .expect("DecimalU64 is validated during construction")
    }
}

impl<'de> Deserialize<'de> for DecimalU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        if value.parse::<u64>().is_err()
            || !value.bytes().all(|byte| byte.is_ascii_digit())
            || (value.len() > 1 && value.starts_with('0'))
        {
            return Err(de::Error::custom("invalid decimal u64"));
        }
        Ok(Self(value))
    }
}

/// 磁盘源文件与内存配置的关系；只比较正文摘要，不比较文件身份、mtime 或权限。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskStatus {
    InSync,
    Modified,
    Missing,
    Unreadable,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiskState {
    pub status: DiskStatus,
}

/// 配置状态只有一个版本：内存正文的 SHA-256；runtime_revision 只用于读一致性。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigState {
    pub config_digest: Revision,
    pub runtime_revision: DecimalU64,
    pub disk: DiskState,
}

/// 同步保存：校验、应用 Runtime、写盘在一次请求内完成，不再有 operation 与预校验票据。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveRequest {
    pub changes: Vec<ConfigChange>,
    /// 磁盘已被外部修改时，以当前内存配置加本次修改覆盖磁盘。
    #[serde(default)]
    pub overwrite_disk: bool,
    /// 统计保留期缩短的显式确认。
    #[serde(default)]
    pub confirm_retention_shortening: bool,
}

/// 本地文件型 Hosts 在线编辑的最大单文件字节数（512 KiB）。
pub const MAX_HOSTS_FILE_EDIT_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostsFileContentRead {
    pub name: String,
    pub format: crate::config::model::HostsFormat,
    pub exists: bool,
    pub editable: bool,
    pub content: String,
    pub content_hash: Option<String>,
    pub byte_len: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostsFileContentWriteRequest {
    pub content: String,
    #[serde(default)]
    pub expected_hash: Option<String>,
    #[serde(default)]
    pub overwrite_disk: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostsFileContentWriteResult {
    pub name: String,
    pub content_hash: String,
    pub byte_len: u64,
    pub record_count: u64,
    pub refreshed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveResult {
    pub state: ConfigState,
    /// `false` 表示配置已生效但没有写入磁盘，重启后会丢失。
    pub persisted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<crate::diagnostics::Diagnostic>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReloadResult {
    pub state: ConfigState,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersistResult {
    pub state: ConfigState,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    HttpVersionNotSupported,
    UriTooLong,
    HeadersTooLarge,
    RequestTimeout,
    InternalError,
    SetupAlreadyCompleted,
    AuthInvalidCredentials,
    OriginRejected,
    ConfigConflict,
    InvalidArgument,
    ValidationFailed,
    PayloadTooLarge,
    VersionUnsupported,
    AuthRequired,
    Forbidden,
    NotFound,
    ConfigFileChanged,
    ConfigFileUnreadable,
    OperationBusy,
    ConfirmationRequired,
    PersistenceFailed,
    ApplyFailed,
    CursorExpired,
    RateLimited,
    ServiceUnavailable,
}

impl ErrorCode {
    pub fn http_status(&self) -> u16 {
        match self {
            Self::HttpVersionNotSupported => 505,
            Self::UriTooLong => 414,
            Self::HeadersTooLarge => 431,
            Self::RequestTimeout => 408,
            Self::InternalError => 500,
            Self::SetupAlreadyCompleted => 409,
            Self::AuthInvalidCredentials => 401,
            Self::OriginRejected => 400,
            Self::ConfigConflict => 409,
            Self::InvalidArgument => 400,
            Self::ValidationFailed
            | Self::VersionUnsupported
            | Self::ApplyFailed
            | Self::ConfigFileUnreadable => 422,
            Self::PayloadTooLarge => 413,
            Self::AuthRequired => 401,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::ConfigFileChanged | Self::OperationBusy | Self::ConfirmationRequired => 409,
            Self::CursorExpired => 410,
            Self::RateLimited => 429,
            Self::PersistenceFailed => 500,
            Self::ServiceUnavailable => 503,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldError {
    pub path: String,
    pub code: ErrorCode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorEnvelope {
    pub code: ErrorCode,
    pub request_id: String,
    /// 仅允许安全的固定文案，不回显 YAML、凭据、SQL 或外部响应正文。
    pub message: String,
    pub retryable: bool,
    pub field_errors: Vec<FieldError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<crate::diagnostics::Diagnostic>,
    /// 仅 `CONFIG_FILE_CHANGED` 携带：保存时观测到的磁盘状态。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<DiskState>,
}

/// 候选封套的入站错误只公开固定错误码和经白名单校验的 DTO 路径。
#[derive(Clone, Debug)]
pub struct MutationDecodeError {
    pub code: ErrorCode,
    pub field_errors: Vec<FieldError>,
}

impl MutationDecodeError {
    fn new(code: ErrorCode) -> Self {
        Self {
            code,
            field_errors: Vec::new(),
        }
    }

    fn ecs_custom_ip(path: String) -> Self {
        Self {
            code: ErrorCode::InvalidArgument,
            field_errors: vec![FieldError {
                path,
                code: ErrorCode::InvalidArgument,
            }],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "module",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ModuleSource {
    Listener(ListenerDto),
    Upstreams(UpstreamDto),
    Strategy(StrategyDto),
    Hosts(HostsResourceDto),
    Outbound(OutboundDto),
    RuleSet(RuleSetDto),
    Clients(ClientV2),
    Dns(DnsV2),
    Statistics(StatisticsV2),
    Logs(LogsDto),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueOrigin {
    Default,
    Global,
    Strategy,
    Client,
    Explicit,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ScalarValue {
    Text(String),
    Boolean(bool),
    Integer(u64),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectiveField {
    pub path: String,
    pub source: ValueOrigin,
    pub value: ScalarValue,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceReference {
    pub from_module: ConfigModule,
    pub from_name: String,
    pub path: String,
    pub to_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigRead {
    pub state: ConfigState,
    pub values: Vec<ModuleSource>,
    pub effective: Vec<EffectiveField>,
    pub references: Vec<ResourceReference>,
    /// 全量配置中所有指向当前模块条目的入站引用，用于展示“被引用”与删除前影响拦截。
    #[serde(default)]
    pub inbound_references: Vec<ResourceReference>,
    pub runtime: Vec<ModuleRuntime>,
}

/// 轻量级全模块配置与运行态摘要，供侧栏微标、命令面板与 Dashboard 数据面卡使用。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigSummary {
    pub state: ConfigState,
    pub modules: Vec<ModuleSummary>,
    pub listeners_accepting: u32,
    pub listeners_total: u32,
    pub resources_ready: u32,
    pub resources_total: u32,
    pub cache_snapshot: CacheSnapshotStatus,
    pub restart_required: Vec<RestartComponent>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleSummary {
    pub module: ConfigModule,
    pub count: u32,
    pub names: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListenerBinding {
    pub endpoint_name: Option<String>,
    pub address: String,
    pub port: u16,
    pub transport: Transport,
    pub accepting: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceCondition {
    Ready,
    Stale,
    Failed,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceRefreshStatus {
    Succeeded,
    NotModified,
    Failed,
    Fallback,
    Never,
    NotApplicable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleLoadCoverage {
    Full,
    Partial,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "module", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModuleRuntime {
    Listener {
        name: String,
        bindings: Vec<ListenerBinding>,
    },
    Hosts {
        name: String,
        condition: ResourceCondition,
        last_updated_at_ms: Option<u64>,
        next_update_at_ms: Option<u64>,
        error: Option<ErrorCode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_refresh_status: Option<ResourceRefreshStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_refresh_at_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        consecutive_failures: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_refresh_diagnostic: Option<crate::diagnostics::Diagnostic>,
    },
    RuleSet {
        name: String,
        condition: ResourceCondition,
        last_updated_at_ms: Option<u64>,
        next_update_at_ms: Option<u64>,
        error: Option<ErrorCode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_refresh_status: Option<ResourceRefreshStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_refresh_at_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        consecutive_failures: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_refresh_diagnostic: Option<crate::diagnostics::Diagnostic>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        load_coverage: Option<RuleLoadCoverage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        loaded_rules: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ignored_rules: Option<u64>,
    },
    Dns {
        snapshot: CacheSnapshotStatus,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotCondition {
    Disabled,
    Idle,
    Writing,
    Restoring,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheSnapshotStatus {
    pub state: SnapshotCondition,
    pub owner_revision: Revision,
    pub generation: DecimalU64,
    pub file_bytes: Option<DecimalU64>,
    pub last_success_at_ms: Option<u64>,
    pub last_error: Option<ErrorCode>,
}

/// 系统只读投影不包含 users、hash、私钥或实际 Secret 值。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystemConfigRead {
    pub state: ConfigState,
    pub work_path: String,
    pub rules_path: String,
    pub database_path: String,
    pub records_path: String,
    pub webui_enabled: bool,
    pub webui_address: String,
    pub webui_port: u16,
    pub public_origin: Option<String>,
    /// 已写入配置、但需重启进程才生效的启动级组件；只在系统运行状态页提示。
    pub restart_required: Vec<RestartComponent>,
}

/// 启动级组件只在进程启动时创建，Runtime 换代不会替换它们。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum RestartComponent {
    #[serde(rename = "database")]
    Database,
    #[serde(rename = "webui")]
    Webui,
    #[serde(rename = "dns.resolve_log")]
    DnsResolveLog,
}

impl RestartComponent {
    /// 与 `service::process_owned_reload_changes` 返回的组件名一一对应。
    pub fn from_component(component: &str) -> Option<Self> {
        match component {
            "database" => Some(Self::Database),
            "webui" => Some(Self::Webui),
            "dns.resolve_log" => Some(Self::DnsResolveLog),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryFilter {
    pub from_ms: u64,
    pub to_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<Transport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qtype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rcode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<QuerySource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<QueryOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<CacheOutcome>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageDirection {
    Older,
    Newer,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryRequest {
    pub filter: QueryFilter,
    pub cursor: Option<Cursor>,
    pub direction: PageDirection,
    pub page_size: u16,
    pub sort: QuerySort,
    pub order: SortOrder,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuerySort {
    OccurredAt,
    Duration,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    Asc,
    Desc,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuerySource {
    Cache,
    Hosts,
    Rule,
    Upstream,
    Synthetic,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryOutcome {
    Answered,
    Negative,
    Timeout,
    Rejected,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheOutcome {
    Hit,
    Stale,
    Expired,
    Miss,
    Bypass,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Udp,
    Tcp,
    Doh,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestIdentity {
    pub client_id: Option<String>,
    pub client_ip: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum HistoricalMatch {
    Id { matched_client_id: String },
    Ip { matched_client_id: String },
    None {},
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DnsAnswer {
    pub name: String,
    pub r#type: String,
    pub ttl_seconds: u32,
    pub data: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnswerSummary {
    Available {
        records: Vec<DnsAnswer>,
        total_count: u32,
    },
    Truncated {
        records: Vec<DnsAnswer>,
        total_count: u32,
    },
    Unavailable {},
}

/// 管理协议独立于 DNS 执行类型；解码沿用严格的领域值校验。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(try_from = "crate::dns::ecs::QueryEcs", deny_unknown_fields)]
pub struct QueryEcs {
    pub request: EcsValue,
    pub upstream: EcsExchange,
    pub cache_match: Option<EcsCacheMatch>,
    pub refresh: Option<EcsExchange>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    deny_unknown_fields,
    try_from = "crate::dns::ecs::EcsValue"
)]
pub enum EcsValue {
    Present { cidr: String, scope_prefix: u8 },
    Absent,
    Invalid,
    Unrecorded,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    deny_unknown_fields,
    try_from = "crate::dns::ecs::EcsExchange"
)]
pub enum EcsExchange {
    Observed {
        query: EcsValue,
        response: EcsValue,
        policy: EcsPolicy,
        upstream_leaf_name: String,
    },
    NotSent {
        reason: EcsNotSentReason,
    },
    Unrecorded {
        reason: EcsUnrecordedReason,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EcsPolicy {
    pub source: EcsPolicySource,
    pub mode: EcsPolicyMode,
    pub value_source: EcsValueSource,
}

macro_rules! ecs_dto_enum {
    ($name:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }
        impl From<crate::dns::ecs::$name> for $name {
            fn from(value: crate::dns::ecs::$name) -> Self {
                match value { $(crate::dns::ecs::$name::$variant => Self::$variant),+ }
            }
        }
    };
}
ecs_dto_enum!(EcsPolicySource {
    Default,
    Global,
    Upstream,
    Client,
    Strategy,
    Rule
});
ecs_dto_enum!(EcsPolicyMode {
    Disabled,
    Client,
    Custom,
    ClientOrCustom
});
ecs_dto_enum!(EcsValueSource {
    ClientEcs,
    ClientIp,
    Custom,
    None
});
ecs_dto_enum!(EcsNotSentReason {
    CacheHit,
    LocalAnswer,
    SingleFlight,
    NotStarted
});
ecs_dto_enum!(EcsUnrecordedReason {
    NotObserved,
    NoSelectedResponse,
    Deadline,
    Budget
});
ecs_dto_enum!(EcsCacheMatchKind {
    Covering,
    Exact,
    NoEcs,
    Members
});

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EcsCacheMatchMember {
    pub upstream_leaf_name: String,
    pub cidr: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, try_from = "crate::dns::ecs::EcsCacheMatch")]
pub struct EcsCacheMatch {
    pub kind: EcsCacheMatchKind,
    pub cidr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookup_cidr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub members: Option<Vec<EcsCacheMatchMember>>,
}

impl TryFrom<crate::dns::ecs::EcsValue> for EcsValue {
    type Error = &'static str;
    fn try_from(value: crate::dns::ecs::EcsValue) -> Result<Self, Self::Error> {
        if !value.validate() {
            return Err("invalid ECS value");
        }
        Ok(match value {
            crate::dns::ecs::EcsValue::Present { cidr, scope_prefix } => {
                Self::Present { cidr, scope_prefix }
            }
            crate::dns::ecs::EcsValue::Absent => Self::Absent,
            crate::dns::ecs::EcsValue::Invalid => Self::Invalid,
            crate::dns::ecs::EcsValue::Unrecorded => Self::Unrecorded,
        })
    }
}
impl TryFrom<crate::dns::ecs::EcsExchange> for EcsExchange {
    type Error = &'static str;
    fn try_from(value: crate::dns::ecs::EcsExchange) -> Result<Self, Self::Error> {
        if !value.validate() {
            return Err("invalid ECS exchange");
        }
        Ok(match value {
            crate::dns::ecs::EcsExchange::Observed {
                query,
                response,
                policy,
                upstream_leaf_name,
            } => Self::Observed {
                query: query.try_into()?,
                response: response.try_into()?,
                policy: EcsPolicy {
                    source: policy.source.into(),
                    mode: policy.mode.into(),
                    value_source: policy.value_source.into(),
                },
                upstream_leaf_name,
            },
            crate::dns::ecs::EcsExchange::NotSent { reason } => Self::NotSent {
                reason: reason.into(),
            },
            crate::dns::ecs::EcsExchange::Unrecorded { reason } => Self::Unrecorded {
                reason: reason.into(),
            },
        })
    }
}
impl TryFrom<crate::dns::ecs::EcsCacheMatch> for EcsCacheMatch {
    type Error = &'static str;
    fn try_from(value: crate::dns::ecs::EcsCacheMatch) -> Result<Self, Self::Error> {
        if !value.validate() {
            return Err("invalid ECS cache match");
        }
        Ok(Self {
            kind: value.kind.into(),
            cidr: value.cidr,
            lookup_cidr: value.lookup_cidr,
            members: value.members.map(|members| {
                members
                    .into_iter()
                    .map(|member| EcsCacheMatchMember {
                        upstream_leaf_name: member.upstream_leaf_name,
                        cidr: member.cidr,
                    })
                    .collect()
            }),
        })
    }
}
impl TryFrom<crate::dns::ecs::QueryEcs> for QueryEcs {
    type Error = &'static str;
    fn try_from(value: crate::dns::ecs::QueryEcs) -> Result<Self, Self::Error> {
        value.encode_json().map_err(|_| "invalid ECS detail")?;
        Ok(Self {
            request: value.request.try_into()?,
            upstream: value.upstream.try_into()?,
            cache_match: value.cache_match.map(TryInto::try_into).transpose()?,
            refresh: value.refresh.map(TryInto::try_into).transpose()?,
        })
    }
}

macro_rules! ecs_dto_safe_debug {
    ($($ty:ty),+) => { $(impl fmt::Debug for $ty {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(concat!(stringify!($ty), "(<redacted>)"))
        }
    })+ };
}
ecs_dto_safe_debug!(EcsValue, EcsExchange, EcsCacheMatch, EcsCacheMatchMember);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryRecord {
    #[serde(default)]
    pub ecs: Option<QueryEcs>,
    pub listener_name: Option<String>,
    pub response_duration_us: Option<u64>,
    pub response_status: crate::dns::ResponseDelivery,
    pub cache_activity: Option<crate::dns::CacheActivity>,
    pub id: RecordId,
    pub occurred_at_ms: u64,
    pub identity: RequestIdentity,
    pub matched: HistoricalMatch,
    pub current_client_name: Option<String>,
    pub qname: String,
    pub qtype: String,
    pub transport: Transport,
    pub rcode: String,
    pub source: QuerySource,
    pub outcome: QueryOutcome,
    pub cache: CacheOutcome,
    pub strategy_name: Option<String>,
    pub upstream_target_name: Option<String>,
    pub upstream_used_name: Option<String>,
    pub cache_producer: Option<CacheProducer>,
    pub duration_us: Option<u64>,
    pub dns_core_duration_us: Option<u64>,
    pub answers: AnswerSummary,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheProducer {
    pub strategy_name: Option<String>,
    pub upstream_target_name: Option<String>,
    pub upstream_used_name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitCursor {
    pub epoch: Revision,
    pub sequence: DecimalU64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryPage {
    pub items: Vec<QueryRecord>,
    pub previous_cursor: Option<Cursor>,
    pub next_cursor: Option<Cursor>,
    pub snapshot_cursor: CommitCursor,
    pub directory_revision: Revision,
    pub retention_revision: Revision,
    pub available_from_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryDetail {
    pub record: QueryRecord,
    pub directory_revision: Revision,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReason {
    Warmup,
    NoSamples,
    ObservationGap,
    SamplingFailed,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Measurement<T> {
    Available {
        value: T,
    },
    Unavailable {
        reason: UnavailableReason,
        /// 暖机时返回当前已覆盖秒数；其他缺数原因固定为 null。
        observed_seconds: Option<u64>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RateSample {
    pub at_ms: u64,
    pub value: Measurement<f64>,
}

/// 在线客户端列表状态（与 `ServiceMetrics.online_clients` 共用 60 秒滑动窗口口径）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnlineClientsState {
    Available,
    Unavailable,
}

/// 单个最近 60 秒内活跃的在线客户端条目。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnlineClientItem {
    pub key: String,
    pub display_name: String,
    pub configured: bool,
    pub client_id: Option<String>,
    pub client_ip: Option<String>,
    pub transports: Vec<Transport>,
    pub last_seen_at_ms: u64,
}

/// 分页与搜索后的在线客户端列表响应。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnlineClientsResponse {
    pub sampled_at_ms: u64,
    pub window_seconds: u32,
    pub state: OnlineClientsState,
    pub unavailable_reason: Option<UnavailableReason>,
    pub observed_seconds: Option<u64>,
    pub total: u32,
    pub filtered_total: u32,
    pub page: u32,
    pub page_size: u32,
    pub items: Vec<OnlineClientItem>,
}

/// 服务状态快照：请求窗口与在线身份来自 DNS 接纳计数，RSS 与 CPU 复用同一进程采样快照。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceMetrics {
    pub sampled_at_ms: u64,
    pub qps: Measurement<f64>,
    pub rpm: Measurement<f64>,
    pub online_clients: Measurement<u32>,
    pub rss_bytes: Measurement<DecimalU64>,
    pub cpu_percent: Measurement<f64>,
    /// 近 60s 响应客户端的平均耗时（毫秒）；无有效响应样本时为 unavailable。
    #[serde(default = "default_unavailable_f64")]
    pub client_avg_response_ms: Measurement<f64>,
    /// 近 10m 响应客户端的平均耗时（毫秒）。
    #[serde(default = "default_unavailable_f64")]
    pub client_avg_response_10m_ms: Measurement<f64>,
    /// 近 60s 请求上游的平均往返耗时（毫秒，含前台回源与后台刷新）。
    #[serde(default = "default_unavailable_f64")]
    pub upstream_avg_response_ms: Measurement<f64>,
    /// 近 10m 请求上游的平均往返耗时（毫秒）。
    #[serde(default = "default_unavailable_f64")]
    pub upstream_avg_response_10m_ms: Measurement<f64>,
    /// 近 60s 真实发往上游的请求次数。
    #[serde(default)]
    pub upstream_requests_60s: u64,
    /// 近 10m 真实发往上游的请求次数。
    #[serde(default)]
    pub upstream_requests_10m: u64,
    /// 近 60s 上游请求成功率（0-100）；近 60s 无上游请求时为 null。
    #[serde(default)]
    pub upstream_success_rate_60s: Option<f64>,
    pub qps_trend: Vec<RateSample>,
    pub rpm_trend: Vec<RateSample>,
    /// 最近 10 分钟逐秒输出的过去 60 秒滚动加权客户端平均响应耗时（ms），连续 60 秒无样本标记 unavailable。
    #[serde(default)]
    pub client_latency_trend: Vec<RateSample>,
    /// 最近 10 分钟逐秒输出的过去 60 秒滚动加权上游平均响应耗时（ms），连续 60 秒无样本标记 unavailable。
    #[serde(default)]
    pub upstream_latency_trend: Vec<RateSample>,
}

/// 服务状态增量帧：标量按最新采样，曲线只带自上一帧以来新完成的秒桶/分钟桶。
///
/// 全量快照的逐秒曲线固定为最近 660 秒（十分钟窗口加 60 秒前瞻）；客户端订阅时先收全量帧建立
/// 基线，之后每秒只追加这里的后缀样本。连续性由服务端按订阅游标保证，客户端发现断点必须重新
/// 订阅取新基线，不能拼接缺口。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceMetricsDelta {
    pub sampled_at_ms: u64,
    pub qps: Measurement<f64>,
    pub rpm: Measurement<f64>,
    pub online_clients: Measurement<u32>,
    pub rss_bytes: Measurement<DecimalU64>,
    pub cpu_percent: Measurement<f64>,
    #[serde(default = "default_unavailable_f64")]
    pub client_avg_response_ms: Measurement<f64>,
    #[serde(default = "default_unavailable_f64")]
    pub client_avg_response_10m_ms: Measurement<f64>,
    #[serde(default = "default_unavailable_f64")]
    pub upstream_avg_response_ms: Measurement<f64>,
    #[serde(default = "default_unavailable_f64")]
    pub upstream_avg_response_10m_ms: Measurement<f64>,
    #[serde(default)]
    pub upstream_requests_60s: u64,
    #[serde(default)]
    pub upstream_requests_10m: u64,
    #[serde(default)]
    pub upstream_success_rate_60s: Option<f64>,
    /// 新完成的逐秒桶，按时间升序，与上一帧的末桶相差整 1 秒；无新秒时为空数组。
    pub qps_samples: Vec<RateSample>,
    /// 新完成的分钟桶，按时间升序；无新分钟时为空数组。
    pub rpm_samples: Vec<RateSample>,
    #[serde(default)]
    pub client_latency_samples: Vec<RateSample>,
    #[serde(default)]
    pub upstream_latency_samples: Vec<RateSample>,
}

fn default_unavailable_f64() -> Measurement<f64> {
    Measurement::Unavailable {
        reason: UnavailableReason::Warmup,
        observed_seconds: None,
    }
}

/// 进程所在主机环境：进程生命周期内静态，只在启动时采集一次，与逐秒进程采样分开。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostEnvironment {
    /// 操作系统产品或发行版名称；无法读取时为 null，不用空字符串代替。
    pub os: Option<String>,
    /// 内核或系统构建版本；无法读取时为 null。
    pub kernel: Option<String>,
    /// 编译目标架构（`std::env::consts::ARCH`）。
    pub arch: String,
    /// 可用并行度，即逻辑核心数。
    pub logical_cores: u32,
    /// 主机名；无法读取时为 null。
    pub hostname: Option<String>,
    /// 运行中的进程 ID。
    pub process_id: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessMetrics {
    pub version: String,
    /// 启动时冻结的服务器 IANA 展示时区；时间戳仍为 UTC 毫秒。
    pub timezone: String,
    /// 回退 UTC 的安全原因码；成功识别时必须显式输出 null。
    #[serde(deserialize_with = "Option::deserialize")]
    pub timezone_fallback_reason: Option<String>,
    pub started_at_ms: u64,
    pub sampled_at_ms: u64,
    pub uptime_seconds: u64,
    pub rss_bytes: Measurement<DecimalU64>,
    pub cpu_percent: Measurement<f64>,
    pub threads: Measurement<u32>,
    pub host: HostEnvironment,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebSocketTicket {
    pub ticket: String,
    pub expires_at_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionStatus {
    pub policy: StatisticsV2,
    pub sampled_at_ms: u64,
    pub detail_bytes: DecimalU64,
    pub cutoff_utc_date: Option<String>,
    pub last_completed_at_ms: Option<u64>,
    pub next_scheduled_at_ms: Option<u64>,
    pub pending_reclaim_bytes: DecimalU64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionPreview {
    pub sampled_at_ms: u64,
    pub detail_bytes: DecimalU64,
    pub proposed_cutoff_utc_date: String,
    pub shortens_history: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionPreviewRequest {
    pub policy: StatisticsV2,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverviewSourceBreakdown {
    pub cache_hit: DecimalU64,
    pub optimistic_hit: DecimalU64,
    pub hosts: DecimalU64,
    pub upstream: DecimalU64,
    pub other: DecimalU64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverviewTransportBreakdown {
    pub udp: DecimalU64,
    pub tcp: DecimalU64,
    pub doh: DecimalU64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverviewRcodeCount {
    pub rcode: String,
    pub count: DecimalU64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverviewUpstreamStat {
    pub name: String,
    pub queries: DecimalU64,
    pub success_rate: f64,
    pub avg_duration_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverviewQtypeCount {
    pub qtype: String,
    pub count: DecimalU64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverviewTimelineBucket {
    pub bucket_start_ms: u64,
    pub cache_hit: DecimalU64,
    pub optimistic_hit: DecimalU64,
    pub upstream: DecimalU64,
    pub hosts: DecimalU64,
    pub other: DecimalU64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverviewClientRank {
    pub key: String,
    pub display_name: String,
    pub configured: bool,
    pub matched_client_id: Option<String>,
    pub client_ip: Option<String>,
    pub queries: DecimalU64,
    pub share_percent: f64,
    pub cache_hit_rate: f64,
    pub avg_duration_ms: f64,
    pub transports: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverviewDomainRank {
    pub qname: String,
    pub primary_qtype: String,
    pub queries: DecimalU64,
    pub share_percent: f64,
    pub upstream_queries: DecimalU64,
    pub error_queries: DecimalU64,
    pub top_error_rcode: Option<String>,
    pub avg_duration_ms: f64,
}

/// 服务概览与一体化统计报表：优先使用详情日分片，不可用或无样本时自动回退进程内实时统计。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceOverview {
    pub window: String,
    pub sampled_at_ms: u64,
    pub available: bool,
    /// 当前报表的数据来源：`detail_store`（详情库）、`memory_fallback`（进程内实时统计）或 `empty`。
    pub data_source: String,
    /// 详情存储状态：`ready`、`disabled` 或 `degraded`。
    pub detail_status: String,
    pub total_queries: DecimalU64,
    pub cache_hit_rate: Option<f64>,
    pub avg_client_response_ms: Option<f64>,
    pub avg_upstream_response_ms: Option<f64>,
    pub upstream_total_queries: DecimalU64,
    pub sources: OverviewSourceBreakdown,
    pub transports: OverviewTransportBreakdown,
    pub rcodes: Vec<OverviewRcodeCount>,
    pub qtypes: Vec<OverviewQtypeCount>,
    pub upstreams: Vec<OverviewUpstreamStat>,
    pub top_clients: Vec<OverviewClientRank>,
    pub top_domains: Vec<OverviewDomainRank>,
    pub timeline: Vec<OverviewTimelineBucket>,
    pub detail_bytes: Option<DecimalU64>,
    pub reference_size_bytes: Option<DecimalU64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteSimulateRequest {
    pub qname: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qtype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listener: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulatedClient {
    pub source: String,
    pub name: Option<String>,
    pub client_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulatedRule {
    pub kind: String,
    pub ordinal: Option<u32>,
    pub resource: Option<String>,
    pub matcher: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulatedCache {
    pub enabled: bool,
    pub optimistic: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulatedTtl {
    pub enabled: bool,
    pub min: Option<String>,
    pub max: Option<String>,
    pub source: ValueOrigin,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulatedEcs {
    pub mode: EcsPolicyMode,
    pub custom_ip: Option<String>,
    pub source: EcsPolicySource,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteSimulateResult {
    pub qname: String,
    pub qtype: String,
    pub listener: String,
    pub client: SimulatedClient,
    pub strategy: String,
    pub matched_rule: SimulatedRule,
    pub target_upstream: Option<String>,
    pub target_kind: String,
    pub target_members: Vec<String>,
    pub effective_cache: SimulatedCache,
    pub effective_ttl: SimulatedTtl,
    pub effective_ecs: SimulatedEcs,
    pub duration_us: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpstreamTestRequest {
    pub upstream_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qtype: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Ok,
    Timeout,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpstreamProbeItem {
    pub name: String,
    pub kind: String,
    pub status: ProbeStatus,
    pub rtt_ms: u64,
    pub rcode: Option<String>,
    pub answers: Vec<DnsAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<crate::diagnostics::Diagnostic>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpstreamTestResult {
    pub upstream_name: String,
    pub qname: String,
    pub qtype: String,
    pub tested_at_ms: u64,
    pub items: Vec<UpstreamProbeItem>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshModule {
    Hosts,
    RuleSet,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRefreshRequest {
    pub module: RefreshModule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRefreshItem {
    pub name: String,
    pub condition: ResourceCondition,
    pub refreshed: bool,
    pub busy: bool,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<crate::diagnostics::Diagnostic>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRefreshResult {
    pub module: RefreshModule,
    pub items: Vec<ResourceRefreshItem>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboundProbeTarget {
    #[default]
    Cloudflare204,
    Gstatic204,
    CloudflareDoh,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutboundTestRequest {
    #[serde(default)]
    pub outbound_names: Option<Vec<String>>,
    #[serde(default)]
    pub target: Option<OutboundProbeTarget>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutboundProbeItem {
    pub name: String,
    pub status: ProbeStatus,
    pub rtt_ms: Option<u64>,
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<crate::diagnostics::Diagnostic>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutboundTestResult {
    pub target: OutboundProbeTarget,
    pub tested_at_ms: u64,
    pub items: Vec<OutboundProbeItem>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceRefreshTrigger {
    Scheduled,
    Manual,
    Startup,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceRefreshLogStatus {
    Succeeded,
    NotModified,
    Failed,
    Fallback,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceLogSourceType {
    Const,
    File,
    Remote,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRefreshLogEntry {
    pub id: DecimalU64,
    pub name: String,
    pub source_type: ResourceLogSourceType,
    pub trigger: ResourceRefreshTrigger,
    pub status: ResourceRefreshLogStatus,
    pub occurred_at_ms: u64,
    pub duration_ms: u64,
    pub condition_after: ResourceCondition,
    pub item_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<crate::diagnostics::Diagnostic>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRefreshLogsResult {
    pub module: RefreshModule,
    pub total_succeeded: u32,
    pub total_failed: u32,
    pub items: Vec<ResourceRefreshLogEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientMessage {
    SubscribeMetrics {
        subscription_id: Revision,
    },
    SubscribeQueries {
        subscription_id: Revision,
        filter: Box<QueryFilter>,
        after: CommitCursor,
        retention_revision: Revision,
    },
    Unsubscribe {
        subscription_id: Revision,
    },
    Pong {
        nonce: Revision,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResyncReason {
    EpochChanged,
    CursorExpired,
    BufferOverflow,
    ObservationGap,
    RetentionChanged,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServerMessage {
    Ready {
        protocol_version: u16,
        epoch: Revision,
    },
    Metrics {
        subscription_id: Revision,
        data: ServiceMetrics,
    },
    /// 订阅期间每秒的后缀帧；订阅时已发过全量 `Metrics`，这里只带新增秒桶/分钟桶与最新标量。
    MetricsDelta {
        subscription_id: Revision,
        data: ServiceMetricsDelta,
    },
    Queries {
        subscription_id: Revision,
        cursor: CommitCursor,
        directory_revision: Revision,
        items: Vec<QueryRecord>,
    },
    ResyncRequired {
        subscription_id: Revision,
        reason: ResyncReason,
    },
    /// 内存配置版本变化；前端据此重新读取配置状态。
    ConfigChanged {
        config_digest: Revision,
    },
    Ping {
        nonce: Revision,
    },
}

/// 保存请求的有界 JSON 解码；完整引用、布局与影响检查由 ConfigStore 执行。
pub fn decode_save(bytes: &[u8]) -> Result<SaveRequest, MutationDecodeError> {
    let tree: serde_json::Value =
        decode_json(bytes, MAX_MUTATION_BYTES).map_err(MutationDecodeError::new)?;
    if contains_null(&tree) {
        return Err(MutationDecodeError::new(ErrorCode::InvalidArgument));
    }
    let field_error = invalid_rule_ecs_custom_ip_path(&tree, "");
    let request: SaveRequest = decode_mutation_value(tree, field_error)?;
    if request.changes.is_empty() || request.changes.len() > MAX_CHANGES {
        return Err(MutationDecodeError::new(ErrorCode::InvalidArgument));
    }
    Ok(request)
}

/// serde 对 internally tagged mutation enum 的失败路径止于变体边界，因此只重建已知 ECS
/// custom_ip 的 DTO 路径；其他 serde 细节和提交值均不向调用方暴露。
fn decode_mutation_value<T: DeserializeOwned>(
    tree: serde_json::Value,
    field_error: Option<String>,
) -> Result<T, MutationDecodeError> {
    serde_json::from_value(tree).map_err(|_| match field_error {
        Some(path) => MutationDecodeError::ecs_custom_ip(path),
        None => MutationDecodeError::new(ErrorCode::InvalidArgument),
    })
}

fn invalid_rule_ecs_custom_ip_path(value: &serde_json::Value, root: &str) -> Option<String> {
    let changes = value.get("changes")?.as_array()?;
    for (change_index, change) in changes.iter().enumerate() {
        if change.get("module")?.as_str()? != "strategy" {
            continue;
        }
        let value = change
            .get("change")?
            .get("value")?
            .get("rules")?
            .as_array()?;
        for (rule_index, rule) in value.iter().enumerate() {
            let Some(custom_ip) = rule
                .get("edns_client_subnet")
                .and_then(|ecs| ecs.get("custom_ip"))
            else {
                continue;
            };
            if custom_ip
                .as_str()
                .is_none_or(|value| value.parse::<ipnet::IpNet>().is_err())
            {
                return Some(format!(
                    "{root}changes[{change_index}].change.value.rules[{rule_index}].edns_client_subnet.custom_ip"
                ));
            }
        }
    }
    None
}

fn contains_null(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => true,
        serde_json::Value::Array(values) => values.iter().any(contains_null),
        serde_json::Value::Object(values) => values.values().any(contains_null),
        _ => false,
    }
}

/// 查询预算独立于业务保留配额；cursor 的 filter/hash/水位校验在 storage 读口完成。
pub fn decode_query(bytes: &[u8]) -> Result<QueryRequest, ErrorCode> {
    let tree: serde_json::Value = decode_json(bytes, MAX_QUERY_BYTES)?;
    if tree.get("filter").is_some_and(contains_null) {
        return Err(ErrorCode::InvalidArgument);
    }
    let mut query: QueryRequest =
        serde_json::from_value(tree).map_err(|_| ErrorCode::InvalidArgument)?;
    validate_query_filter(&query.filter)?;
    normalize_query_filter(&mut query.filter);
    if query.page_size == 0 || query.page_size > MAX_QUERY_PAGE_SIZE {
        return Err(ErrorCode::InvalidArgument);
    }
    validate_query_filter(&query.filter)?;
    Ok(query)
}

/// WS 与 REST 共用筛选约束，避免相同查询从订阅入口绕过预算。
pub fn decode_client_message(bytes: &[u8]) -> Result<ClientMessage, ErrorCode> {
    let tree: serde_json::Value = decode_json(bytes, MAX_WS_FRAME_BYTES)?;
    if contains_null(&tree) {
        return Err(ErrorCode::InvalidArgument);
    }
    let mut message: ClientMessage =
        serde_json::from_value(tree).map_err(|_| ErrorCode::InvalidArgument)?;
    if let ClientMessage::SubscribeQueries {
        filter,
        retention_revision,
        ..
    } = &mut message
    {
        validate_query_filter(filter)?;
        normalize_query_filter(filter);
        validate_query_filter(filter)?;
        retention_revision
            .as_str()
            .parse::<u64>()
            .map_err(|_| ErrorCode::InvalidArgument)?;
    }
    Ok(message)
}

fn normalize_query_filter(filter: &mut QueryFilter) {
    for value in [
        &mut filter.client_ip,
        &mut filter.qname,
        &mut filter.client_name,
    ] {
        *value = value.take().and_then(|value| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_ascii_lowercase())
        });
    }
}

fn validate_query_filter(filter: &QueryFilter) -> Result<(), ErrorCode> {
    if filter.to_ms > 9_007_199_254_740_991
        || filter.from_ms >= filter.to_ms
        || filter.to_ms - filter.from_ms > 3650 * 86_400_000
        || filter
            .client_id
            .as_ref()
            .is_some_and(|id| !crate::config::contract::valid_client_id(id))
        || filter
            .matched_client_id
            .as_ref()
            .is_some_and(|id| !crate::config::contract::valid_client_id(id))
        || filter
            .client_ip
            .as_ref()
            .is_some_and(|ip| ip.len() > 64 || ip.chars().any(char::is_control))
        || filter
            .client_name
            .as_ref()
            .is_some_and(|name| name.len() > 128 || name.chars().any(char::is_control))
        || filter
            .qname
            .as_ref()
            .is_some_and(|name| name.len() > 253 || name.chars().any(char::is_control))
        || filter
            .qtype
            .as_ref()
            .is_some_and(|value| value.is_empty() || value.len() > 16)
        || filter
            .rcode
            .as_ref()
            .is_some_and(|value| value.is_empty() || value.len() > 16)
    {
        return Err(ErrorCode::InvalidArgument);
    }
    Ok(())
}

pub fn decode_json<T: DeserializeOwned>(bytes: &[u8], limit: usize) -> Result<T, ErrorCode> {
    if bytes.len() > limit {
        return Err(ErrorCode::PayloadTooLarge);
    }
    serde_json::from_slice(bytes).map_err(|_| ErrorCode::InvalidArgument)
}

#[cfg(test)]
mod tests;
