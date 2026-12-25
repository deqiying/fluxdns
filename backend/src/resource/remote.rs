//! 远程 rule-set 的受限拉取、校验和本地原子持久化。
//!
//! 这一层编排 `ResourceFetcher` port 与有效本地快照的条件复用，不实现 HTTP client。
//! 内容文件和 manifest 分别通过临时文件加 `rename` 原子发布；两者
//! 不构成跨文件事务，失败会显式返回错误。

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use url::Url;

use crate::config::hash::deterministic_hash;
use crate::config::model::RuleSetFormat;
use crate::config::resolve::{ConfigId, ResolvedRuleSet};
use crate::dns::{CancelReason, Cancellation, Deadline};
use crate::ports::PortError;
use crate::ports::effects::{
    ProxyProfileId, ResourceContent, ResourceFetchRequest, ResourceFetchResult, ResourceFetcher,
    ResourceLocation, ResourceValidators,
};

use super::rules::RuleBinaryCacheKey;
use super::{
    DatSelection, ResourceSnapshot, ResourceSourceKind, ResourceStaleStatus, RuleIndex, RuleLimits,
};

const MANIFEST_VERSION: u32 = 2;
const PARSER_VERSION: &str = "rule-index-v2";
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const STREAM_HASH_BUFFER_BYTES: usize = 64 * 1024;
const MIN_COMPILED_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;
static TEMP_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 远程资源本次拉取的边界和持久化目标。
#[derive(Clone, Debug)]
pub struct RemoteResourceOptions {
    pub max_bytes: usize,
    pub rule_limits: RuleLimits,
    pub content_path: PathBuf,
    pub manifest_path: PathBuf,
    pub deadline: Deadline,
    pub cancellation: Cancellation,
}

impl RemoteResourceOptions {
    pub fn new(
        max_bytes: usize,
        content_path: impl Into<PathBuf>,
        manifest_path: impl Into<PathBuf>,
        deadline: Deadline,
        cancellation: Cancellation,
    ) -> Self {
        Self {
            max_bytes,
            rule_limits: RuleLimits::default(),
            content_path: content_path.into(),
            manifest_path: manifest_path.into(),
            deadline,
            cancellation,
        }
    }
}

/// 已完成校验并完成本地原子发布的远程 rule-set。
#[derive(Clone)]
pub struct LoadedRemoteRuleSet {
    id: ConfigId,
    manifest: RemoteResourceManifest,
    snapshot: ResourceSnapshot<RuleIndex>,
}

impl LoadedRemoteRuleSet {
    pub fn id(&self) -> &ConfigId {
        &self.id
    }

    pub fn manifest(&self) -> &RemoteResourceManifest {
        &self.manifest
    }

    pub fn snapshot(&self) -> &ResourceSnapshot<RuleIndex> {
        &self.snapshot
    }

    pub(crate) fn with_snapshot(self, snapshot: ResourceSnapshot<RuleIndex>) -> Self {
        Self { snapshot, ..self }
    }

    pub fn index(&self) -> &RuleIndex {
        self.snapshot.compiled()
    }
}

impl fmt::Debug for LoadedRemoteRuleSet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LoadedRemoteRuleSet")
            .field("id", &"[REDACTED]")
            .field("manifest", &self.manifest)
            .field("snapshot", &self.snapshot)
            .finish()
    }
}

/// 本地 manifest 的安全元数据；不保存 URL、proxy、正文或路径。
#[derive(Clone)]
pub struct RemoteResourceManifest {
    manifest_version: u32,
    resource_id: ConfigId,
    format: RuleSetFormat,
    byte_len: usize,
    checksum: u64,
    content_hash: Arc<str>,
    modified_at_unix_nanos: Option<u128>,
    parser_version: &'static str,
    source_identity: Option<String>,
    validator_scope: Option<String>,
    validators: ResourceValidators,
}

impl RemoteResourceManifest {
    pub const fn manifest_version(&self) -> u32 {
        self.manifest_version
    }

    pub fn resource_id(&self) -> &ConfigId {
        &self.resource_id
    }

    pub const fn format(&self) -> RuleSetFormat {
        self.format
    }

    pub const fn byte_len(&self) -> usize {
        self.byte_len
    }

    pub const fn checksum(&self) -> u64 {
        self.checksum
    }

    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }

    pub const fn modified_at_unix_nanos(&self) -> Option<u128> {
        self.modified_at_unix_nanos
    }

    pub const fn parser_version(&self) -> &'static str {
        self.parser_version
    }
}

impl fmt::Debug for RemoteResourceManifest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RemoteResourceManifest")
            .field("manifest_version", &self.manifest_version)
            .field("resource_id", &"[REDACTED]")
            .field("format", &self.format)
            .field("byte_len", &self.byte_len)
            .field("checksum", &self.checksum)
            .field("content_hash", &"[REDACTED]")
            .field("modified_at_unix_nanos", &self.modified_at_unix_nanos)
            .field("parser_version", &self.parser_version)
            .finish()
    }
}

#[derive(Debug, Error)]
pub enum RemoteResourceError {
    #[error("resource source `{kind}` is not remote")]
    UnsupportedSource { kind: &'static str },
    #[error("remote resource source must use http or https")]
    UnsupportedScheme,
    #[error("remote resource source must include a host")]
    MissingHost,
    #[error("remote resource source must not contain credentials or a fragment")]
    UnsafeUrl,
    #[error("remote resource max_bytes must be greater than zero")]
    ZeroMaxBytes,
    #[error("remote resource persistence paths must be distinct files")]
    InvalidPersistencePaths,
    #[error("remote resource request was cancelled")]
    Cancelled { reason: CancelReason },
    #[error("remote resource request exceeded its deadline")]
    DeadlineExceeded,
    #[error("remote resource fetch failed: {0}")]
    Fetch(#[source] PortError),
    #[error("remote resource body exceeds the configured size limit")]
    TooLarge { actual: usize, max: usize },
    #[error("remote resource body is not valid UTF-8")]
    InvalidUtf8,
    #[error("remote rule-set format is unsupported")]
    UnsupportedFormat,
    #[error("remote rule-set could not be parsed: {source}")]
    Parse {
        #[source]
        source: super::RuleParseError,
        limits: RuleLimits,
    },
    #[error("remote resource persistence failed during {operation}")]
    Persistence {
        operation: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("remote resource manifest serialization failed")]
    ManifestSerialization,
    #[error("remote resource manifest is invalid")]
    ManifestInvalid,
    #[error("remote resource manifest does not match its content")]
    ManifestMismatch,
    #[error("remote resource returned 304 without matching validated content")]
    UnexpectedNotModified,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PersistedManifest {
    manifest_version: u32,
    resource_id: String,
    format: String,
    byte_len: usize,
    checksum: u64,
    content_hash: String,
    modified_at_unix_nanos: Option<u128>,
    parser_version: String,
    #[serde(default)]
    source_identity: Option<String>,
    #[serde(default)]
    validator_scope: Option<String>,
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    last_modified: Option<String>,
}

/// 拉取一个 remote rule-set，完成有界解析后分别原子发布 content 与 manifest。
///
/// `ResourceFetcher` 必须自行实现真正的 deadline/cancellation 协作；本函数在
/// fetch 前后再次检查边界，避免已取消或已过期的结果进入本地持久化。
pub async fn fetch_remote_rule_set(
    fetcher: &dyn ResourceFetcher,
    resource: &ResolvedRuleSet,
    options: RemoteResourceOptions,
) -> Result<LoadedRemoteRuleSet, RemoteResourceError> {
    let (id, format, url, proxy) = match resource {
        ResolvedRuleSet::Remote {
            id,
            format,
            url,
            proxy,
            ..
        } => (id, *format, url, proxy),
        ResolvedRuleSet::Const { .. } => {
            return Err(RemoteResourceError::UnsupportedSource { kind: "const" });
        }
        ResolvedRuleSet::File { .. } => {
            return Err(RemoteResourceError::UnsupportedSource { kind: "file" });
        }
    };
    validate_url(url)?;
    validate_options(&options)?;
    check_boundary(&options)?;

    let location = ResourceLocation::new(Arc::<str>::from(url.as_str()))
        .map_err(|error| RemoteResourceError::Fetch(error.with_safe_context("location")))?;
    // 只核验本地 pair 以取得条件请求验证器，不把整份原始内容读入堆也不解析内容：
    // 流式 64 KiB 校验哈希避免每次刷新都在小内存设备上临时分配整份原始规则字节。
    let cached = match read_verified_pair_streaming(resource, &options) {
        Ok(pair)
            if pair.manifest.validator_scope.as_deref() == fetcher.validator_scope()
                && fetcher.validator_scope().is_some()
                && pair.manifest.source_identity.as_deref() == Some(&source_identity(resource)) =>
        {
            Some(pair.manifest)
        }
        Err(
            error @ (RemoteResourceError::Cancelled { .. } | RemoteResourceError::DeadlineExceeded),
        ) => return Err(error),
        _ => None,
    };
    let mut request = ResourceFetchRequest {
        location,
        proxy_profile: proxy
            .as_ref()
            .map(|profile| ProxyProfileId(Arc::from(profile.as_str()))),
        max_bytes: options.max_bytes,
        deadline: options.deadline,
        cancellation: options.cancellation.clone(),
        validators: cached
            .as_ref()
            .map(|manifest| manifest.validators.clone())
            .unwrap_or_default(),
    };
    let mut result = fetcher
        .fetch(request.clone())
        .await
        .map_err(RemoteResourceError::Fetch)?;
    check_boundary(&options)?;
    if let ResourceFetchResult::NotModified(validators) = result {
        validators.validate().map_err(RemoteResourceError::Fetch)?;
        // fetch 期间本地 pair 可能被删除、损坏或被另一代替换，必须再次核验后才能发布。
        if let Some(cached) = cached
            && !request.validators.is_empty()
            && let Ok(verified) = read_verified_pair_streaming(resource, &options)
            && verified.manifest.content_hash == cached.content_hash
            && verified.manifest.validator_scope == cached.validator_scope
            && verified.manifest.validators == cached.validators
        {
            // 304 确认本地内容即远端当前内容：优先命中磁盘预编译二进制缓存，未命中或损坏时
            // 再读取原始内容解析并补写预编译缓存，避免小内存设备重复加载大体积原始规则文件。
            let cache_key =
                binary_cache_key(&verified.sha256_hex, format, resource, options.rule_limits);
            let compiled_path = compiled_cache_path(&options);
            let index = match load_compiled_cache(&compiled_path, &cache_key, options.max_bytes) {
                Some(index) => index,
                None => {
                    let content = read_persisted_file(
                        &options.content_path,
                        options.max_bytes,
                        "content_read",
                    )?;
                    let index =
                        parse_rule_content(&content, format, resource, options.rule_limits)?;
                    drop(content);
                    persist_compiled_cache(&compiled_path, &index, &cache_key);
                    index
                }
            };
            let mut manifest = verified.manifest;
            manifest.validators.etag = validators.etag.or(manifest.validators.etag);
            manifest.validators.last_modified = validators
                .last_modified
                .or(manifest.validators.last_modified);
            check_boundary(&options)?;
            persist_manifest(&options.manifest_path, &manifest)?;
            check_boundary(&options)?;
            let summary = index.load_summary();
            let snapshot = ResourceSnapshot::new(
                id.clone(),
                0,
                0,
                manifest.content_hash.clone(),
                format!("remote:{}:{}", manifest.checksum, manifest.byte_len),
                PARSER_VERSION,
                SystemTime::now(),
                ResourceSourceKind::Remote,
                false,
                ResourceStaleStatus::Fresh,
                index,
            )
            .with_rule_load_summary(Some(summary));
            return Ok(LoadedRemoteRuleSet {
                id: id.clone(),
                manifest,
                snapshot,
            });
        }
        check_boundary(&options)?;
        request.validators = ResourceValidators::default();
        result = fetcher
            .fetch(request)
            .await
            .map_err(RemoteResourceError::Fetch)?;
    }
    check_boundary(&options)?;
    let ResourceFetchResult::Modified(result) = result else {
        return Err(RemoteResourceError::UnexpectedNotModified);
    };
    validate_result(&result, options.max_bytes)?;

    let index = parse_rule_content(&result.body, format, resource, options.rule_limits)?;
    check_boundary(&options)?;
    let sha256_hex = format!("{:x}", Sha256::digest(&result.body));
    let manifest = RemoteResourceManifest {
        manifest_version: MANIFEST_VERSION,
        resource_id: id.clone(),
        format,
        byte_len: result.body.len(),
        checksum: result.checksum,
        content_hash: Arc::from(deterministic_hash(&result.body)),
        modified_at_unix_nanos: result.modified_at.and_then(unix_nanos),
        parser_version: PARSER_VERSION,
        source_identity: Some(source_identity(resource)),
        validator_scope: fetcher.validator_scope().map(str::to_owned),
        validators: result.validators.clone(),
    };
    persist_content(&options.content_path, &result)?;
    persist_manifest(&options.manifest_path, &manifest)?;
    let cache_key = binary_cache_key(&sha256_hex, format, resource, options.rule_limits);
    persist_compiled_cache(&compiled_cache_path(&options), &index, &cache_key);
    check_boundary(&options)?;

    let summary = index.load_summary();
    let source_fingerprint = format!("remote:{}:{}", result.checksum, result.body.len());
    let snapshot = ResourceSnapshot::new(
        id.clone(),
        0,
        0,
        manifest.content_hash.clone(),
        source_fingerprint,
        PARSER_VERSION,
        result.modified_at.unwrap_or_else(SystemTime::now),
        ResourceSourceKind::Remote,
        false,
        ResourceStaleStatus::Fresh,
        index,
    )
    .with_rule_load_summary(Some(summary));
    Ok(LoadedRemoteRuleSet {
        id: id.clone(),
        manifest,
        snapshot,
    })
}

/// 从上一轮成功原子落盘的 content/manifest pair 恢复 remote rule-set。
///
/// 恢复路径先用 64 KiB 流式缓冲核验内容哈希并优先加载预编译二进制缓存（命中时跳过整份
/// 原始文件读入与解析）；若缓存缺失、版本变化或损坏，则透明回退到解析原始内容并补写缓存。
pub fn restore_remote_rule_set(
    resource: &ResolvedRuleSet,
    options: RemoteResourceOptions,
) -> Result<LoadedRemoteRuleSet, RemoteResourceError> {
    let VerifiedPairMeta {
        manifest,
        sha256_hex,
        modified_at,
    } = read_verified_pair_streaming(resource, &options)?;
    let cache_key = binary_cache_key(&sha256_hex, manifest.format, resource, options.rule_limits);
    let compiled_path = compiled_cache_path(&options);
    let index = match load_compiled_cache(&compiled_path, &cache_key, options.max_bytes) {
        Some(index) => index,
        None => {
            let content =
                read_persisted_file(&options.content_path, options.max_bytes, "content_read")?;
            let index =
                parse_rule_content(&content, manifest.format, resource, options.rule_limits)?;
            drop(content);
            persist_compiled_cache(&compiled_path, &index, &cache_key);
            index
        }
    };
    let summary = index.load_summary();
    let snapshot = ResourceSnapshot::new(
        manifest.resource_id.clone(),
        0,
        0,
        Arc::clone(&manifest.content_hash),
        format!("remote:{}:{}", manifest.checksum, manifest.byte_len),
        PARSER_VERSION,
        modified_at.unwrap_or_else(SystemTime::now),
        ResourceSourceKind::Remote,
        false,
        ResourceStaleStatus::Fresh,
        index,
    )
    .with_rule_load_summary(Some(summary));
    Ok(LoadedRemoteRuleSet {
        id: manifest.resource_id.clone(),
        manifest,
        snapshot,
    })
}

/// 已通过身份、格式、parser 版本、长度与内容 hash 流式核验的本地元数据。
struct VerifiedPairMeta {
    manifest: RemoteResourceManifest,
    sha256_hex: String,
    modified_at: Option<SystemTime>,
}

/// 以 64 KiB 流式缓冲核验本地 content/manifest pair，不把完整规则原文读入堆。
fn read_verified_pair_streaming(
    resource: &ResolvedRuleSet,
    options: &RemoteResourceOptions,
) -> Result<VerifiedPairMeta, RemoteResourceError> {
    let (id, format) = match resource {
        ResolvedRuleSet::Remote {
            id, format, url, ..
        } => {
            validate_url(url)?;
            (id, *format)
        }
        ResolvedRuleSet::Const { .. } => {
            return Err(RemoteResourceError::UnsupportedSource { kind: "const" });
        }
        ResolvedRuleSet::File { .. } => {
            return Err(RemoteResourceError::UnsupportedSource { kind: "file" });
        }
    };
    validate_options(options)?;
    check_boundary(options)?;

    let manifest_bytes =
        read_persisted_file(&options.manifest_path, MAX_MANIFEST_BYTES, "manifest_read")?;
    let persisted: PersistedManifest = yaml_serde::from_slice(&manifest_bytes)
        .map_err(|_| RemoteResourceError::ManifestInvalid)?;
    let (content_len, content_hash, sha256_hex) =
        stream_hash_persisted_file(&options.content_path, options.max_bytes, "content_read")?;
    check_boundary(options)?;

    if !matches!(persisted.manifest_version, 1 | MANIFEST_VERSION)
        || persisted.resource_id != id.as_str()
        || persisted.byte_len != content_len
        || persisted.parser_version != PARSER_VERSION
        || persisted.format != format_name(format)
        || persisted.content_hash != content_hash
        || (persisted.manifest_version == MANIFEST_VERSION && persisted.source_identity.is_none())
        || persisted
            .source_identity
            .as_ref()
            .is_some_and(|identity| identity != &source_identity(resource))
    {
        return Err(RemoteResourceError::ManifestMismatch);
    }
    let modified_at = persisted
        .modified_at_unix_nanos
        .map(|nanos| {
            u64::try_from(nanos)
                .ok()
                .and_then(|nanos| UNIX_EPOCH.checked_add(Duration::from_nanos(nanos)))
                .ok_or(RemoteResourceError::ManifestInvalid)
        })
        .transpose()?;
    let manifest = RemoteResourceManifest {
        manifest_version: persisted.manifest_version,
        resource_id: id.clone(),
        format,
        byte_len: persisted.byte_len,
        checksum: persisted.checksum,
        content_hash: Arc::from(persisted.content_hash),
        modified_at_unix_nanos: persisted.modified_at_unix_nanos,
        parser_version: PARSER_VERSION,
        source_identity: persisted.source_identity,
        validator_scope: persisted.validator_scope,
        validators: ResourceValidators {
            etag: persisted.etag.map(Arc::from),
            last_modified: persisted.last_modified.map(Arc::from),
        },
    };
    manifest
        .validators
        .validate()
        .map_err(|_| RemoteResourceError::ManifestInvalid)?;
    Ok(VerifiedPairMeta {
        manifest,
        sha256_hex,
        modified_at,
    })
}

fn binary_cache_key<'a>(
    sha256_hex: &'a str,
    format: RuleSetFormat,
    resource: &'a ResolvedRuleSet,
    limits: RuleLimits,
) -> RuleBinaryCacheKey<'a> {
    let selection = match format {
        RuleSetFormat::Dat => DatSelection::Only(resource.selectors()),
        RuleSetFormat::Json | RuleSetFormat::Clash => DatSelection::All,
    };
    RuleBinaryCacheKey {
        source_hash: sha256_hex,
        format,
        limits,
        selection,
    }
}

fn compiled_cache_path(options: &RemoteResourceOptions) -> PathBuf {
    let candidate = options.manifest_path.with_extension("compiled");
    if candidate != options.manifest_path && candidate != options.content_path {
        candidate
    } else {
        let mut fallback = options.manifest_path.as_os_str().to_os_string();
        fallback.push(".compiled");
        PathBuf::from(fallback)
    }
}

/// 读取并校验预编译二进制缓存；缺失、超限、校验失败或格式升级时静默回退到常规解析。
pub(crate) fn load_compiled_cache(
    path: &Path,
    key: &RuleBinaryCacheKey<'_>,
    max_input_bytes: usize,
) -> Option<RuleIndex> {
    let max_bytes = max_input_bytes.max(MIN_COMPILED_CACHE_MAX_BYTES);
    let metadata = fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return None;
    }
    let byte_len = usize::try_from(metadata.len()).ok()?;
    if byte_len > max_bytes {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.len() != byte_len {
        return None;
    }
    RuleIndex::decode_binary(&bytes, key)
}

/// 尽力而为原子写入预编译二进制缓存；写盘失败不影响主链路加载或刷新成功。
pub(crate) fn persist_compiled_cache(path: &Path, index: &RuleIndex, key: &RuleBinaryCacheKey<'_>) {
    let Some(encoded) = index.encode_binary(key) else {
        return;
    };
    let _ = atomic_write(path, &encoded, "compiled_cache");
}

/// 使用 64 KiB 固定缓冲流式计算文件长度、FNV-1a 兼容哈希与 SHA-256 摘要，避免整文件读入内存。
fn stream_hash_persisted_file(
    path: &Path,
    max_bytes: usize,
    operation: &'static str,
) -> Result<(usize, String, String), RemoteResourceError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|source| RemoteResourceError::Persistence { operation, source })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(RemoteResourceError::ManifestInvalid);
    }
    let expected_len = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
    if expected_len > max_bytes {
        return Err(RemoteResourceError::TooLarge {
            actual: expected_len,
            max: max_bytes,
        });
    }
    let mut file = File::open(path)
        .map_err(|source| RemoteResourceError::Persistence { operation, source })?;
    let mut buf = [0_u8; STREAM_HASH_BUFFER_BYTES];
    let mut total = 0_usize;
    let mut fnv = 0xcbf29ce484222325_u64;
    let mut sha = Sha256::new();
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|source| RemoteResourceError::Persistence { operation, source })?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read);
        if total > max_bytes {
            return Err(RemoteResourceError::TooLarge {
                actual: total,
                max: max_bytes,
            });
        }
        let chunk = &buf[..read];
        for &byte in chunk {
            fnv ^= u64::from(byte);
            fnv = fnv.wrapping_mul(0x100000001b3_u64);
        }
        sha.update(chunk);
    }
    if total != expected_len {
        return Err(RemoteResourceError::ManifestInvalid);
    }
    Ok((
        total,
        format!("{fnv:016x}"),
        format!("{:x}", sha.finalize()),
    ))
}

/// remote 规则内容的唯一解析入口；dat 只编译资源声明引用的 selector。
fn parse_rule_content(
    content: &[u8],
    format: RuleSetFormat,
    resource: &ResolvedRuleSet,
    limits: RuleLimits,
) -> Result<RuleIndex, RemoteResourceError> {
    #[cfg(test)]
    tests::record_parse();
    match format {
        RuleSetFormat::Dat => RuleIndex::parse_bytes_with_limits(
            content,
            format,
            limits,
            DatSelection::Only(resource.selectors()),
        ),
        RuleSetFormat::Json | RuleSetFormat::Clash => {
            let text =
                std::str::from_utf8(content).map_err(|_| RemoteResourceError::InvalidUtf8)?;
            RuleIndex::parse_with_limits(text, format, limits)
        }
    }
    .map_err(|source| RemoteResourceError::Parse { source, limits })
}

/// 只保存定长身份摘要，不将 URL 或代理标识写入 manifest；adapter scope 隔离配置代际。
fn source_identity(resource: &ResolvedRuleSet) -> String {
    let mut hasher = Sha256::new();
    if let ResolvedRuleSet::Remote {
        id,
        url,
        proxy,
        format,
        ..
    } = resource
    {
        for part in [
            id.as_str(),
            url.as_str(),
            proxy.as_ref().map_or("", ConfigId::as_str),
            format_name(*format),
            PARSER_VERSION,
        ] {
            hasher.update((part.len() as u64).to_be_bytes());
            hasher.update(part.as_bytes());
        }
    }
    format!("{:x}", hasher.finalize())
}

fn validate_url(url: &Url) -> Result<(), RemoteResourceError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(RemoteResourceError::UnsupportedScheme);
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(RemoteResourceError::MissingHost);
    }
    if url.username() != "" || url.password().is_some() || url.fragment().is_some() {
        return Err(RemoteResourceError::UnsafeUrl);
    }
    Ok(())
}

fn validate_options(options: &RemoteResourceOptions) -> Result<(), RemoteResourceError> {
    if options.max_bytes == 0 || options.rule_limits.max_input_bytes == 0 {
        return Err(RemoteResourceError::ZeroMaxBytes);
    }
    if options.content_path.as_os_str().is_empty()
        || options.manifest_path.as_os_str().is_empty()
        || options.content_path == options.manifest_path
    {
        return Err(RemoteResourceError::InvalidPersistencePaths);
    }
    Ok(())
}

fn check_boundary(options: &RemoteResourceOptions) -> Result<(), RemoteResourceError> {
    if options.cancellation.is_cancelled() {
        return Err(RemoteResourceError::Cancelled {
            reason: options
                .cancellation
                .reason()
                .unwrap_or(CancelReason::Shutdown),
        });
    }
    if options.deadline.is_expired(Instant::now()) {
        return Err(RemoteResourceError::DeadlineExceeded);
    }
    Ok(())
}

fn validate_result(result: &ResourceContent, max_bytes: usize) -> Result<(), RemoteResourceError> {
    if result.body.len() > max_bytes {
        return Err(RemoteResourceError::TooLarge {
            actual: result.body.len(),
            max: max_bytes,
        });
    }
    result
        .validators
        .validate()
        .map_err(RemoteResourceError::Fetch)
}

fn persist_content(path: &Path, result: &ResourceContent) -> Result<(), RemoteResourceError> {
    atomic_write(path, &result.body, "content")
}

fn persist_manifest(
    path: &Path,
    manifest: &RemoteResourceManifest,
) -> Result<(), RemoteResourceError> {
    let persisted = PersistedManifest {
        manifest_version: manifest.manifest_version,
        resource_id: manifest.resource_id.as_str().to_owned(),
        format: format_name(manifest.format).to_owned(),
        byte_len: manifest.byte_len,
        checksum: manifest.checksum,
        content_hash: manifest.content_hash.to_string(),
        modified_at_unix_nanos: manifest.modified_at_unix_nanos,
        parser_version: manifest.parser_version.to_owned(),
        source_identity: manifest.source_identity.clone(),
        validator_scope: manifest.validator_scope.clone(),
        etag: manifest.validators.etag.as_deref().map(str::to_owned),
        last_modified: manifest
            .validators
            .last_modified
            .as_deref()
            .map(str::to_owned),
    };
    let text = yaml_serde::to_string(&persisted)
        .map_err(|_| RemoteResourceError::ManifestSerialization)?;
    atomic_write(path, text.as_bytes(), "manifest")
}

fn read_persisted_file(
    path: &Path,
    max_bytes: usize,
    operation: &'static str,
) -> Result<Vec<u8>, RemoteResourceError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|source| RemoteResourceError::Persistence { operation, source })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(RemoteResourceError::ManifestInvalid);
    }
    let byte_len = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
    if byte_len > max_bytes {
        return Err(RemoteResourceError::TooLarge {
            actual: byte_len,
            max: max_bytes,
        });
    }
    let bytes =
        fs::read(path).map_err(|source| RemoteResourceError::Persistence { operation, source })?;
    if bytes.len() != byte_len {
        return Err(RemoteResourceError::ManifestInvalid);
    }
    Ok(bytes)
}

const fn format_name(format: RuleSetFormat) -> &'static str {
    match format {
        RuleSetFormat::Json => "json",
        RuleSetFormat::Clash => "clash",
        RuleSetFormat::Dat => "dat",
    }
}

fn atomic_write(
    path: &Path,
    bytes: &[u8],
    operation: &'static str,
) -> Result<(), RemoteResourceError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|source| RemoteResourceError::Persistence { operation, source })?;
    let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp_path = path.with_extension(format!("tmp-{}-{}", std::process::id(), sequence));
    let result = (|| {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp_path)
            .map_err(|source| RemoteResourceError::Persistence { operation, source })?;
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(|source| RemoteResourceError::Persistence { operation, source })?;
        fs::rename(&temp_path, path)
            .map_err(|source| RemoteResourceError::Persistence { operation, source })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

fn unix_nanos(time: SystemTime) -> Option<u128> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_nanos())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::ports::{PortErrorClass, PortFuture};

    thread_local! {
        /// 当前测试线程内 `parse_rule_content` 的调用次数；tokio 测试默认单线程运行。
        static PARSE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(super) fn record_parse() {
        PARSE_COUNT.with(|count| count.set(count.get() + 1));
    }

    struct FakeFetcher {
        body: Arc<[u8]>,
        calls: Arc<AtomicUsize>,
    }

    impl ResourceFetcher for FakeFetcher {
        fn fetch(
            &self,
            _request: ResourceFetchRequest,
        ) -> PortFuture<'_, Result<ResourceFetchResult, PortError>> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let body = Arc::clone(&self.body);
            Box::pin(async move {
                Ok(ResourceFetchResult::Modified(ResourceContent {
                    body,
                    checksum: 42,
                    modified_at: Some(SystemTime::UNIX_EPOCH),
                    validators: ResourceValidators::default(),
                }))
            })
        }
    }

    fn remote(format: RuleSetFormat, url: &str) -> ResolvedRuleSet {
        ResolvedRuleSet::Remote {
            // dat 夹具只含 `cn`；按需加载要求资源声明被引用的 selector。
            selectors: if matches!(format, RuleSetFormat::Dat) {
                std::collections::BTreeSet::from(["cn".to_owned()])
            } else {
                Default::default()
            },
            id: ConfigId::new("remote-rules").unwrap(),
            format,
            url: Url::parse(url).unwrap(),
            proxy: None,
            auto_update: false,
            update_interval: None,
        }
    }

    fn options(root: &Path) -> RemoteResourceOptions {
        RemoteResourceOptions::new(
            1024,
            root.join("rules.txt"),
            root.join("rules.manifest"),
            Deadline::new(Instant::now() + Duration::from_secs(5)),
            Cancellation::new(),
        )
    }

    struct ConditionalFetcher {
        scope: &'static str,
        replies: std::sync::Mutex<std::collections::VecDeque<ResourceFetchResult>>,
        requests: std::sync::Mutex<Vec<ResourceFetchRequest>>,
        corrupt_on_304: Option<PathBuf>,
        delay: Duration,
    }

    impl ConditionalFetcher {
        fn new(scope: &'static str, replies: Vec<ResourceFetchResult>) -> Self {
            Self {
                scope,
                replies: std::sync::Mutex::new(replies.into()),
                requests: Default::default(),
                corrupt_on_304: None,
                delay: Duration::ZERO,
            }
        }
    }

    impl ResourceFetcher for ConditionalFetcher {
        fn validator_scope(&self) -> Option<&str> {
            Some(self.scope)
        }

        fn fetch(
            &self,
            request: ResourceFetchRequest,
        ) -> PortFuture<'_, Result<ResourceFetchResult, PortError>> {
            self.requests.lock().unwrap().push(request);
            let response = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected fetch");
            Box::pin(async move {
                if !self.delay.is_zero() {
                    tokio::time::sleep(self.delay).await;
                }
                if matches!(response, ResourceFetchResult::NotModified(_))
                    && let Some(path) = &self.corrupt_on_304
                {
                    fs::write(path, b"corrupt").unwrap();
                }
                Ok(response)
            })
        }
    }

    fn conditional_root() -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("_fluxdns/tests/resources")
            .join(format!(
                "{}-{}",
                std::process::id(),
                TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn modified(body: &'static [u8]) -> ResourceFetchResult {
        ResourceFetchResult::Modified(ResourceContent {
            body: Arc::from(body),
            checksum: 42,
            modified_at: None,
            validators: ResourceValidators {
                etag: Some(Arc::from("\"private-validator\"")),
                last_modified: None,
            },
        })
    }

    fn unchanged() -> ResourceFetchResult {
        ResourceFetchResult::NotModified(ResourceValidators::default())
    }

    /// 只含 selector `cn`（full: example.test）的最小 GeoSiteList。
    const CN_ONLY_DAT: &[u8] = b"\x0a\x16\x0a\x02CN\x12\x10\x08\x03\x12\x0cexample.test";

    fn take_parse_count() -> usize {
        PARSE_COUNT.with(|count| count.replace(0))
    }

    #[tokio::test]
    async fn each_refresh_parses_rule_content_exactly_once() {
        let root = conditional_root();
        let resource = remote(RuleSetFormat::Clash, "https://rules.example.test/rules");
        let fetcher = ConditionalFetcher::new(
            "same",
            vec![
                modified(b"DOMAIN-SUFFIX,old.test\n"),
                unchanged(),
                modified(b"DOMAIN-SUFFIX,new.test\n"),
            ],
        );
        fetch_remote_rule_set(&fetcher, &resource, options(&root))
            .await
            .unwrap();
        take_parse_count();

        // 304：优先命中磁盘预编译二进制缓存（0 次原始文本解析），无需重复解析大体积原文。
        let unchanged = fetch_remote_rule_set(&fetcher, &resource, options(&root))
            .await
            .unwrap();
        assert_eq!(take_parse_count(), 0);
        assert_eq!(unchanged.index().suffix_count(), 1);

        // 破坏预编译缓存后，restore 应透明回退到解析原始内容并重新生成缓存。
        let compiled_path = root.join("rules.compiled");
        assert!(compiled_path.is_file());
        std::fs::write(&compiled_path, b"corrupted-binary-cache").unwrap();
        let restored_after_corrupt = restore_remote_rule_set(&resource, options(&root)).unwrap();
        assert_eq!(take_parse_count(), 1);
        assert_eq!(restored_after_corrupt.index().suffix_count(), 1);

        // 缓存重建后，再次 restore 直接命中预编译缓存（0 次解析）。
        let restored_from_cache = restore_remote_rule_set(&resource, options(&root)).unwrap();
        assert_eq!(take_parse_count(), 0);
        assert_eq!(restored_from_cache.index(), restored_after_corrupt.index());

        // 200：旧内容不再为取验证器而解析，只解析新 body。
        let replaced = fetch_remote_rule_set(&fetcher, &resource, options(&root))
            .await
            .unwrap();
        assert_eq!(take_parse_count(), 1);
        assert_ne!(
            unchanged.snapshot().content_hash(),
            replaced.snapshot().content_hash()
        );
        let requests = fetcher.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(!requests[1].validators.is_empty());
        assert!(!requests[2].validators.is_empty());
    }

    #[tokio::test]
    async fn not_modified_parse_failure_returns_without_unconditional_retry() {
        let root = conditional_root();
        let initial = remote(RuleSetFormat::Dat, "https://rules.example.test/geosite.dat");
        let first = ConditionalFetcher::new("same", vec![modified(CN_ONLY_DAT)]);
        fetch_remote_rule_set(&first, &initial, options(&root))
            .await
            .unwrap();

        // selector 引用不进入源身份，旧验证器仍有效；304 后本地内容缺少新引用的
        // selector，重新下载同一字节也会失败，因此直接返回解析错误。
        let ResolvedRuleSet::Remote {
            id,
            format,
            url,
            proxy,
            auto_update,
            update_interval,
            ..
        } = initial
        else {
            unreachable!()
        };
        let extended = ResolvedRuleSet::Remote {
            id,
            format,
            url,
            proxy,
            auto_update,
            update_interval,
            selectors: ["cn".to_owned(), "gfw".to_owned()].into(),
        };
        let fetcher = ConditionalFetcher::new("same", vec![unchanged()]);
        let error = fetch_remote_rule_set(&fetcher, &extended, options(&root))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            RemoteResourceError::Parse {
                source: crate::resource::RuleParseError::DatSelectorNotFound { .. },
                ..
            }
        ));
        let requests = fetcher.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].validators.is_empty());
    }

    #[tokio::test]
    async fn not_modified_reuses_verified_content_without_changing_content_identity() {
        let root = conditional_root();
        let resource = remote(RuleSetFormat::Clash, "https://rules.example.test/private");
        let fetcher = ConditionalFetcher::new(
            "first",
            vec![modified(b"DOMAIN-SUFFIX,example.test\n"), unchanged()],
        );
        let first = fetch_remote_rule_set(&fetcher, &resource, options(&root))
            .await
            .unwrap();
        let before = fs::read(root.join("rules.txt")).unwrap();
        let second = fetch_remote_rule_set(&fetcher, &resource, options(&root))
            .await
            .unwrap();
        assert_eq!(
            first.snapshot().content_hash(),
            second.snapshot().content_hash()
        );
        assert_eq!(before, fs::read(root.join("rules.txt")).unwrap());
        assert!(!second.snapshot().used_fallback());
        assert!(second.snapshot().fetched_at() >= first.snapshot().fetched_at());
        let requests = fetcher.requests.lock().unwrap();
        assert!(requests[0].validators.is_empty());
        assert_eq!(
            requests[1].validators.etag.as_deref(),
            Some("\"private-validator\"")
        );
        assert!(!format!("{second:?}").contains("private-validator"));
    }

    #[tokio::test]
    async fn missing_or_changed_local_pair_forces_one_unconditional_retry() {
        for corrupt_during_fetch in [false, true] {
            let root = conditional_root();
            let resource = remote(RuleSetFormat::Clash, "https://rules.example.test/rules");
            let initial =
                ConditionalFetcher::new("same", vec![modified(b"DOMAIN-SUFFIX,old.test\n")]);
            fetch_remote_rule_set(&initial, &resource, options(&root))
                .await
                .unwrap();
            let mut fetcher = ConditionalFetcher::new(
                "same",
                vec![unchanged(), modified(b"DOMAIN-SUFFIX,new.test\n")],
            );
            if corrupt_during_fetch {
                fetcher.corrupt_on_304 = Some(root.join("rules.txt"));
            } else {
                fs::remove_file(root.join("rules.txt")).unwrap();
            }
            let loaded = fetch_remote_rule_set(&fetcher, &resource, options(&root))
                .await
                .unwrap();
            assert_eq!(loaded.index().suffix_count(), 1);
            let requests = fetcher.requests.lock().unwrap();
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[0].validators.is_empty(), !corrupt_during_fetch);
            assert!(requests[1].validators.is_empty());
            assert_eq!(requests[0].deadline.at(), requests[1].deadline.at());
            assert_eq!(
                fs::read(root.join("rules.txt")).unwrap(),
                b"DOMAIN-SUFFIX,new.test\n"
            );
        }
    }

    #[tokio::test]
    async fn url_or_adapter_generation_change_does_not_reuse_old_validators() {
        for change_url in [false, true] {
            let root = conditional_root();
            let original = remote(RuleSetFormat::Clash, "https://rules.example.test/original");
            let first = ConditionalFetcher::new(
                "generation-a",
                vec![modified(b"DOMAIN-SUFFIX,old.test\n")],
            );
            fetch_remote_rule_set(&first, &original, options(&root))
                .await
                .unwrap();
            let next = if change_url {
                remote(RuleSetFormat::Clash, "https://rules.example.test/new")
            } else {
                original
            };
            let fetcher = ConditionalFetcher::new(
                if change_url {
                    "generation-a"
                } else {
                    "generation-b"
                },
                vec![modified(b"DOMAIN-SUFFIX,new.test\n")],
            );
            fetch_remote_rule_set(&fetcher, &next, options(&root))
                .await
                .unwrap();
            assert!(fetcher.requests.lock().unwrap()[0].validators.is_empty());
        }
    }

    #[tokio::test]
    async fn invalid_new_content_or_repeated_304_cannot_replace_a_valid_snapshot() {
        let root = conditional_root();
        let resource = remote(RuleSetFormat::Json, "https://rules.example.test/rules");
        let first = ConditionalFetcher::new(
            "same",
            vec![modified(
                b"{\"version\":2,\"rules\":[{\"domain_suffix\":\"example.test\"}]}",
            )],
        );
        fetch_remote_rule_set(&first, &resource, options(&root))
            .await
            .unwrap();
        let before = fs::read(root.join("rules.txt")).unwrap();
        let manifest = fs::read(root.join("rules.manifest")).unwrap();
        let invalid = ConditionalFetcher::new("same", vec![modified(b"invalid json")]);
        assert!(
            fetch_remote_rule_set(&invalid, &resource, options(&root))
                .await
                .is_err()
        );
        assert_eq!(before, fs::read(root.join("rules.txt")).unwrap());
        assert_eq!(manifest, fs::read(root.join("rules.manifest")).unwrap());
        let repeated = ConditionalFetcher::new("other-generation", vec![unchanged(), unchanged()]);
        assert!(matches!(
            fetch_remote_rule_set(&repeated, &resource, options(&root)).await,
            Err(RemoteResourceError::UnexpectedNotModified),
        ));
        assert_eq!(repeated.requests.lock().unwrap().len(), 2);
        assert_eq!(manifest, fs::read(root.join("rules.manifest")).unwrap());
    }

    #[tokio::test]
    async fn conditional_retry_never_receives_a_fresh_deadline() {
        let root = conditional_root();
        let mut fetcher = ConditionalFetcher::new("same", vec![unchanged()]);
        fetcher.delay = Duration::from_millis(20);
        let mut options = options(&root);
        options.deadline = Deadline::new(Instant::now() + Duration::from_millis(5));
        assert!(matches!(
            fetch_remote_rule_set(
                &fetcher,
                &remote(RuleSetFormat::Clash, "https://rules.example.test/rules"),
                options
            )
            .await,
            Err(RemoteResourceError::DeadlineExceeded),
        ));
        assert!(fetcher.requests.lock().unwrap().len() <= 1);
    }

    #[tokio::test]
    async fn cancellation_after_304_prevents_unconditional_retry() {
        let root = conditional_root();
        let mut fetcher = ConditionalFetcher::new("same", vec![unchanged()]);
        fetcher.delay = Duration::from_millis(20);
        let options = options(&root);
        let cancellation = options.cancellation.clone();
        let cancel = async {
            tokio::time::sleep(Duration::from_millis(5)).await;
            cancellation.cancel(CancelReason::Shutdown);
        };
        let resource = remote(RuleSetFormat::Clash, "https://rules.example.test/rules");
        let (result, ()) =
            tokio::join!(fetch_remote_rule_set(&fetcher, &resource, options), cancel,);
        assert!(matches!(
            result,
            Err(RemoteResourceError::Cancelled {
                reason: CancelReason::Shutdown
            })
        ));
        assert_eq!(fetcher.requests.lock().unwrap().len(), 1);
        assert!(!root.join("rules.manifest").exists());
    }

    #[tokio::test]
    async fn legacy_manifest_restores_but_cannot_supply_conditional_validators() {
        let root = conditional_root();
        let resource = remote(RuleSetFormat::Clash, "https://rules.example.test/rules");
        let first =
            ConditionalFetcher::new("same", vec![modified(b"DOMAIN-SUFFIX,example.test\n")]);
        fetch_remote_rule_set(&first, &resource, options(&root))
            .await
            .unwrap();
        let mut manifest: PersistedManifest =
            yaml_serde::from_slice(&fs::read(root.join("rules.manifest")).unwrap()).unwrap();
        manifest.manifest_version = 1;
        manifest.source_identity = None;
        manifest.validator_scope = None;
        manifest.etag = None;
        manifest.last_modified = None;
        fs::write(
            root.join("rules.manifest"),
            yaml_serde::to_string(&manifest).unwrap(),
        )
        .unwrap();
        assert!(
            !restore_remote_rule_set(&resource, options(&root))
                .unwrap()
                .snapshot()
                .used_fallback()
        );
        let next = ConditionalFetcher::new("same", vec![modified(b"DOMAIN-SUFFIX,example.test\n")]);
        fetch_remote_rule_set(&next, &resource, options(&root))
            .await
            .unwrap();
        assert!(next.requests.lock().unwrap()[0].validators.is_empty());
    }

    fn dat_fixture() -> Arc<[u8]> {
        let mut bytes = vec![
            0x0a, 0x16, 0x0a, 0x02, b'C', b'N', 0x12, 0x10, 0x08, 0x03, 0x12, 0x0c,
        ];
        bytes.extend_from_slice(b"example.test");
        Arc::from(bytes)
    }

    #[tokio::test]
    async fn dat_parse_diagnostic_retains_effective_rule_limits() {
        let root = conditional_root();
        let fetcher = FakeFetcher {
            body: dat_fixture(),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let mut options = options(&root);
        options.rule_limits = RuleLimits::default().with_max_rules(0);
        let resource = remote(
            RuleSetFormat::Dat,
            "https://rules.example.test/private?token=url-secret",
        );
        let diagnostic = fetch_remote_rule_set(&fetcher, &resource, options)
            .await
            .unwrap_err()
            .diagnostic();
        assert_eq!(diagnostic.stage, "resource_parse");
        assert_eq!(diagnostic.code, "RULE_TOO_MANY_RULES");
        assert!(diagnostic.message.contains("work.rule_set_max_rules=0"));
        assert!(
            !serde_json::to_string(&diagnostic)
                .unwrap()
                .contains("url-secret")
        );
        assert!(!root.join("rules.txt").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn persistence_diagnostics_keep_io_kind_but_not_source_text() {
        for (operation, stage) in [
            ("content_read", "resource_restore"),
            ("rename", "resource_persist"),
        ] {
            let error = RemoteResourceError::Persistence {
                operation,
                source: io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "private-path/token=secret-value",
                ),
            };
            let diagnostic = error.diagnostic();
            assert_eq!(diagnostic.stage, stage);
            assert_eq!(diagnostic.code, "RESOURCE_IO");
            assert!(diagnostic.message.contains("PermissionDenied"));
            let encoded = serde_json::to_string(&diagnostic).unwrap();
            assert!(!encoded.contains("private-path"));
            assert!(!encoded.contains("secret-value"));
        }
    }

    #[tokio::test]
    async fn fetches_valid_rule_set_and_persists_safe_metadata_atomically() {
        let root = std::env::temp_dir().join(format!(
            "fluxdns-remote-{}-{}",
            std::process::id(),
            TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let calls = Arc::new(AtomicUsize::new(0));
        let body: Arc<[u8]> = Arc::from(
            &b"{\"version\":2,\"rules\":[{\"domain_suffix\":\"example.test\",\"invert\":true}]}"[..],
        );
        let fetcher = FakeFetcher {
            body: Arc::clone(&body),
            calls: Arc::clone(&calls),
        };
        let loaded = fetch_remote_rule_set(
            &fetcher,
            &remote(RuleSetFormat::Json, "https://rules.example.test/private"),
            options(&root),
        )
        .await
        .unwrap();

        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(loaded.index().suffix_count(), 1);
        assert_eq!(loaded.manifest().byte_len(), body.len());
        assert_eq!(fs::read(root.join("rules.txt")).unwrap().len(), body.len());
        assert_eq!(loaded.manifest().parser_version(), "rule-index-v2");
        let manifest = fs::read_to_string(root.join("rules.manifest")).unwrap();
        assert!(manifest.contains("manifest_version: 2"));
        assert!(manifest.contains("parser_version: rule-index-v2"));
        assert!(manifest.contains("content_hash:"));
        assert!(!manifest.contains("rules.example.test"));
        assert!(!format!("{loaded:?}").contains("example.test"));
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn restores_a_valid_persisted_pair_as_a_fallback_snapshot() {
        let root = std::env::temp_dir().join(format!(
            "fluxdns-remote-restore-{}-{}",
            std::process::id(),
            TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let fetcher = FakeFetcher {
            body: Arc::from(&b"DOMAIN-SUFFIX,example.test\n"[..]),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let loaded = fetch_remote_rule_set(
            &fetcher,
            &remote(RuleSetFormat::Clash, "https://rules.example.test/private"),
            options(&root),
        )
        .await
        .unwrap();
        let restored = restore_remote_rule_set(
            &remote(RuleSetFormat::Clash, "https://rules.example.test/private"),
            options(&root),
        )
        .unwrap();

        assert_eq!(restored.id(), loaded.id());
        assert_eq!(
            restored.manifest().content_hash(),
            loaded.manifest().content_hash()
        );
        assert!(!restored.snapshot().used_fallback());
        assert_eq!(restored.index().suffix_count(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn rejects_tampered_or_mismatched_persisted_pairs() {
        let root = std::env::temp_dir().join(format!(
            "fluxdns-remote-restore-reject-{}-{}",
            std::process::id(),
            TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let fetcher = FakeFetcher {
            body: Arc::from(&b"DOMAIN-SUFFIX,example.test\n"[..]),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        fetch_remote_rule_set(
            &fetcher,
            &remote(RuleSetFormat::Clash, "https://rules.example.test/private"),
            options(&root),
        )
        .await
        .unwrap();

        fs::write(root.join("rules.txt"), b"DOMAIN-SUFFIX,changed.test\n").unwrap();
        assert!(matches!(
            restore_remote_rule_set(
                &remote(RuleSetFormat::Clash, "https://rules.example.test/private"),
                options(&root),
            ),
            Err(RemoteResourceError::ManifestMismatch)
        ));
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn rejects_invalid_boundaries_before_fetch() {
        let calls = Arc::new(AtomicUsize::new(0));
        let fetcher = FakeFetcher {
            body: Arc::from(&b"ignored"[..]),
            calls: Arc::clone(&calls),
        };
        let root = std::env::temp_dir().join("fluxdns-remote-boundary");
        let cancelled = options(&root);
        cancelled
            .cancellation
            .cancel(CancelReason::ClientDisconnected);
        assert!(matches!(
            fetch_remote_rule_set(
                &fetcher,
                &remote(RuleSetFormat::Clash, "https://rules.example.test/rules"),
                cancelled,
            )
            .await,
            Err(RemoteResourceError::Cancelled {
                reason: CancelReason::ClientDisconnected
            })
        ));
        assert_eq!(calls.load(Ordering::Relaxed), 0);

        assert!(matches!(
            fetch_remote_rule_set(
                &fetcher,
                &remote(
                    RuleSetFormat::Clash,
                    "https://user:password@rules.example.test/rules"
                ),
                options(&root),
            )
            .await,
            Err(RemoteResourceError::UnsafeUrl)
        ));

        let mut zero_bytes = options(&root);
        zero_bytes.max_bytes = 0;
        assert!(matches!(
            fetch_remote_rule_set(
                &fetcher,
                &remote(RuleSetFormat::Clash, "https://rules.example.test/rules"),
                zero_bytes,
            )
            .await,
            Err(RemoteResourceError::ZeroMaxBytes)
        ));

        let expired = RemoteResourceOptions::new(
            1024,
            root.join("rules.txt"),
            root.join("rules.manifest"),
            Deadline::new(Instant::now() - Duration::from_secs(1)),
            Cancellation::new(),
        );
        assert!(matches!(
            fetch_remote_rule_set(
                &fetcher,
                &remote(RuleSetFormat::Clash, "ftp://rules.example.test/rules"),
                expired,
            )
            .await,
            Err(RemoteResourceError::UnsupportedScheme)
        ));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn rejects_oversize_and_invalid_utf8_then_persists_dat() {
        let root = std::env::temp_dir().join(format!(
            "fluxdns-remote-reject-{}",
            TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let fetcher = FakeFetcher {
            body: Arc::from([0xff, 0xfe]),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let mut bounded = options(&root);
        bounded.max_bytes = 1;
        assert!(matches!(
            fetch_remote_rule_set(
                &fetcher,
                &remote(RuleSetFormat::Json, "https://rules.example.test/rules"),
                bounded,
            )
            .await,
            Err(RemoteResourceError::TooLarge { actual: 2, max: 1 })
        ));

        let mut utf8 = options(&root);
        utf8.max_bytes = 2;
        assert!(matches!(
            fetch_remote_rule_set(
                &fetcher,
                &remote(RuleSetFormat::Json, "https://rules.example.test/rules"),
                utf8,
            )
            .await,
            Err(RemoteResourceError::InvalidUtf8)
        ));

        let valid = FakeFetcher {
            body: dat_fixture(),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let resource = remote(RuleSetFormat::Dat, "https://rules.example.test/rules");
        let loaded = fetch_remote_rule_set(&valid, &resource, options(&root))
            .await
            .unwrap();
        assert!(loaded.index().selector("cn").is_some());
        let restored = restore_remote_rule_set(&resource, options(&root)).unwrap();
        assert!(restored.index().selector("cn").is_some());
        assert!(root.join("rules.txt").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn debug_and_error_do_not_include_url_or_body() {
        let error = RemoteResourceError::Fetch(PortError::new(
            PortErrorClass::Unavailable,
            "resource_fetch",
        ));
        let debug = format!("{error:?}");
        assert!(!debug.contains("rules.example"));
        assert!(!debug.contains("private-body"));
    }
}
