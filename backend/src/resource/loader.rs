//! Hosts 资源的有界 const/file loader。

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::config::hash::deterministic_hash;
use crate::config::model::HostsFormat;
use crate::config::resolve::{ConfigId, ResolvedHostsResource, ResolvedRuleSet};

use super::remote::{load_compiled_cache, persist_compiled_cache};
use super::rules::RuleBinaryCacheKey;
use super::{
    DatSelection, HostsIndex, HostsLimits, HostsParseError, RuleIndex, RuleLimits, RuleParseError,
};

const MAX_STABLE_READ_ATTEMPTS: usize = 2;
const STREAM_HASH_BUFFER_BYTES: usize = 64 * 1024;
const HOSTS_PARSER_VERSION: &str = "hosts-index-v1";
const RULE_PARSER_VERSION: &str = "rule-index-v2";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileFingerprint {
    byte_len: u64,
    modified_unix_nanos: Option<u128>,
}

impl FileFingerprint {
    pub const fn byte_len(self) -> u64 {
        self.byte_len
    }

    pub const fn modified_unix_nanos(self) -> Option<u128> {
        self.modified_unix_nanos
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResourceSource {
    Const,
    File {
        path: PathBuf,
        fingerprint: FileFingerprint,
    },
}

#[derive(Clone, Debug)]
pub struct LoadedHostsResource {
    id: ConfigId,
    source: ResourceSource,
    content_hash: String,
    fetched_at: SystemTime,
    index: HostsIndex,
}

#[derive(Clone, Debug)]
pub struct LoadedRuleSetResource {
    id: ConfigId,
    source: ResourceSource,
    content_hash: String,
    fetched_at: SystemTime,
    index: RuleIndex,
}

impl LoadedRuleSetResource {
    pub fn id(&self) -> &ConfigId {
        &self.id
    }

    pub fn source(&self) -> &ResourceSource {
        &self.source
    }

    pub fn index(&self) -> &RuleIndex {
        &self.index
    }

    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }

    pub const fn fetched_at(&self) -> SystemTime {
        self.fetched_at
    }

    pub const fn parser_version(&self) -> &'static str {
        RULE_PARSER_VERSION
    }
}

impl LoadedHostsResource {
    pub fn id(&self) -> &ConfigId {
        &self.id
    }

    pub fn source(&self) -> &ResourceSource {
        &self.source
    }

    pub fn index(&self) -> &HostsIndex {
        &self.index
    }

    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }

    pub const fn fetched_at(&self) -> SystemTime {
        self.fetched_at
    }

    pub const fn parser_version(&self) -> &'static str {
        HOSTS_PARSER_VERSION
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum ResourceLoadError {
    #[error("resource `{resource}` uses unsupported hosts format")]
    UnsupportedFormat { resource: String },
    #[error("resource `{resource}` file path is a symlink")]
    Symlink { resource: String },
    #[error("resource `{resource}` file could not be inspected")]
    Metadata {
        resource: String,
        kind: std::io::ErrorKind,
    },
    #[error("resource `{resource}` file could not be read")]
    Read {
        resource: String,
        kind: std::io::ErrorKind,
    },
    #[error("resource `{resource}` file changed while it was being read")]
    UnstableFile { resource: String },
    #[error("resource `{resource}` is not valid UTF-8")]
    InvalidUtf8 { resource: String },
    #[error("resource `{resource}` exceeds the configured size limit")]
    TooLarge { resource: String, max: usize },
    #[error("resource `{resource}` could not be parsed: {source}")]
    Parse {
        resource: String,
        #[source]
        source: HostsParseError,
        limits: Box<HostsLimits>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum RuleResourceLoadError {
    #[error("rule resource `{resource}` uses unsupported format")]
    UnsupportedFormat { resource: String },
    #[error("rule resource `{resource}` source `{kind}` is not supported")]
    UnsupportedSource {
        resource: String,
        kind: &'static str,
    },
    #[error("rule resource `{resource}` file path is a symlink")]
    Symlink { resource: String },
    #[error("rule resource `{resource}` file could not be inspected")]
    Metadata {
        resource: String,
        kind: std::io::ErrorKind,
    },
    #[error("rule resource `{resource}` file could not be read")]
    Read {
        resource: String,
        kind: std::io::ErrorKind,
    },
    #[error("rule resource `{resource}` file changed while it was being read")]
    UnstableFile { resource: String },
    #[error("rule resource `{resource}` is not valid UTF-8")]
    InvalidUtf8 { resource: String },
    #[error("rule resource `{resource}` exceeds the configured size limit")]
    TooLarge { resource: String, max: usize },
    #[error("rule resource `{resource}` could not be parsed: {source}")]
    Parse {
        resource: String,
        #[source]
        source: RuleParseError,
        limits: Box<RuleLimits>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StableReadError {
    Symlink,
    Metadata(std::io::ErrorKind),
    Read(std::io::ErrorKind),
    UnstableFile,
    TooLarge { max: usize },
}

pub fn load_hosts(
    resource: &ResolvedHostsResource,
    limits: HostsLimits,
) -> Result<LoadedHostsResource, ResourceLoadError> {
    let (id, format, source, bytes) = match resource {
        ResolvedHostsResource::Const { id, format, hosts } => (
            id,
            *format,
            ResourceSource::Const,
            hosts.as_bytes().to_vec(),
        ),
        ResolvedHostsResource::File {
            id, format, path, ..
        } => {
            let (bytes, fingerprint) = read_stable_file(path, limits.max_input_bytes)
                .map_err(|error| map_hosts_file_error(error, id))?;
            (
                id,
                *format,
                ResourceSource::File {
                    path: path.clone(),
                    fingerprint,
                },
                bytes,
            )
        }
    };
    let content_hash = deterministic_hash(&bytes);
    let fetched_at = SystemTime::now();

    if bytes.len() > limits.max_input_bytes {
        return Err(ResourceLoadError::TooLarge {
            resource: id.as_str().to_owned(),
            max: limits.max_input_bytes,
        });
    }
    let text = String::from_utf8(bytes).map_err(|_| ResourceLoadError::InvalidUtf8 {
        resource: id.as_str().to_owned(),
    })?;
    let index = match format {
        HostsFormat::Hosts => HostsIndex::parse_hosts_with_limits(&text, limits),
        HostsFormat::Json => HostsIndex::parse_json_with_limits(&text, limits),
    }
    .map_err(|source| ResourceLoadError::Parse {
        resource: id.as_str().to_owned(),
        source,
        limits: limits.into(),
    })?;

    Ok(LoadedHostsResource {
        id: id.clone(),
        source,
        content_hash,
        fetched_at,
        index,
    })
}

pub fn load_rule_set(
    resource: &ResolvedRuleSet,
    limits: RuleLimits,
) -> Result<LoadedRuleSetResource, RuleResourceLoadError> {
    load_rule_set_with_cache(resource, limits, None)
}

/// 加载 const/file 规则集；为 file 资源提供 `cache_dir` 时优先复用磁盘预编译二进制缓存，
/// 命中时仅用 64 KiB 缓冲流式核验文件摘要，避免 OpenWrt 等小内存设备重复加载并解析整份原文。
pub fn load_rule_set_with_cache(
    resource: &ResolvedRuleSet,
    limits: RuleLimits,
    cache_dir: Option<&Path>,
) -> Result<LoadedRuleSetResource, RuleResourceLoadError> {
    let fetched_at = SystemTime::now();
    if let (
        Some(cache_dir),
        ResolvedRuleSet::File {
            id, format, path, ..
        },
    ) = (cache_dir, resource)
    {
        let (fingerprint, content_hash, sha256_hex) =
            stream_hash_stable_file(path, limits.max_input_bytes)
                .map_err(|error| map_rule_file_error(error, id))?;
        let selection = match format {
            crate::config::model::RuleSetFormat::Dat => DatSelection::Only(resource.selectors()),
            crate::config::model::RuleSetFormat::Json
            | crate::config::model::RuleSetFormat::Clash => DatSelection::All,
        };
        let cache_key = RuleBinaryCacheKey {
            source_hash: &sha256_hex,
            format: *format,
            limits,
            selection,
        };
        let cache_path = cache_dir.join(format!("file-{}.compiled", id.as_str()));
        if let Some(index) = load_compiled_cache(&cache_path, &cache_key, limits.max_input_bytes) {
            return Ok(LoadedRuleSetResource {
                id: id.clone(),
                source: ResourceSource::File {
                    path: path.clone(),
                    fingerprint,
                },
                content_hash,
                fetched_at,
                index,
            });
        }
    }

    let (id, format, source, bytes) = match resource {
        ResolvedRuleSet::Const {
            id, format, rule, ..
        } => (id, *format, ResourceSource::Const, rule.as_bytes().to_vec()),
        ResolvedRuleSet::File {
            id, format, path, ..
        } => {
            let (bytes, fingerprint) = read_stable_file(path, limits.max_input_bytes)
                .map_err(|error| map_rule_file_error(error, id))?;
            (
                id,
                *format,
                ResourceSource::File {
                    path: path.clone(),
                    fingerprint,
                },
                bytes,
            )
        }
        ResolvedRuleSet::Remote { id, .. } => {
            return Err(RuleResourceLoadError::UnsupportedSource {
                resource: id.as_str().to_owned(),
                kind: "remote",
            });
        }
    };
    let content_hash = deterministic_hash(&bytes);

    if bytes.len() > limits.max_input_bytes {
        return Err(RuleResourceLoadError::TooLarge {
            resource: id.as_str().to_owned(),
            max: limits.max_input_bytes,
        });
    }
    let sha256_hex = cache_dir
        .filter(|_| matches!(source, ResourceSource::File { .. }))
        .map(|_| format!("{:x}", Sha256::digest(&bytes)));
    let index = match format {
        crate::config::model::RuleSetFormat::Dat => RuleIndex::parse_bytes_with_limits(
            &bytes,
            format,
            limits,
            DatSelection::Only(resource.selectors()),
        ),
        crate::config::model::RuleSetFormat::Json | crate::config::model::RuleSetFormat::Clash => {
            let text =
                std::str::from_utf8(&bytes).map_err(|_| RuleResourceLoadError::InvalidUtf8 {
                    resource: id.as_str().to_owned(),
                })?;
            RuleIndex::parse_with_limits(text, format, limits)
        }
    }
    .map_err(|source| RuleResourceLoadError::Parse {
        resource: id.as_str().to_owned(),
        source,
        limits: limits.into(),
    })?;
    drop(bytes);

    if let (Some(cache_dir), Some(sha256_hex)) = (cache_dir, sha256_hex) {
        let selection = match format {
            crate::config::model::RuleSetFormat::Dat => DatSelection::Only(resource.selectors()),
            crate::config::model::RuleSetFormat::Json
            | crate::config::model::RuleSetFormat::Clash => DatSelection::All,
        };
        let cache_key = RuleBinaryCacheKey {
            source_hash: &sha256_hex,
            format,
            limits,
            selection,
        };
        let cache_path = cache_dir.join(format!("file-{}.compiled", id.as_str()));
        persist_compiled_cache(&cache_path, &index, &cache_key);
    }

    Ok(LoadedRuleSetResource {
        id: id.clone(),
        source,
        content_hash,
        fetched_at,
        index,
    })
}

fn stream_hash_stable_file(
    path: &Path,
    max_bytes: usize,
) -> Result<(FileFingerprint, String, String), StableReadError> {
    for _ in 0..MAX_STABLE_READ_ATTEMPTS {
        let before = inspect_file(path)?;
        if before.byte_len > max_bytes as u64 {
            return Err(StableReadError::TooLarge { max: max_bytes });
        }
        let mut file = File::open(path).map_err(|error| StableReadError::Read(error.kind()))?;
        let mut buf = [0_u8; STREAM_HASH_BUFFER_BYTES];
        let mut total = 0_u64;
        let mut fnv = 0xcbf29ce484222325_u64;
        let mut sha = Sha256::new();
        loop {
            let read = file
                .read(&mut buf)
                .map_err(|error| StableReadError::Read(error.kind()))?;
            if read == 0 {
                break;
            }
            total = total.saturating_add(read as u64);
            if total > max_bytes as u64 {
                return Err(StableReadError::TooLarge { max: max_bytes });
            }
            let chunk = &buf[..read];
            for &byte in chunk {
                fnv ^= u64::from(byte);
                fnv = fnv.wrapping_mul(0x100000001b3_u64);
            }
            sha.update(chunk);
        }
        let after = inspect_file(path)?;
        if before == after && before.byte_len == total {
            return Ok((
                before,
                format!("{fnv:016x}"),
                format!("{:x}", sha.finalize()),
            ));
        }
    }
    Err(StableReadError::UnstableFile)
}

fn read_stable_file(
    path: &Path,
    max_bytes: usize,
) -> Result<(Vec<u8>, FileFingerprint), StableReadError> {
    for _ in 0..MAX_STABLE_READ_ATTEMPTS {
        let before = inspect_file(path)?;
        let file = File::open(path).map_err(|error| StableReadError::Read(error.kind()))?;
        let mut bytes = Vec::new();
        file.take((max_bytes as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| StableReadError::Read(error.kind()))?;
        if bytes.len() > max_bytes {
            return Err(StableReadError::TooLarge { max: max_bytes });
        }
        let after = inspect_file(path)?;
        if before == after && before.byte_len == bytes.len() as u64 {
            return Ok((bytes, before));
        }
    }
    Err(StableReadError::UnstableFile)
}

fn inspect_file(path: &Path) -> Result<FileFingerprint, StableReadError> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| StableReadError::Metadata(error.kind()))?;
    if metadata.file_type().is_symlink() {
        return Err(StableReadError::Symlink);
    }
    if !metadata.is_file() {
        return Err(StableReadError::Metadata(std::io::ErrorKind::InvalidInput));
    }
    Ok(FileFingerprint {
        byte_len: metadata.len(),
        modified_unix_nanos: metadata.modified().ok().and_then(unix_nanos),
    })
}

fn map_hosts_file_error(error: StableReadError, id: &ConfigId) -> ResourceLoadError {
    let resource = id.as_str().to_owned();
    match error {
        StableReadError::Symlink => ResourceLoadError::Symlink { resource },
        StableReadError::Metadata(kind) => ResourceLoadError::Metadata { resource, kind },
        StableReadError::Read(kind) => ResourceLoadError::Read { resource, kind },
        StableReadError::UnstableFile => ResourceLoadError::UnstableFile { resource },
        StableReadError::TooLarge { max } => ResourceLoadError::TooLarge { resource, max },
    }
}

fn map_rule_file_error(error: StableReadError, id: &ConfigId) -> RuleResourceLoadError {
    let resource = id.as_str().to_owned();
    match error {
        StableReadError::Symlink => RuleResourceLoadError::Symlink { resource },
        StableReadError::Metadata(kind) => RuleResourceLoadError::Metadata { resource, kind },
        StableReadError::Read(kind) => RuleResourceLoadError::Read { resource, kind },
        StableReadError::UnstableFile => RuleResourceLoadError::UnstableFile { resource },
        StableReadError::TooLarge { max } => RuleResourceLoadError::TooLarge { resource, max },
    }
}

fn unix_nanos(time: SystemTime) -> Option<u128> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_nanos())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::config::model::{HostsFormat, RuleSetFormat};
    use crate::config::resolve::{ConfigId, ResolvedHostsResource, ResolvedRuleSet};

    use super::{
        FileFingerprint, ResourceLoadError, ResourceSource, RuleResourceLoadError, load_hosts,
        load_rule_set,
    };
    use crate::resource::HostsLimits;

    fn id(value: &str) -> ConfigId {
        ConfigId::new(value).unwrap()
    }

    fn dat_fixture() -> Vec<u8> {
        let mut bytes = vec![
            0x0a, 0x16, 0x0a, 0x02, b'C', b'N', 0x12, 0x10, 0x08, 0x03, 0x12, 0x0c,
        ];
        bytes.extend_from_slice(b"example.test");
        bytes
    }

    #[test]
    fn loads_const_hosts_and_json_with_redacted_index() {
        let hosts = ResolvedHostsResource::Const {
            id: id("local-hosts"),
            format: HostsFormat::Hosts,
            hosts: "192.0.2.1 example.test\n".to_owned(),
        };
        let loaded = load_hosts(&hosts, HostsLimits::default()).unwrap();
        assert_eq!(loaded.id().as_str(), "local-hosts");
        assert_eq!(loaded.source(), &ResourceSource::Const);
        assert_eq!(loaded.index().record_count(), 1);

        let json = ResolvedHostsResource::Const {
            id: id("json-hosts"),
            format: HostsFormat::Json,
            hosts: r#"{"example.test":{"A":"192.0.2.2"}}"#.to_owned(),
        };
        let loaded = load_hosts(&json, HostsLimits::default()).unwrap();
        assert_eq!(loaded.index().record_count(), 1);
        let debug = format!("{:?}", loaded.index());
        assert!(!debug.contains("example.test"));
        assert!(!debug.contains("192.0.2.2"));
    }

    #[test]
    fn loads_a_stable_file_and_exposes_only_safe_fingerprint() {
        let path = std::env::temp_dir().join(format!(
            "fluxdns-resource-loader-{}-{}.hosts",
            std::process::id(),
            std::thread::current()
                .name()
                .unwrap_or("test")
                .chars()
                .map(|character| if character.is_ascii_alphanumeric() {
                    character
                } else {
                    '_'
                })
                .collect::<String>()
        ));
        fs::write(&path, "192.0.2.3 file.example\n").unwrap();
        let resource = ResolvedHostsResource::File {
            id: id("file-hosts"),
            format: HostsFormat::Hosts,
            path: path.clone(),
            auto_update: false,
            update_interval: None,
        };
        let loaded = load_hosts(&resource, HostsLimits::default()).unwrap();
        let ResourceSource::File {
            path: loaded_path,
            fingerprint,
        } = loaded.source()
        else {
            panic!("expected file source");
        };
        assert_eq!(loaded_path, &path);
        assert_eq!(fingerprint.byte_len(), 23);
        assert!(fingerprint.modified_unix_nanos().is_some());
        assert_eq!(loaded.index().record_count(), 1);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn rejects_oversize_and_invalid_utf8_before_parser() {
        let resource = ResolvedHostsResource::Const {
            id: id("bounded"),
            format: HostsFormat::Hosts,
            hosts: "192.0.2.1 example.test\n".to_owned(),
        };
        assert!(matches!(
            load_hosts(
                &resource,
                HostsLimits {
                    max_input_bytes: 1,
                    ..HostsLimits::default()
                }
            ),
            Err(ResourceLoadError::TooLarge { resource, .. }) if resource == "bounded"
        ));

        let path = std::env::temp_dir().join(format!(
            "fluxdns-resource-loader-invalid-{}.hosts",
            std::process::id()
        ));
        fs::write(&path, [0xff, 0xfe]).unwrap();
        let resource = ResolvedHostsResource::File {
            id: id("invalid-utf8"),
            format: HostsFormat::Hosts,
            path: path.clone(),
            auto_update: false,
            update_interval: None,
        };
        assert!(matches!(
            load_hosts(&resource, HostsLimits::default()),
            Err(ResourceLoadError::InvalidUtf8 { resource }) if resource == "invalid-utf8"
        ));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn fingerprint_is_value_comparable() {
        assert_eq!(
            FileFingerprint {
                byte_len: 4,
                modified_unix_nanos: Some(7),
            },
            FileFingerprint {
                byte_len: 4,
                modified_unix_nanos: Some(7),
            }
        );
    }

    #[test]
    fn loads_const_and_file_rule_sets_with_shared_file_boundaries() {
        let inline = ResolvedRuleSet::Const {
            selectors: Default::default(),
            id: id("inline-rules"),
            format: RuleSetFormat::Json,
            rule: r#"{"version":2,"rules":[{"domain":"example.test","invert":true}]}"#.to_owned(),
        };
        let loaded = load_rule_set(&inline, super::RuleLimits::default()).unwrap();
        assert_eq!(loaded.id().as_str(), "inline-rules");
        assert_eq!(loaded.source(), &ResourceSource::Const);
        assert_eq!(loaded.index().rule_count(), 1);
        assert_eq!(loaded.parser_version(), "rule-index-v2");
        assert!(!format!("{:?}", loaded.index()).contains("example.test"));

        let path = std::env::temp_dir().join(format!(
            "fluxdns-rule-loader-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&path, "DOMAIN-SUFFIX,example.test\n").unwrap();
        let file = ResolvedRuleSet::File {
            selectors: Default::default(),
            id: id("file-rules"),
            format: RuleSetFormat::Clash,
            path: path.clone(),
            auto_update: false,
            update_interval: None,
        };
        let loaded = load_rule_set(&file, super::RuleLimits::default()).unwrap();
        assert_eq!(loaded.index().suffix_count(), 1);
        assert!(matches!(loaded.source(), ResourceSource::File { .. }));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn loads_dat_rule_sets_and_rejects_remote_sources_at_local_boundary() {
        let dat = ResolvedRuleSet::Const {
            selectors: std::collections::BTreeSet::from(["cn".to_owned()]),
            id: id("dat-rules"),
            format: RuleSetFormat::Dat,
            rule: String::from_utf8(dat_fixture()).unwrap(),
        };
        let loaded = load_rule_set(&dat, super::RuleLimits::default()).unwrap();
        assert_eq!(loaded.index().selector_count(), 1);
        assert!(loaded.index().selector("cn").is_some());

        let remote = ResolvedRuleSet::Remote {
            selectors: Default::default(),
            id: id("remote-rules"),
            format: RuleSetFormat::Json,
            url: url::Url::parse("https://example.test/rules.json").unwrap(),
            proxy: None,
            auto_update: false,
            update_interval: None,
        };
        assert!(matches!(
            load_rule_set(&remote, super::RuleLimits::default()),
            Err(RuleResourceLoadError::UnsupportedSource { resource, kind })
                if resource == "remote-rules" && kind == "remote"
        ));
    }
    #[test]
    fn rule_diagnostics_preserve_limits_without_echoing_input_or_paths() {
        let resource = ResolvedRuleSet::Const {
            selectors: Default::default(),
            id: id("limited-rules"),
            format: RuleSetFormat::Clash,
            rule: "DOMAIN,first-private.test\nDOMAIN,second-private.test\n".to_owned(),
        };
        let limits = super::RuleLimits::default().with_max_rules(1);
        let error = load_rule_set(&resource, limits).unwrap_err();
        let diagnostic = error.diagnostic();
        assert_eq!(diagnostic.stage, "resource_parse");
        assert_eq!(diagnostic.code, "RULE_TOO_MANY_RULES");
        assert_eq!(diagnostic.resource.as_deref(), Some("limited-rules"));
        assert!(diagnostic.message.contains("work.rule_set_max_rules=1"));
        assert!(!diagnostic.message.contains("private.test"));

        let resource = ResolvedRuleSet::Const {
            selectors: Default::default(),
            id: id("invalid-dat"),
            format: RuleSetFormat::Dat,
            rule: "private-dat-body".to_owned(),
        };
        let diagnostic = load_rule_set(&resource, limits).unwrap_err().diagnostic();
        assert_eq!(diagnostic.code, "RULE_INVALID_DAT");
        assert!(!diagnostic.message.contains("private-dat-body"));

        let resource = ResolvedRuleSet::File {
            selectors: Default::default(),
            id: id("missing-file"),
            format: RuleSetFormat::Clash,
            path: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .join("_fluxdns/nonexistent-path-secret/rules"),
            auto_update: false,
            update_interval: None,
        };
        let diagnostic = load_rule_set(&resource, limits).unwrap_err().diagnostic();
        assert_eq!(diagnostic.stage, "resource_load");
        assert_eq!(diagnostic.code, "RESOURCE_METADATA_IO");
        assert!(diagnostic.message.contains("NotFound"));
        assert!(
            !serde_json::to_string(&diagnostic)
                .unwrap()
                .contains("path-secret")
        );
    }
}
