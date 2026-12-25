//! 受限规则集的解析、规范化和不可变匹配索引。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::sync::Arc;

use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use sha2::{Digest, Sha256};
use thiserror::Error;

use super::fst::FstDomainSet;
use super::hosts::CanonicalDomain;
use super::snapshot::RuleLoadSummary;
use crate::config::model::{
    DEFAULT_RULE_SET_MAX_RULES, DEFAULT_RULE_SET_MAX_SIZE_BYTES, MAX_RULE_SET_SELECTOR_BYTES,
    RuleSetFormat, normalize_rule_set_selector,
};

const DEFAULT_MAX_INPUT_BYTES: usize = DEFAULT_RULE_SET_MAX_SIZE_BYTES;
const DEFAULT_MAX_RULES: usize = DEFAULT_RULE_SET_MAX_RULES;
const DEFAULT_MAX_RULE_BYTES: usize = 4 * 1024;
const DEFAULT_MAX_REGEX_BYTES: usize = 2 * 1024;
const DEFAULT_MAX_REGEX_PROGRAM: usize = 4_096;
const DEFAULT_MAX_SELECTORS: usize = 4_096;
const WIRE_VARINT: u8 = 0;
const WIRE_I64: u8 = 1;
const WIRE_LEN_DELIM: u8 = 2;
const WIRE_I32: u8 = 5;
const RULE_BINARY_MAGIC: &[u8; 4] = b"FDXR";
const RULE_BINARY_VERSION: u32 = 1;
const RULE_BINARY_MIN_BYTES: usize = 4 + 4 + 32 + 32;
const MAX_RULE_BINARY_DEPTH: usize = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuleLimits {
    pub max_input_bytes: usize,
    pub max_rules: usize,
    pub max_rule_bytes: usize,
    pub max_regex_bytes: usize,
    pub max_regex_program: usize,
    pub max_selectors: usize,
    pub max_selector_bytes: usize,
}

impl Default for RuleLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: DEFAULT_MAX_INPUT_BYTES,
            max_rules: DEFAULT_MAX_RULES,
            max_rule_bytes: DEFAULT_MAX_RULE_BYTES,
            max_regex_bytes: DEFAULT_MAX_REGEX_BYTES,
            max_regex_program: DEFAULT_MAX_REGEX_PROGRAM,
            max_selectors: DEFAULT_MAX_SELECTORS,
            max_selector_bytes: MAX_RULE_SET_SELECTOR_BYTES,
        }
    }
}

impl RuleLimits {
    pub const fn with_max_input_bytes(mut self, max_input_bytes: usize) -> Self {
        self.max_input_bytes = max_input_bytes;
        self
    }

    pub const fn with_max_rules(mut self, max_rules: usize) -> Self {
        self.max_rules = max_rules;
        self
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum RuleParseError {
    #[error("rule resource format is unsupported")]
    UnsupportedFormat,
    #[error("rule resource exceeds the input size limit")]
    InputTooLarge,
    #[error("rule resource exceeds the rule limit")]
    TooManyRules,
    #[error("rule line {line} exceeds the rule size limit")]
    RuleTooLong { line: usize },
    #[error("rule JSON is invalid")]
    InvalidJson,
    #[error("rule JSON does not contain a supported rule field")]
    MissingRuleField,
    #[error("sing-box rule-set version is unsupported")]
    UnsupportedSingBoxVersion,
    #[error("rule line {line} is empty")]
    EmptyRule { line: usize },
    #[error("rule line {line} has an invalid field count")]
    InvalidFieldCount { line: usize },
    #[error("rule line {line} has an unsupported rule type")]
    UnknownRuleType { line: usize },
    #[error("rule line {line} contains an invalid domain")]
    InvalidDomain { line: usize },
    #[error("rule resource contains an invalid domain keyword")]
    InvalidKeyword,
    #[error("rule line {line} contains an invalid regex")]
    InvalidRegex { line: usize },
    #[error("rule line {line} contains an unsupported regex construct")]
    UnsupportedRegex { line: usize },
    #[error("rule line {line} contains too many regex instructions")]
    RegexProgramTooLarge { line: usize },
    #[error("rule resource dat payload is invalid")]
    InvalidDat,
    #[error("rule resource dat contains too many selectors")]
    TooManySelectors,
    #[error("rule resource dat selector is invalid")]
    InvalidDatSelector,
    #[error("rule resource dat selector is too long")]
    DatSelectorTooLong,
    #[error("rule resource dat contains an unsupported domain type")]
    UnsupportedDatDomainType,
    #[error("rule resource dat does not contain referenced selector {selector}")]
    DatSelectorNotFound { selector: String },
}

impl RuleParseError {
    /// 解析边界保存实际启用的限制，不回显规则正文或底层解析器错误。
    pub(crate) fn diagnostic(&self, limits: RuleLimits) -> crate::diagnostics::Diagnostic {
        let (code, message, line) = match self {
            Self::UnsupportedFormat => ("RULE_UNSUPPORTED_FORMAT", "规则格式不受支持", None),
            Self::InputTooLarge => ("RULE_INPUT_TOO_LARGE", "规则输入超过字节上限", None),
            Self::TooManyRules => ("RULE_TOO_MANY_RULES", "规则数量超过上限", None),
            Self::RuleTooLong { line } => ("RULE_TOO_LONG", "单条规则超过字节上限", Some(*line)),
            Self::InvalidJson => ("RULE_INVALID_JSON", "规则 JSON 格式无效", None),
            Self::MissingRuleField => ("RULE_MISSING_FIELD", "规则 JSON 缺少支持的规则字段", None),
            Self::UnsupportedSingBoxVersion => {
                ("RULE_UNSUPPORTED_VERSION", "规则集版本不受支持", None)
            }
            Self::EmptyRule { line } => ("RULE_EMPTY", "规则为空", Some(*line)),
            Self::InvalidFieldCount { line } => {
                ("RULE_INVALID_FIELD_COUNT", "规则字段数量无效", Some(*line))
            }
            Self::UnknownRuleType { line } => {
                ("RULE_UNKNOWN_TYPE", "规则类型不受支持", Some(*line))
            }
            Self::InvalidDomain { line } => ("RULE_INVALID_DOMAIN", "规则域名无效", Some(*line)),
            Self::InvalidKeyword => ("RULE_INVALID_KEYWORD", "规则域名关键字无效", None),
            Self::InvalidRegex { line } => {
                ("RULE_INVALID_REGEX", "规则正则表达式无效", Some(*line))
            }
            Self::UnsupportedRegex { line } => (
                "RULE_UNSUPPORTED_REGEX",
                "规则正则表达式包含不支持的结构",
                Some(*line),
            ),
            Self::RegexProgramTooLarge { line } => (
                "RULE_REGEX_PROGRAM_TOO_LARGE",
                "规则正则表达式超过指令上限",
                Some(*line),
            ),
            Self::InvalidDat => ("RULE_INVALID_DAT", "DAT 二进制规则格式无效", None),
            Self::TooManySelectors => ("RULE_TOO_MANY_SELECTORS", "DAT 选择器数量超过上限", None),
            Self::InvalidDatSelector => ("RULE_INVALID_DAT_SELECTOR", "DAT 选择器无效", None),
            Self::DatSelectorTooLong => {
                ("RULE_DAT_SELECTOR_TOO_LONG", "DAT 选择器超过字节上限", None)
            }
            Self::UnsupportedDatDomainType => (
                "RULE_UNSUPPORTED_DAT_DOMAIN_TYPE",
                "DAT 域名类型不受支持",
                None,
            ),
            Self::DatSelectorNotFound { .. } => (
                "RULE_DAT_SELECTOR_NOT_FOUND",
                "DAT 中不存在策略引用的选择器",
                None,
            ),
        };
        let position = line
            .map(|line| format!("；行号={line}"))
            .unwrap_or_default();
        // selector 来自配置引用而非规则正文，回显它便于定位缺失的引用。
        let subject = match self {
            Self::DatSelectorNotFound { selector } => format!("；选择器={selector}"),
            _ => String::new(),
        };
        crate::diagnostics::Diagnostic::new(
            "resource_parse",
            code,
            format!(
                "{message}{position}{subject}；当前限制：work.rule_set_max_size_bytes={}，work.rule_set_max_rules={}，单条规则字节={}，正则字节={}，正则指令={}，选择器数量={}，选择器字节={}",
                limits.max_input_bytes,
                limits.max_rules,
                limits.max_rule_bytes,
                limits.max_regex_bytes,
                limits.max_regex_program,
                limits.max_selectors,
                limits.max_selector_bytes,
            ),
        )
    }
}

/// DAT selector 的索引范围。
///
/// 生产加载链路使用 `Only`，集合来自 strategy 的实际引用；`All` 保留给测试和
/// 显式需要完整 selector map 的调用方。
#[derive(Clone, Copy, Debug)]
pub enum DatSelection<'a> {
    /// 为全部 selector 建索引。
    All,
    /// 只为给定 canonical selector 建索引，其余 selector 只校验结构；集合中任一
    /// selector 在文件中不存在时解析失败。
    Only(&'a BTreeSet<String>),
}

impl DatSelection<'_> {
    fn includes(self, selector: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(selectors) => selectors.contains(selector),
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuleMatch {
    Exact,
    Suffix { label_count: usize },
    Keyword { ordinal: usize },
    Regex { ordinal: usize },
}

/// 冻结后的紧凑有序字符串集合（用于 `keywords` 线性子串扫描）：
/// 连续存放 UTF-8 字节与结束偏移数组，避免逐条 `String` 堆分配与 BTree 空槽。
#[derive(Clone, Default, Eq, PartialEq)]
struct CompactDomainSet {
    bytes: Box<[u8]>,
    ends: Box<[u32]>,
}

impl CompactDomainSet {
    fn from_sorted_bytes<'a>(
        items: impl Iterator<Item = &'a [u8]> + Clone,
        len: usize,
    ) -> Result<Self, RuleParseError> {
        if len == 0 {
            return Ok(Self::default());
        }
        let total_bytes: usize = items.clone().map(<[u8]>::len).sum();
        if total_bytes > u32::MAX as usize {
            return Err(RuleParseError::InputTooLarge);
        }
        let mut bytes = Vec::with_capacity(total_bytes);
        let mut ends = Vec::with_capacity(len);
        for item in items {
            bytes.extend_from_slice(item);
            ends.push(bytes.len() as u32);
        }
        Ok(Self {
            bytes: bytes.into_boxed_slice(),
            ends: ends.into_boxed_slice(),
        })
    }

    fn from_validated_parts(bytes: Box<[u8]>, ends: Box<[u32]>) -> Option<Self> {
        if ends.is_empty() {
            return bytes.is_empty().then(Self::default);
        }
        let mut prev = 0_usize;
        for &end_u32 in &ends {
            let end = end_u32 as usize;
            if end < prev || end > bytes.len() {
                return None;
            }
            std::str::from_utf8(&bytes[prev..end]).ok()?;
            prev = end;
        }
        if prev != bytes.len() {
            return None;
        }
        Some(Self { bytes, ends })
    }

    fn len(&self) -> usize {
        self.ends.len()
    }

    fn slice_bytes(&self, index: usize) -> &[u8] {
        let start = if index == 0 {
            0
        } else {
            self.ends[index - 1] as usize
        };
        let end = self.ends[index] as usize;
        &self.bytes[start..end]
    }

    fn iter(&self) -> impl Iterator<Item = &str> {
        (0..self.ends.len()).map(|index| {
            std::str::from_utf8(self.slice_bytes(index))
                .expect("compact domain set only stores valid UTF-8")
        })
    }

    fn heap_bytes(&self) -> u64 {
        (self.bytes.len() as u64).saturating_add(
            (self.ends.len() as u64).saturating_mul(std::mem::size_of::<u32>() as u64),
        )
    }
}

/// 解析期扁平字符串暂存区：用连续 `Vec<u8>` + `(start, end)` 切片替代 `BTreeSet<String>`，
/// 消除规则编译阶段几十万次零散小堆分配与红黑/BTree 节点开销，压低 OpenWrt 启动峰值。
#[derive(Default)]
struct FlatStringBuffer {
    bytes: Vec<u8>,
    spans: Vec<(u32, u32)>,
    sorted_and_deduped: bool,
}

impl FlatStringBuffer {
    fn push(&mut self, value: &str) -> Result<(), RuleParseError> {
        let start = u32::try_from(self.bytes.len()).map_err(|_| RuleParseError::InputTooLarge)?;
        self.bytes.extend_from_slice(value.as_bytes());
        let end = u32::try_from(self.bytes.len()).map_err(|_| RuleParseError::InputTooLarge)?;
        self.spans.push((start, end));
        self.sorted_and_deduped = false;
        Ok(())
    }

    fn len(&self) -> usize {
        self.spans.len()
    }

    fn sort_and_dedup(&mut self) {
        if self.sorted_and_deduped {
            return;
        }
        let bytes = &self.bytes;
        self.spans.sort_unstable_by(|&(a_s, a_e), &(b_s, b_e)| {
            bytes[a_s as usize..a_e as usize].cmp(&bytes[b_s as usize..b_e as usize])
        });
        self.spans.dedup_by(|&mut (a_s, a_e), &mut (b_s, b_e)| {
            bytes[a_s as usize..a_e as usize] == bytes[b_s as usize..b_e as usize]
        });
        self.sorted_and_deduped = true;
    }

    fn iter_bytes(&self) -> impl Iterator<Item = &[u8]> + Clone {
        let bytes = &self.bytes;
        self.spans
            .iter()
            .map(move |&(start, end)| &bytes[start as usize..end as usize])
    }
}

/// 预编译二进制规则缓存的完整校验键；任一来源、格式、限额或 selector 变更均自动失效。
#[derive(Clone, Copy)]
pub(crate) struct RuleBinaryCacheKey<'a> {
    pub source_hash: &'a str,
    pub format: RuleSetFormat,
    pub limits: RuleLimits,
    pub selection: DatSelection<'a>,
}

impl RuleBinaryCacheKey<'_> {
    fn digest(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(b"fluxdns-rule-cache-v1\0");
        hasher.update((self.source_hash.len() as u64).to_le_bytes());
        hasher.update(self.source_hash.as_bytes());
        let format_tag: u8 = match self.format {
            RuleSetFormat::Json => 1,
            RuleSetFormat::Clash => 2,
            RuleSetFormat::Dat => 3,
        };
        hasher.update([format_tag]);
        for limit in [
            self.limits.max_input_bytes,
            self.limits.max_rules,
            self.limits.max_rule_bytes,
            self.limits.max_regex_bytes,
            self.limits.max_regex_program,
            self.limits.max_selectors,
            self.limits.max_selector_bytes,
        ] {
            hasher.update((limit as u64).to_le_bytes());
        }
        match self.selection {
            DatSelection::All => hasher.update([0_u8]),
            DatSelection::Only(selectors) => {
                hasher.update([1_u8]);
                hasher.update((selectors.len() as u64).to_le_bytes());
                for selector in selectors {
                    hasher.update((selector.len() as u64).to_le_bytes());
                    hasher.update(selector.as_bytes());
                }
            }
        }
        hasher.finalize().into()
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct RuleIndex {
    exact: FstDomainSet,
    suffix: FstDomainSet,
    keywords: CompactDomainSet,
    regex: Vec<CompiledRegex>,
    selectors: BTreeMap<String, Arc<RuleIndex>>,
    /// 是否为 dat selector map；按需加载时 map 可能为空，不能用 map 是否为空推断格式。
    selector_map: bool,
    rule_count: usize,
    skipped_unsupported_count: usize,
    /// 编译完成时一次性缓存的载荷估算字节数，保证管理面快照采集为 O(1) 且不触碰换出页。
    cached_payload_bytes: u64,
}

/// 规则解析期间使用的扁平临时构建器；完成解析后按段冻结为最小化 FST 并立即释放缓冲。
#[derive(Default)]
struct RuleIndexBuilder {
    exact: FlatStringBuffer,
    suffix: FlatStringBuffer,
    keywords: FlatStringBuffer,
    regex: Vec<CompiledRegex>,
    skipped_unsupported_count: usize,
}

impl fmt::Debug for RuleIndex {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RuleIndex")
            .field("exact_count", &self.exact.len())
            .field("suffix_count", &self.suffix.len())
            .field("keyword_count", &self.keywords.len())
            .field("regex_count", &self.regex.len())
            .field("selector_count", &self.selectors.len())
            .field("rule_count", &self.rule_count)
            .finish()
    }
}

impl RuleIndex {
    /// rule-payload-v1 返回编译期已冻结缓存的载荷估算；子索引由调用方按 Arc identity 单独计数。
    /// O(1) 读取避免快照采集逐条扫描几十万条规则引发 Swap-In 超时。
    pub(crate) fn memory_payload(
        &self,
        budget: &mut super::rule_memory::MemoryBudget,
    ) -> Result<u64, super::rule_memory::RuleMemoryError> {
        budget.step()?;
        Ok(self.cached_payload_bytes)
    }

    fn compute_payload_bytes(
        exact: &FstDomainSet,
        suffix: &FstDomainSet,
        keywords: &CompactDomainSet,
        regex: &[CompiledRegex],
        selectors: &BTreeMap<String, Arc<RuleIndex>>,
    ) -> u64 {
        let mut bytes = std::mem::size_of::<Self>() as u64;
        bytes = bytes
            .saturating_add(exact.heap_bytes())
            .saturating_add(suffix.heap_bytes())
            .saturating_add(keywords.heap_bytes())
            .saturating_add(
                (regex.len() as u64).saturating_mul(std::mem::size_of::<CompiledRegex>() as u64),
            );
        for item in regex {
            bytes = bytes.saturating_add(regex_branches_heap_bytes(&item.branches));
        }
        for selector in selectors.keys() {
            bytes = bytes
                .saturating_add(std::mem::size_of::<(String, Arc<RuleIndex>)>() as u64)
                .saturating_add(selector.capacity() as u64);
        }
        bytes
    }

    /// 将已编译的只读规则索引编码为带校验头与 SHA-256 完整性校验尾的预编译二进制缓存。
    pub(crate) fn encode_binary(&self, key: &RuleBinaryCacheKey<'_>) -> Option<Vec<u8>> {
        let estimated = (self.cached_payload_bytes as usize).min(32 * 1024 * 1024) + 128;
        let mut out = Vec::with_capacity(estimated);
        out.extend_from_slice(RULE_BINARY_MAGIC);
        out.extend_from_slice(&RULE_BINARY_VERSION.to_le_bytes());
        out.extend_from_slice(&key.digest());
        encode_rule_index_body(self, 0, &mut out)?;
        let digest: [u8; 32] = Sha256::digest(&out).into();
        out.extend_from_slice(&digest);
        Some(out)
    }

    /// 校验并解码预编译二进制缓存；版本、来源哈希、限额、完整性或 FST 结构任一异常均返回 `None`。
    pub(crate) fn decode_binary(
        bytes: &[u8],
        expected_key: &RuleBinaryCacheKey<'_>,
    ) -> Option<Self> {
        if bytes.len() < RULE_BINARY_MIN_BYTES {
            return None;
        }
        if &bytes[0..4] != RULE_BINARY_MAGIC {
            return None;
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
        if version != RULE_BINARY_VERSION {
            return None;
        }
        let payload_end = bytes.len() - 32;
        let expected_digest: [u8; 32] = Sha256::digest(&bytes[..payload_end]).into();
        if bytes[payload_end..] != expected_digest {
            return None;
        }
        if bytes[8..40] != expected_key.digest() {
            return None;
        }
        let mut reader = BinaryReader::new(&bytes[40..payload_end]);
        let index = decode_rule_index_body(&mut reader, 0, expected_key.limits)?;
        if !reader.is_exhausted() {
            return None;
        }
        Some(index)
    }

    pub(crate) fn memory_children(&self) -> impl Iterator<Item = (&String, &Arc<RuleIndex>)> {
        self.selectors.iter()
    }

    /// DAT 顶层只持有 selector map，聚合 rule_count 不应在报告中重复计入子索引规则。
    pub(crate) fn memory_rule_count(&self) -> usize {
        if self.selector_map {
            0
        } else {
            self.rule_count
        }
    }

    pub fn parse(input: &str, format: RuleSetFormat) -> Result<Self, RuleParseError> {
        Self::parse_with_limits(input, format, RuleLimits::default())
    }

    pub fn parse_with_limits(
        input: &str,
        format: RuleSetFormat,
        limits: RuleLimits,
    ) -> Result<Self, RuleParseError> {
        if input.len() > limits.max_input_bytes {
            return Err(RuleParseError::InputTooLarge);
        }
        match format {
            RuleSetFormat::Json => Self::parse_json_with_limits(input, limits),
            RuleSetFormat::Clash => Self::parse_clash_with_limits(input, limits),
            RuleSetFormat::Dat => {
                Self::parse_dat_with_limits(input.as_bytes(), limits, DatSelection::All)
            }
        }
    }

    /// 解析指定格式的原始字节。`dat` 是 protobuf 二进制，不能先转换为 UTF-8。
    pub fn parse_bytes(input: &[u8], format: RuleSetFormat) -> Result<Self, RuleParseError> {
        Self::parse_bytes_with_limits(input, format, RuleLimits::default(), DatSelection::All)
    }

    /// 解析原始字节；`selection` 只作用于 `dat`，其他格式忽略。
    pub fn parse_bytes_with_limits(
        input: &[u8],
        format: RuleSetFormat,
        limits: RuleLimits,
        selection: DatSelection<'_>,
    ) -> Result<Self, RuleParseError> {
        if input.len() > limits.max_input_bytes {
            return Err(RuleParseError::InputTooLarge);
        }
        match format {
            RuleSetFormat::Dat => Self::parse_dat_with_limits(input, limits, selection),
            RuleSetFormat::Json | RuleSetFormat::Clash => {
                let text = std::str::from_utf8(input).map_err(|_| RuleParseError::InvalidJson)?;
                Self::parse_with_limits(text, format, limits)
            }
        }
    }

    pub fn parse_dat(input: &[u8]) -> Result<Self, RuleParseError> {
        Self::parse_dat_with_limits(input, RuleLimits::default(), DatSelection::All)
    }

    /// 解析 V2Ray `GeoSiteList`，只为 `selection` 选中的 selector 建索引。
    ///
    /// 每个 site 的外层 protobuf 框架、selector 合法性、唯一性和 selector 数量上限对
    /// 全部 site 都会校验；未选中 site 的域名条目不解码、不分配内存，因此其中的坏条目
    /// 不会让资源失败。`max_rules` 只统计实际建索引的规则。`Only` 中任一 selector 在
    /// 文件中缺失即失败，避免刷新后发布缺少引用 selector 的索引。
    pub fn parse_dat_with_limits(
        input: &[u8],
        limits: RuleLimits,
        selection: DatSelection<'_>,
    ) -> Result<Self, RuleParseError> {
        if input.len() > limits.max_input_bytes {
            return Err(RuleParseError::InputTooLarge);
        }
        let mut reader = DatReader::new(input);
        let mut seen: HashSet<String> = HashSet::new();
        let mut selectors: BTreeMap<String, Arc<RuleIndex>> = BTreeMap::new();
        let mut rule_count = 0_usize;
        let mut skipped_unsupported_count = 0;
        while let Some((field, wire)) = reader.read_key()? {
            if field == 1 && wire == WIRE_LEN_DELIM {
                let payload = reader.read_length_delimited()?;
                let raw_selector = read_dat_site_selector(payload)?;
                let selector = normalize_dat_selector(&raw_selector, limits)?;
                if seen.contains(&selector) {
                    return Err(RuleParseError::InvalidDatSelector);
                }
                if seen.len() >= limits.max_selectors {
                    return Err(RuleParseError::TooManySelectors);
                }
                seen.insert(selector.clone());
                if !selection.includes(&selector) {
                    continue;
                }
                let index = compile_dat_site(payload, limits)?;
                rule_count = rule_count
                    .checked_add(index.rule_count)
                    .filter(|total| *total <= limits.max_rules)
                    .ok_or(RuleParseError::TooManyRules)?;
                skipped_unsupported_count += index.skipped_unsupported_count;
                selectors.insert(selector, Arc::new(index));
            } else {
                reader.skip_field(wire)?;
            }
        }
        if !reader.is_exhausted() || seen.is_empty() {
            return Err(RuleParseError::InvalidDat);
        }
        if let DatSelection::Only(required) = selection
            && let Some(missing) = required
                .iter()
                .find(|selector| !selectors.contains_key(selector.as_str()))
        {
            return Err(RuleParseError::DatSelectorNotFound {
                selector: missing.clone(),
            });
        }
        if skipped_unsupported_count > 0 {
            tracing::warn!(
                event = "rule_set_unsupported_entries_skipped",
                format = "dat",
                skipped_count = skipped_unsupported_count,
                "unsupported DAT regex entries were skipped"
            );
        }
        let exact = FstDomainSet::default();
        let suffix = FstDomainSet::default();
        let keywords = CompactDomainSet::default();
        let regex = Vec::new();
        let cached_payload_bytes =
            Self::compute_payload_bytes(&exact, &suffix, &keywords, &regex, &selectors);
        Ok(Self {
            exact,
            suffix,
            keywords,
            regex,
            selectors,
            selector_map: true,
            rule_count,
            skipped_unsupported_count,
            cached_payload_bytes,
        })
    }

    pub fn parse_json(input: &str) -> Result<Self, RuleParseError> {
        Self::parse_json_with_limits(input, RuleLimits::default())
    }

    pub fn parse_json_with_limits(input: &str, limits: RuleLimits) -> Result<Self, RuleParseError> {
        if input.len() > limits.max_input_bytes {
            return Err(RuleParseError::InputTooLarge);
        }
        let mut builder = RuleIndexBuilder::default();
        let mut limit_error = None;
        let mut deserializer = serde_json::Deserializer::from_str(input);
        let result = JsonRuleDocumentSeed {
            index: &mut builder,
            limits,
            limit_error: &mut limit_error,
        }
        .deserialize(&mut deserializer);
        if let Some(error) = limit_error {
            return Err(error);
        }
        if result.is_err() || deserializer.end().is_err() {
            return Err(RuleParseError::InvalidJson);
        }
        if builder.skipped_unsupported_count > 0 {
            tracing::warn!(
                event = "rule_set_unsupported_entries_skipped",
                format = "json",
                skipped_count = builder.skipped_unsupported_count,
                "unsupported JSON rule entries were skipped"
            );
        }
        builder.finish(limits)
    }

    pub fn parse_clash(input: &str) -> Result<Self, RuleParseError> {
        Self::parse_clash_with_limits(input, RuleLimits::default())
    }

    pub fn parse_clash_with_limits(
        input: &str,
        limits: RuleLimits,
    ) -> Result<Self, RuleParseError> {
        if input.len() > limits.max_input_bytes {
            return Err(RuleParseError::InputTooLarge);
        }
        let mut builder = RuleIndexBuilder::default();
        for (line_index, raw_line) in input.lines().enumerate() {
            let line = line_index + 1;
            if raw_line.len() > limits.max_rule_bytes {
                return Err(RuleParseError::RuleTooLong { line });
            }
            let content = raw_line
                .split_once('#')
                .map_or(raw_line, |(content, _)| content)
                .trim();
            if content.is_empty() {
                continue;
            }
            let fields = content.split(',').map(str::trim).collect::<Vec<_>>();
            if fields.len() != 2 || fields.iter().any(|field| field.is_empty()) {
                return Err(RuleParseError::InvalidFieldCount { line });
            }
            match fields[0].to_ascii_uppercase().as_str() {
                "DOMAIN" => builder.add_domain(RuleKind::Exact, fields[1], line, limits)?,
                "DOMAIN-SUFFIX" => builder.add_domain(RuleKind::Suffix, fields[1], line, limits)?,
                "DOMAIN-REGEX" => builder.add_regex(fields[1], line, limits)?,
                _ => return Err(RuleParseError::UnknownRuleType { line }),
            }
        }
        builder.finish(limits)
    }

    pub fn is_empty(&self) -> bool {
        self.rule_count == 0
    }

    pub fn rule_count(&self) -> usize {
        self.rule_count
    }

    pub fn skipped_unsupported_count(&self) -> usize {
        self.skipped_unsupported_count
    }

    pub fn load_summary(&self) -> RuleLoadSummary {
        RuleLoadSummary::new(
            self.rule_count as u64,
            self.skipped_unsupported_count as u64,
        )
    }

    pub fn exact_count(&self) -> usize {
        self.exact.len()
    }

    pub fn suffix_count(&self) -> usize {
        self.suffix.len()
    }

    pub fn regex_count(&self) -> usize {
        self.regex.len()
    }

    pub fn keyword_count(&self) -> usize {
        self.keywords.len()
    }

    /// 已建索引的 selector 数量；按需加载时只包含被引用的 selector。
    pub fn selector_count(&self) -> usize {
        self.selectors.len()
    }

    /// 是否为 dat selector map，与已加载 selector 数量无关。
    pub fn is_selector_map(&self) -> bool {
        self.selector_map
    }

    pub fn selector(&self, value: &str) -> Option<&RuleIndex> {
        self.selectors.get(value).map(Arc::as_ref)
    }

    pub fn matches(&self, name: &CanonicalDomain) -> Option<RuleMatch> {
        let domain = name.as_str();
        if self.exact.contains(domain) {
            return Some(RuleMatch::Exact);
        }

        // 零分配逐级切片后缀匹配：直接按 `.` 边界定位规范化域名的各后缀并二分查找。
        let mut label_count = domain.bytes().filter(|&byte| byte == b'.').count() + 1;
        let mut start = 0;
        loop {
            let candidate = &domain[start..];
            if !candidate.is_empty() && self.suffix.contains(candidate) {
                return Some(RuleMatch::Suffix { label_count });
            }
            let Some(rel_dot) = candidate.find('.') else {
                break;
            };
            start += rel_dot + 1;
            label_count = label_count.saturating_sub(1);
            if start >= domain.len() {
                break;
            }
        }

        if let Some((ordinal, _)) = self
            .keywords
            .iter()
            .enumerate()
            .find(|(_, keyword)| domain.contains(keyword))
        {
            return Some(RuleMatch::Keyword { ordinal });
        }

        self.regex.iter().enumerate().find_map(|(ordinal, regex)| {
            regex
                .is_match(domain)
                .then_some(RuleMatch::Regex { ordinal })
        })
    }
}

impl RuleIndexBuilder {
    fn raw_rule_count(&self) -> usize {
        self.exact
            .len()
            .saturating_add(self.suffix.len())
            .saturating_add(self.keywords.len())
            .saturating_add(self.regex.len())
    }

    fn enforce_rule_limit(&mut self, limits: RuleLimits) -> Result<(), RuleParseError> {
        if self.raw_rule_count() <= limits.max_rules {
            return Ok(());
        }
        // 仅在原始条数超过上限时才提前原地排序去重，确保重复规则不误触发上限且常态零额外开销。
        self.exact.sort_and_dedup();
        self.suffix.sort_and_dedup();
        self.keywords.sort_and_dedup();
        if self.raw_rule_count() > limits.max_rules {
            return Err(RuleParseError::TooManyRules);
        }
        Ok(())
    }

    fn finish(mut self, limits: RuleLimits) -> Result<RuleIndex, RuleParseError> {
        // 分段原地排序去重并逐段编译冻结后立即释放临时缓冲，最大限度压低编译期内存峰值。
        self.exact.sort_and_dedup();
        let exact = FstDomainSet::from_sorted_iter(self.exact.iter_bytes())
            .ok_or(RuleParseError::InputTooLarge)?;
        drop(self.exact);

        self.suffix.sort_and_dedup();
        let suffix = FstDomainSet::from_sorted_iter(self.suffix.iter_bytes())
            .ok_or(RuleParseError::InputTooLarge)?;
        drop(self.suffix);

        self.keywords.sort_and_dedup();
        let keywords =
            CompactDomainSet::from_sorted_bytes(self.keywords.iter_bytes(), self.keywords.len())?;
        drop(self.keywords);

        for regex in &mut self.regex {
            regex.shrink_to_fit();
        }
        self.regex.shrink_to_fit();

        let rule_count = exact
            .len()
            .checked_add(suffix.len())
            .and_then(|n| n.checked_add(keywords.len()))
            .and_then(|n| n.checked_add(self.regex.len()))
            .ok_or(RuleParseError::TooManyRules)?;
        if rule_count > limits.max_rules {
            return Err(RuleParseError::TooManyRules);
        }

        let selectors = BTreeMap::new();
        let cached_payload_bytes =
            RuleIndex::compute_payload_bytes(&exact, &suffix, &keywords, &self.regex, &selectors);
        Ok(RuleIndex {
            exact,
            suffix,
            keywords,
            regex: self.regex,
            selectors,
            selector_map: false,
            rule_count,
            skipped_unsupported_count: self.skipped_unsupported_count,
            cached_payload_bytes,
        })
    }

    fn add_domain(
        &mut self,
        kind: RuleKind,
        value: &str,
        line: usize,
        limits: RuleLimits,
    ) -> Result<(), RuleParseError> {
        if value.len() > limits.max_rule_bytes {
            return Err(RuleParseError::RuleTooLong { line });
        }
        let domain =
            CanonicalDomain::parse(value).map_err(|_| RuleParseError::InvalidDomain { line })?;
        if domain.is_wildcard() {
            return Err(RuleParseError::InvalidDomain { line });
        }
        match kind {
            RuleKind::Exact => self.exact.push(domain.as_str())?,
            RuleKind::Suffix => self.suffix.push(domain.as_str())?,
        }
        self.enforce_rule_limit(limits)
    }

    fn add_regex(
        &mut self,
        value: &str,
        line: usize,
        limits: RuleLimits,
    ) -> Result<(), RuleParseError> {
        if value.len() > limits.max_regex_bytes {
            return Err(RuleParseError::RuleTooLong { line });
        }
        let compiled = CompiledRegex::compile(value, limits.max_regex_program)
            .map_err(|error| error.with_line(line))?;
        self.regex.push(compiled);
        self.enforce_rule_limit(limits)
    }

    fn add_keyword(&mut self, value: &str, limits: RuleLimits) -> Result<(), RuleParseError> {
        if value.len() > limits.max_rule_bytes || value.is_empty() {
            return Err(RuleParseError::InvalidKeyword);
        }
        let value = value.to_ascii_lowercase();
        self.keywords.push(&value)?;
        self.enforce_rule_limit(limits)
    }

    fn add_json_rule_value(
        &mut self,
        field: JsonFieldKind,
        value: &str,
        limits: RuleLimits,
    ) -> Result<(), RuleParseError> {
        let outcome = match field {
            JsonFieldKind::Domain => self.add_domain(RuleKind::Exact, value, 0, limits),
            JsonFieldKind::DomainSuffix => self.add_domain(RuleKind::Suffix, value, 0, limits),
            JsonFieldKind::DomainKeyword => self.add_keyword(value, limits),
            JsonFieldKind::DomainRegex => self.add_regex(value, 0, limits),
        };
        match outcome {
            Ok(()) => Ok(()),
            Err(RuleParseError::TooManyRules) => Err(RuleParseError::TooManyRules),
            Err(_) => {
                self.skipped_unsupported_count = self.skipped_unsupported_count.saturating_add(1);
                Ok(())
            }
        }
    }
}

#[derive(Clone, Copy)]
enum RuleKind {
    Exact,
    Suffix,
}

#[derive(Clone, Copy)]
enum JsonFieldKind {
    Domain,
    DomainSuffix,
    DomainKeyword,
    DomainRegex,
}

impl JsonFieldKind {
    fn from_key(key: &str) -> Option<Self> {
        match key {
            "domain" => Some(Self::Domain),
            "domain_suffix" => Some(Self::DomainSuffix),
            "domain_keyword" => Some(Self::DomainKeyword),
            "domain_regex" => Some(Self::DomainRegex),
            _ => None,
        }
    }
}

/// 流式宽松 JSON 规则集反序列化器：仅校验合法 JSON 语法，直接加载支持的域名规则并计数忽略项。
struct JsonRuleDocumentSeed<'a> {
    index: &'a mut RuleIndexBuilder,
    limits: RuleLimits,
    limit_error: &'a mut Option<RuleParseError>,
}

impl<'de> DeserializeSeed<'de> for JsonRuleDocumentSeed<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for JsonRuleDocumentSeed<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a valid JSON value")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            if key == "version" {
                let _ = map.next_value::<IgnoredAny>()?;
            } else if key == "rules" {
                map.next_value_seed(SingBoxRulesFieldSeed {
                    index: self.index,
                    limits: self.limits,
                    limit_error: self.limit_error,
                })?;
            } else if let Some(field) = JsonFieldKind::from_key(key.as_ref()) {
                map.next_value_seed(RuleValuesSeed {
                    index: self.index,
                    field,
                    limits: self.limits,
                    limit_error: self.limit_error,
                })?;
            } else {
                let _ = map.next_value::<IgnoredAny>()?;
                self.index.skipped_unsupported_count =
                    self.index.skipped_unsupported_count.saturating_add(1);
            }
        }
        Ok(())
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }
}

struct SingBoxRulesFieldSeed<'a> {
    index: &'a mut RuleIndexBuilder,
    limits: RuleLimits,
    limit_error: &'a mut Option<RuleParseError>,
}

impl<'de> DeserializeSeed<'de> for SingBoxRulesFieldSeed<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for SingBoxRulesFieldSeed<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a sing-box rules array")
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        while seq
            .next_element_seed(SingBoxRuleItemSeed {
                index: self.index,
                limits: self.limits,
                limit_error: self.limit_error,
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }
}

struct SingBoxRuleItemSeed<'a> {
    index: &'a mut RuleIndexBuilder,
    limits: RuleLimits,
    limit_error: &'a mut Option<RuleParseError>,
}

impl<'de> DeserializeSeed<'de> for SingBoxRuleItemSeed<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for SingBoxRuleItemSeed<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a sing-box rule item")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            if let Some(field) = JsonFieldKind::from_key(key.as_ref()) {
                map.next_value_seed(RuleValuesSeed {
                    index: self.index,
                    field,
                    limits: self.limits,
                    limit_error: self.limit_error,
                })?;
            } else {
                let _ = map.next_value::<IgnoredAny>()?;
                self.index.skipped_unsupported_count =
                    self.index.skipped_unsupported_count.saturating_add(1);
            }
        }
        Ok(())
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }
}

struct RuleValuesSeed<'a> {
    index: &'a mut RuleIndexBuilder,
    field: JsonFieldKind,
    limits: RuleLimits,
    limit_error: &'a mut Option<RuleParseError>,
}

impl<'de> DeserializeSeed<'de> for RuleValuesSeed<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for RuleValuesSeed<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a rule string or array of strings")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        if let Err(error) = self
            .index
            .add_json_rule_value(self.field, value, self.limits)
        {
            *self.limit_error = Some(error);
            return Err(E::custom("rule limit exceeded"));
        }
        Ok(())
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        while seq
            .next_element_seed(SingleRuleValueSeed {
                index: self.index,
                field: self.field,
                limits: self.limits,
                limit_error: self.limit_error,
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }
}

struct SingleRuleValueSeed<'a> {
    index: &'a mut RuleIndexBuilder,
    field: JsonFieldKind,
    limits: RuleLimits,
    limit_error: &'a mut Option<RuleParseError>,
}

impl<'de> DeserializeSeed<'de> for SingleRuleValueSeed<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for SingleRuleValueSeed<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a rule string")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        if let Err(error) = self
            .index
            .add_json_rule_value(self.field, value, self.limits)
        {
            *self.limit_error = Some(error);
            return Err(E::custom("rule limit exceeded"));
        }
        Ok(())
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        self.index.skipped_unsupported_count =
            self.index.skipped_unsupported_count.saturating_add(1);
        Ok(())
    }
}

const MAX_REGEX_GROUP_DEPTH: usize = 8;
const MAX_REGEX_MATCH_STEPS: usize = 16_384;

#[derive(Clone, Eq, PartialEq)]
struct CompiledRegex {
    anchored_start: bool,
    anchored_end: bool,
    branches: Vec<Vec<RegexToken>>,
}

#[derive(Clone, Eq, PartialEq)]
struct RegexToken {
    atom: RegexAtom,
    min: usize,
    max: Option<usize>,
}

#[derive(Clone, Eq, PartialEq)]
enum RegexAtom {
    Literal(char),
    Any,
    Class {
        ranges: Vec<(char, char)>,
        negated: bool,
    },
    Group(Vec<Vec<RegexToken>>),
}

#[derive(Clone, Copy)]
enum RegexCompileError {
    Invalid,
    Unsupported,
    TooLarge,
}

impl RegexCompileError {
    fn with_line(self, line: usize) -> RuleParseError {
        match self {
            Self::Invalid => RuleParseError::InvalidRegex { line },
            Self::Unsupported => RuleParseError::UnsupportedRegex { line },
            Self::TooLarge => RuleParseError::RegexProgramTooLarge { line },
        }
    }
}

impl CompiledRegex {
    fn compile(pattern: &str, max_program: usize) -> Result<Self, RegexCompileError> {
        let chars = pattern.chars().collect::<Vec<_>>();
        if chars.is_empty() {
            return Err(RegexCompileError::Invalid);
        }
        let mut position = 0;
        let anchored_start = chars.first() == Some(&'^');
        if anchored_start {
            position += 1;
        }
        let anchored_end = chars.last() == Some(&'$') && !is_escaped(&chars, chars.len() - 1);
        let end = if anchored_end {
            chars.len() - 1
        } else {
            chars.len()
        };
        let mut total_tokens = 0_usize;
        let (branches, next) = parse_alternatives(
            &chars,
            position,
            end,
            0,
            false,
            &mut total_tokens,
            max_program,
        )?;
        if next != end {
            return Err(RegexCompileError::Invalid);
        }
        Ok(Self {
            anchored_start,
            anchored_end,
            branches,
        })
    }

    fn shrink_to_fit(&mut self) {
        shrink_regex_branches(&mut self.branches);
    }

    fn is_match(&self, text: &str) -> bool {
        let chars = text.chars().collect::<Vec<_>>();
        let starts = if self.anchored_start {
            vec![0]
        } else {
            (0..=chars.len()).collect()
        };
        starts.into_iter().any(|start| {
            self.branches.iter().any(|tokens| {
                let mut steps = 0_usize;
                let mut failed = HashSet::new();
                match_here(
                    tokens,
                    0,
                    start,
                    &chars,
                    self.anchored_end,
                    &mut steps,
                    &mut failed,
                )
            })
        })
    }
}

/// 解析由 `|` 分隔的分支序列；支持普通分组 `(...)` 与非捕获分组 `(?:...)`，限制嵌套深度与总指令数。
fn parse_alternatives(
    chars: &[char],
    start: usize,
    end: usize,
    depth: usize,
    in_group: bool,
    total_tokens: &mut usize,
    max_program: usize,
) -> Result<(Vec<Vec<RegexToken>>, usize), RegexCompileError> {
    if depth > MAX_REGEX_GROUP_DEPTH {
        return Err(RegexCompileError::Unsupported);
    }
    let mut position = start;
    let mut branches = Vec::new();
    let mut current = Vec::new();
    while position < end {
        match chars[position] {
            ')' => {
                if !in_group {
                    return Err(RegexCompileError::Invalid);
                }
                if current.is_empty() {
                    return Err(RegexCompileError::Invalid);
                }
                branches.push(current);
                return Ok((branches, position + 1));
            }
            '|' => {
                if current.is_empty() {
                    return Err(RegexCompileError::Invalid);
                }
                branches.push(std::mem::take(&mut current));
                position += 1;
                continue;
            }
            '^' | '$' => return Err(RegexCompileError::Unsupported),
            _ => {}
        }

        let atom = match chars[position] {
            '(' => {
                position += 1;
                if chars.get(position) == Some(&'?') {
                    if chars.get(position + 1) == Some(&':') {
                        position += 2;
                    } else {
                        return Err(RegexCompileError::Unsupported);
                    }
                }
                let (group_branches, next) = parse_alternatives(
                    chars,
                    position,
                    end,
                    depth + 1,
                    true,
                    total_tokens,
                    max_program,
                )?;
                position = next;
                RegexAtom::Group(group_branches)
            }
            '.' => {
                position += 1;
                RegexAtom::Any
            }
            '[' => {
                let (atom, next) = parse_class(chars, position, end)?;
                position = next;
                atom
            }
            '\\' => {
                position += 1;
                let escaped = *chars.get(position).ok_or(RegexCompileError::Invalid)?;
                position += 1;
                match escaped {
                    'd' => RegexAtom::Class {
                        ranges: vec![('0', '9')],
                        negated: false,
                    },
                    'w' => RegexAtom::Class {
                        ranges: vec![('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')],
                        negated: false,
                    },
                    's' => RegexAtom::Class {
                        ranges: vec![('\t', '\t'), (' ', ' ')],
                        negated: false,
                    },
                    '1'..='9' => return Err(RegexCompileError::Unsupported),
                    other => RegexAtom::Literal(other),
                }
            }
            '*' | '+' | '?' => return Err(RegexCompileError::Invalid),
            literal => {
                position += 1;
                RegexAtom::Literal(literal)
            }
        };

        let (min, max) = match chars.get(position).copied() {
            Some('*') => {
                position += 1;
                (0, None)
            }
            Some('+') => {
                position += 1;
                (1, None)
            }
            Some('?') => {
                position += 1;
                (0, Some(1))
            }
            Some('{') => return Err(RegexCompileError::Unsupported),
            _ => (1, Some(1)),
        };
        *total_tokens = total_tokens.saturating_add(1);
        if *total_tokens > max_program {
            return Err(RegexCompileError::TooLarge);
        }
        current.push(RegexToken { atom, min, max });
    }

    if in_group || current.is_empty() {
        return Err(RegexCompileError::Invalid);
    }
    branches.push(current);
    Ok((branches, position))
}

fn parse_class(
    chars: &[char],
    start: usize,
    end: usize,
) -> Result<(RegexAtom, usize), RegexCompileError> {
    let mut position = start + 1;
    let negated = chars.get(position) == Some(&'^');
    if negated {
        position += 1;
    }
    let mut ranges = Vec::new();
    while position < end && chars[position] != ']' {
        let first = if chars[position] == '\\' {
            position += 1;
            let escaped = *chars.get(position).ok_or(RegexCompileError::Invalid)?;
            position += 1;
            escaped
        } else {
            let value = chars[position];
            position += 1;
            value
        };
        if chars.get(position) == Some(&'-') && chars.get(position + 1) != Some(&']') {
            position += 1;
            let last = *chars.get(position).ok_or(RegexCompileError::Invalid)?;
            position += 1;
            if first > last {
                return Err(RegexCompileError::Invalid);
            }
            ranges.push((first, last));
        } else {
            ranges.push((first, first));
        }
    }
    if ranges.is_empty() || position >= end || chars[position] != ']' {
        return Err(RegexCompileError::Invalid);
    }
    Ok((RegexAtom::Class { ranges, negated }, position + 1))
}

fn is_escaped(chars: &[char], position: usize) -> bool {
    let mut slash_count = 0;
    let mut cursor = position;
    while cursor > 0 && chars[cursor - 1] == '\\' {
        slash_count += 1;
        cursor -= 1;
    }
    slash_count % 2 == 1
}

fn match_here(
    tokens: &[RegexToken],
    token_index: usize,
    char_index: usize,
    text: &[char],
    anchored_end: bool,
    steps: &mut usize,
    failed: &mut HashSet<(usize, usize)>,
) -> bool {
    *steps = steps.saturating_add(1);
    if *steps > MAX_REGEX_MATCH_STEPS {
        return false;
    }
    if token_index == tokens.len() {
        return !anchored_end || char_index == text.len();
    }
    if failed.contains(&(token_index, char_index)) {
        return false;
    }
    let token = &tokens[token_index];
    let matched = match &token.atom {
        RegexAtom::Group(branches) => {
            let mut endpoints = Vec::new();
            collect_group_repeat_ends(
                branches,
                token.min,
                token.max,
                char_index,
                0,
                text,
                steps,
                &mut endpoints,
            );
            endpoints.into_iter().rev().any(|end_pos| {
                match_here(
                    tokens,
                    token_index + 1,
                    end_pos,
                    text,
                    anchored_end,
                    steps,
                    failed,
                )
            })
        }
        _ => {
            let mut positions = vec![char_index];
            while token.max.is_none_or(|max| positions.len() - 1 < max)
                && positions
                    .last()
                    .copied()
                    .is_some_and(|position| position < text.len())
                && atom_matches(&token.atom, text[positions[positions.len() - 1]])
            {
                positions.push(positions[positions.len() - 1] + 1);
            }
            let max_count = positions.len() - 1;
            let mut found = false;
            for count in (token.min..=max_count).rev() {
                if match_here(
                    tokens,
                    token_index + 1,
                    positions[count],
                    text,
                    anchored_end,
                    steps,
                    failed,
                ) {
                    found = true;
                    break;
                }
            }
            found
        }
    };
    if !matched {
        failed.insert((token_index, char_index));
    }
    matched
}

#[allow(clippy::too_many_arguments)]
fn collect_group_repeat_ends(
    branches: &[Vec<RegexToken>],
    min: usize,
    max: Option<usize>,
    position: usize,
    count: usize,
    text: &[char],
    steps: &mut usize,
    out: &mut Vec<usize>,
) {
    *steps = steps.saturating_add(1);
    if *steps > MAX_REGEX_MATCH_STEPS {
        return;
    }
    if count >= min && !out.contains(&position) {
        out.push(position);
    }
    if max.is_some_and(|limit| count >= limit) {
        return;
    }
    let mut single_ends = Vec::new();
    for branch in branches {
        collect_seq_ends(branch, 0, position, text, steps, &mut single_ends);
    }
    for next_pos in single_ends {
        // 避免零宽分组无限重复。
        if next_pos == position && count >= min {
            continue;
        }
        collect_group_repeat_ends(branches, min, max, next_pos, count + 1, text, steps, out);
    }
}

fn collect_seq_ends(
    tokens: &[RegexToken],
    token_index: usize,
    char_index: usize,
    text: &[char],
    steps: &mut usize,
    out: &mut Vec<usize>,
) {
    *steps = steps.saturating_add(1);
    if *steps > MAX_REGEX_MATCH_STEPS {
        return;
    }
    if token_index == tokens.len() {
        if !out.contains(&char_index) {
            out.push(char_index);
        }
        return;
    }
    let token = &tokens[token_index];
    match &token.atom {
        RegexAtom::Group(branches) => {
            let mut ends = Vec::new();
            collect_group_repeat_ends(
                branches, token.min, token.max, char_index, 0, text, steps, &mut ends,
            );
            for end_pos in ends {
                collect_seq_ends(tokens, token_index + 1, end_pos, text, steps, out);
            }
        }
        _ => {
            let mut positions = vec![char_index];
            while token.max.is_none_or(|max| positions.len() - 1 < max)
                && positions
                    .last()
                    .copied()
                    .is_some_and(|position| position < text.len())
                && atom_matches(&token.atom, text[positions[positions.len() - 1]])
            {
                positions.push(positions[positions.len() - 1] + 1);
            }
            let max_count = positions.len() - 1;
            for &end_pos in positions.iter().take(max_count + 1).skip(token.min) {
                collect_seq_ends(tokens, token_index + 1, end_pos, text, steps, out);
            }
        }
    }
}

fn shrink_regex_branches(branches: &mut Vec<Vec<RegexToken>>) {
    for branch in branches.iter_mut() {
        for token in branch.iter_mut() {
            match &mut token.atom {
                RegexAtom::Class { ranges, .. } => ranges.shrink_to_fit(),
                RegexAtom::Group(nested) => shrink_regex_branches(nested),
                RegexAtom::Literal(_) | RegexAtom::Any => {}
            }
        }
        branch.shrink_to_fit();
    }
    branches.shrink_to_fit();
}

fn regex_branches_heap_bytes(branches: &[Vec<RegexToken>]) -> u64 {
    let mut bytes =
        (branches.len() as u64).saturating_mul(std::mem::size_of::<Vec<RegexToken>>() as u64);
    for branch in branches {
        bytes = bytes.saturating_add(
            (branch.capacity() as u64).saturating_mul(std::mem::size_of::<RegexToken>() as u64),
        );
        for token in branch {
            match &token.atom {
                RegexAtom::Class { ranges, .. } => {
                    bytes = bytes.saturating_add(
                        (ranges.capacity() as u64)
                            .saturating_mul(std::mem::size_of::<(char, char)>() as u64),
                    );
                }
                RegexAtom::Group(nested) => {
                    bytes = bytes.saturating_add(regex_branches_heap_bytes(nested));
                }
                RegexAtom::Literal(_) | RegexAtom::Any => {}
            }
        }
    }
    bytes
}

fn atom_matches(atom: &RegexAtom, character: char) -> bool {
    match atom {
        RegexAtom::Literal(expected) => *expected == character,
        RegexAtom::Any => true,
        RegexAtom::Class { ranges, negated } => {
            let matched = ranges
                .iter()
                .any(|(start, end)| (*start..=*end).contains(&character));
            if *negated { !matched } else { matched }
        }
        RegexAtom::Group(_) => false,
    }
}

/// `geosite.dat` 使用 V2Ray 的 protobuf GeoSiteList schema。
///
/// 这里只解析路由需要的字段，未知字段按 protobuf wire type 跳过；整个输入、
/// selector 数量和每个 selector 的规则数量均由 `RuleLimits` 约束，避免把不可信
/// 二进制内容转换为无界内存结构。
struct DatReader<'a> {
    input: &'a [u8],
    position: usize,
}

impl<'a> DatReader<'a> {
    const fn new(input: &'a [u8]) -> Self {
        Self { input, position: 0 }
    }

    fn read_key(&mut self) -> Result<Option<(u32, u8)>, RuleParseError> {
        if self.position == self.input.len() {
            return Ok(None);
        }
        let key = self.read_varint()?;
        let field = u32::try_from(key >> 3).map_err(|_| RuleParseError::InvalidDat)?;
        let wire = u8::try_from(key & 0x07).map_err(|_| RuleParseError::InvalidDat)?;
        if field == 0 {
            return Err(RuleParseError::InvalidDat);
        }
        Ok(Some((field, wire)))
    }

    fn read_length_delimited(&mut self) -> Result<&'a [u8], RuleParseError> {
        let length =
            usize::try_from(self.read_varint()?).map_err(|_| RuleParseError::InvalidDat)?;
        let end = self
            .position
            .checked_add(length)
            .ok_or(RuleParseError::InvalidDat)?;
        if end > self.input.len() {
            return Err(RuleParseError::InvalidDat);
        }
        let value = &self.input[self.position..end];
        self.position = end;
        Ok(value)
    }

    fn skip_field(&mut self, wire: u8) -> Result<(), RuleParseError> {
        match wire {
            WIRE_VARINT => {
                let _ = self.read_varint()?;
            }
            WIRE_I64 => self.advance(8)?,
            WIRE_LEN_DELIM => {
                let _ = self.read_length_delimited()?;
            }
            WIRE_I32 => self.advance(4)?,
            _ => return Err(RuleParseError::InvalidDat),
        }
        Ok(())
    }

    fn read_varint(&mut self) -> Result<u64, RuleParseError> {
        let mut value = 0_u64;
        for shift in (0..=63).step_by(7) {
            let byte = *self
                .input
                .get(self.position)
                .ok_or(RuleParseError::InvalidDat)?;
            self.position += 1;
            if shift == 63 && byte > 1 {
                return Err(RuleParseError::InvalidDat);
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(RuleParseError::InvalidDat)
    }

    fn advance(&mut self, count: usize) -> Result<(), RuleParseError> {
        let end = self
            .position
            .checked_add(count)
            .ok_or(RuleParseError::InvalidDat)?;
        if end > self.input.len() {
            return Err(RuleParseError::InvalidDat);
        }
        self.position = end;
        Ok(())
    }

    const fn is_exhausted(&self) -> bool {
        self.position == self.input.len()
    }
}

struct DatDomain<'a> {
    kind: u64,
    value: &'a str,
}

/// 结构性遍历一个 `GeoSite` 消息，只取出 selector。
///
/// 校验 site 内字段的 protobuf 框架与 selector 唯一出现；`domain` 条目只按长度跳过、
/// 不解码，未被引用的 selector 因此只承担结构校验成本。
fn read_dat_site_selector(payload: &[u8]) -> Result<String, RuleParseError> {
    let mut reader = DatReader::new(payload);
    let mut selector = None;
    while let Some((field, wire)) = reader.read_key()? {
        match (field, wire) {
            (1, WIRE_LEN_DELIM) => {
                if selector.is_some() {
                    return Err(RuleParseError::InvalidDat);
                }
                selector = Some(
                    std::str::from_utf8(reader.read_length_delimited()?)
                        .map_err(|_| RuleParseError::InvalidDat)?
                        .to_owned(),
                );
            }
            _ => reader.skip_field(wire)?,
        }
    }
    selector.ok_or(RuleParseError::InvalidDat)
}

/// 解码被引用 site 的全部 domain 条目并编译为独立索引。
///
/// 调用前 `read_dat_site_selector` 已完成框架校验；这里逐条解码后立即写入索引，
/// 不额外缓存中间 domain 列表。
fn compile_dat_site(payload: &[u8], limits: RuleLimits) -> Result<RuleIndex, RuleParseError> {
    let mut reader = DatReader::new(payload);
    let mut builder = RuleIndexBuilder::default();
    while let Some((field, wire)) = reader.read_key()? {
        if (field, wire) != (2, WIRE_LEN_DELIM) {
            reader.skip_field(wire)?;
            continue;
        }
        let domain = parse_dat_domain(reader.read_length_delimited()?)?;
        match domain.kind {
            0 => builder.add_keyword(domain.value, limits)?,
            1 => match builder.add_regex(domain.value, 0, limits) {
                Ok(()) => {}
                Err(RuleParseError::UnsupportedRegex { .. }) => {
                    builder.skipped_unsupported_count += 1;
                }
                Err(error) => return Err(error),
            },
            2 => builder.add_domain(RuleKind::Suffix, domain.value, 0, limits)?,
            3 => builder.add_domain(RuleKind::Exact, domain.value, 0, limits)?,
            _ => return Err(RuleParseError::UnsupportedDatDomainType),
        }
    }
    builder.finish(limits)
}

struct BinaryReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> BinaryReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn is_exhausted(&self) -> bool {
        self.pos == self.bytes.len()
    }

    fn read_u8(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.pos)?;
        self.pos += 1;
        Some(byte)
    }

    fn read_u32(&mut self) -> Option<u32> {
        let slice = self.read_bytes(4)?;
        Some(u32::from_le_bytes(slice.try_into().ok()?))
    }

    fn read_u64(&mut self) -> Option<u64> {
        let slice = self.read_bytes(8)?;
        Some(u64::from_le_bytes(slice.try_into().ok()?))
    }

    fn read_bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }
}

fn encode_rule_index_body(index: &RuleIndex, depth: usize, out: &mut Vec<u8>) -> Option<()> {
    if depth >= MAX_RULE_BINARY_DEPTH {
        return None;
    }
    out.push(u8::from(index.selector_map));
    out.extend_from_slice(&(index.rule_count as u64).to_le_bytes());
    out.extend_from_slice(&(index.skipped_unsupported_count as u64).to_le_bytes());

    encode_fst(&index.exact, out)?;
    encode_fst(&index.suffix, out)?;
    encode_compact(&index.keywords, out)?;

    out.extend_from_slice(&u32::try_from(index.regex.len()).ok()?.to_le_bytes());
    for regex in &index.regex {
        out.push(u8::from(regex.anchored_start));
        out.push(u8::from(regex.anchored_end));
        encode_regex_branches(&regex.branches, 0, out)?;
    }

    out.extend_from_slice(&u32::try_from(index.selectors.len()).ok()?.to_le_bytes());
    for (selector, child) in &index.selectors {
        out.extend_from_slice(&u32::try_from(selector.len()).ok()?.to_le_bytes());
        out.extend_from_slice(selector.as_bytes());
        encode_rule_index_body(child, depth + 1, out)?;
    }
    Some(())
}

fn decode_rule_index_body(
    reader: &mut BinaryReader<'_>,
    depth: usize,
    limits: RuleLimits,
) -> Option<RuleIndex> {
    if depth >= MAX_RULE_BINARY_DEPTH {
        return None;
    }
    let selector_map = match reader.read_u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let rule_count = usize::try_from(reader.read_u64()?).ok()?;
    let skipped_unsupported_count = usize::try_from(reader.read_u64()?).ok()?;
    if rule_count > limits.max_rules {
        return None;
    }

    let exact = decode_fst(reader)?;
    let suffix = decode_fst(reader)?;
    let keywords = decode_compact(reader)?;

    let regex_count = reader.read_u32()? as usize;
    if regex_count > limits.max_rules {
        return None;
    }
    let mut regex = Vec::with_capacity(regex_count.min(1024));
    for _ in 0..regex_count {
        let anchored_start = match reader.read_u8()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let anchored_end = match reader.read_u8()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let mut total_tokens = 0_usize;
        let branches =
            decode_regex_branches(reader, 0, &mut total_tokens, limits.max_regex_program)?;
        regex.push(CompiledRegex {
            anchored_start,
            anchored_end,
            branches,
        });
    }

    let selector_count = reader.read_u32()? as usize;
    if selector_count > limits.max_selectors {
        return None;
    }
    let mut selectors = BTreeMap::new();
    for _ in 0..selector_count {
        let key_len = reader.read_u32()? as usize;
        if key_len == 0 || key_len > limits.max_selector_bytes {
            return None;
        }
        let key = std::str::from_utf8(reader.read_bytes(key_len)?)
            .ok()?
            .to_owned();
        let child = decode_rule_index_body(reader, depth + 1, limits)?;
        if selectors.insert(key, Arc::new(child)).is_some() {
            return None;
        }
    }

    let cached_payload_bytes =
        RuleIndex::compute_payload_bytes(&exact, &suffix, &keywords, &regex, &selectors);
    Some(RuleIndex {
        exact,
        suffix,
        keywords,
        regex,
        selectors,
        selector_map,
        rule_count,
        skipped_unsupported_count,
        cached_payload_bytes,
    })
}

fn encode_fst(fst: &FstDomainSet, out: &mut Vec<u8>) -> Option<()> {
    out.extend_from_slice(&(fst.len() as u64).to_le_bytes());
    out.extend_from_slice(&fst.root().to_le_bytes());
    let raw = fst.raw_bytes();
    out.extend_from_slice(&u32::try_from(raw.len()).ok()?.to_le_bytes());
    out.extend_from_slice(raw);
    Some(())
}

fn decode_fst(reader: &mut BinaryReader<'_>) -> Option<FstDomainSet> {
    let len = usize::try_from(reader.read_u64()?).ok()?;
    let root = reader.read_u32()?;
    let byte_len = reader.read_u32()? as usize;
    let raw = reader.read_bytes(byte_len)?.to_vec().into_boxed_slice();
    FstDomainSet::from_validated_parts(raw, root, len)
}

fn encode_compact(set: &CompactDomainSet, out: &mut Vec<u8>) -> Option<()> {
    out.extend_from_slice(&u32::try_from(set.ends.len()).ok()?.to_le_bytes());
    for &end in &set.ends {
        out.extend_from_slice(&end.to_le_bytes());
    }
    out.extend_from_slice(&u32::try_from(set.bytes.len()).ok()?.to_le_bytes());
    out.extend_from_slice(&set.bytes);
    Some(())
}

fn decode_compact(reader: &mut BinaryReader<'_>) -> Option<CompactDomainSet> {
    let ends_len = reader.read_u32()? as usize;
    let ends_bytes = reader.read_bytes(ends_len.checked_mul(4)?)?;
    let (chunks, remainder) = ends_bytes.as_chunks::<4>();
    if !remainder.is_empty() {
        return None;
    }
    let mut ends = Vec::with_capacity(ends_len);
    for &chunk in chunks {
        ends.push(u32::from_le_bytes(chunk));
    }
    let byte_len = reader.read_u32()? as usize;
    let bytes = reader.read_bytes(byte_len)?.to_vec().into_boxed_slice();
    CompactDomainSet::from_validated_parts(bytes, ends.into_boxed_slice())
}

fn encode_regex_branches(
    branches: &[Vec<RegexToken>],
    depth: usize,
    out: &mut Vec<u8>,
) -> Option<()> {
    if depth > MAX_REGEX_GROUP_DEPTH {
        return None;
    }
    out.extend_from_slice(&u32::try_from(branches.len()).ok()?.to_le_bytes());
    for branch in branches {
        out.extend_from_slice(&u32::try_from(branch.len()).ok()?.to_le_bytes());
        for token in branch {
            out.extend_from_slice(&u32::try_from(token.min).ok()?.to_le_bytes());
            match token.max {
                None => out.push(0),
                Some(max) => {
                    out.push(1);
                    out.extend_from_slice(&u32::try_from(max).ok()?.to_le_bytes());
                }
            }
            match &token.atom {
                RegexAtom::Literal(ch) => {
                    out.push(0);
                    out.extend_from_slice(&u32::from(*ch).to_le_bytes());
                }
                RegexAtom::Any => out.push(1),
                RegexAtom::Class { ranges, negated } => {
                    out.push(2);
                    out.push(u8::from(*negated));
                    out.extend_from_slice(&u32::try_from(ranges.len()).ok()?.to_le_bytes());
                    for &(start, end) in ranges {
                        out.extend_from_slice(&u32::from(start).to_le_bytes());
                        out.extend_from_slice(&u32::from(end).to_le_bytes());
                    }
                }
                RegexAtom::Group(nested) => {
                    out.push(3);
                    encode_regex_branches(nested, depth + 1, out)?;
                }
            }
        }
    }
    Some(())
}

fn decode_regex_branches(
    reader: &mut BinaryReader<'_>,
    depth: usize,
    total_tokens: &mut usize,
    max_program: usize,
) -> Option<Vec<Vec<RegexToken>>> {
    if depth > MAX_REGEX_GROUP_DEPTH {
        return None;
    }
    let branch_count = reader.read_u32()? as usize;
    if branch_count > max_program {
        return None;
    }
    let mut branches = Vec::with_capacity(branch_count.min(64));
    for _ in 0..branch_count {
        let token_count = reader.read_u32()? as usize;
        *total_tokens = total_tokens.checked_add(token_count)?;
        if *total_tokens > max_program {
            return None;
        }
        let mut tokens = Vec::with_capacity(token_count);
        for _ in 0..token_count {
            let min = reader.read_u32()? as usize;
            let max = match reader.read_u8()? {
                0 => None,
                1 => Some(reader.read_u32()? as usize),
                _ => return None,
            };
            let atom = match reader.read_u8()? {
                0 => RegexAtom::Literal(char::from_u32(reader.read_u32()?)?),
                1 => RegexAtom::Any,
                2 => {
                    let negated = match reader.read_u8()? {
                        0 => false,
                        1 => true,
                        _ => return None,
                    };
                    let range_count = reader.read_u32()? as usize;
                    if range_count > max_program {
                        return None;
                    }
                    let mut ranges = Vec::with_capacity(range_count);
                    for _ in 0..range_count {
                        let start = char::from_u32(reader.read_u32()?)?;
                        let end = char::from_u32(reader.read_u32()?)?;
                        ranges.push((start, end));
                    }
                    RegexAtom::Class { ranges, negated }
                }
                3 => RegexAtom::Group(decode_regex_branches(
                    reader,
                    depth + 1,
                    total_tokens,
                    max_program,
                )?),
                _ => return None,
            };
            tokens.push(RegexToken { atom, min, max });
        }
        branches.push(tokens);
    }
    Some(branches)
}

fn parse_dat_domain(payload: &[u8]) -> Result<DatDomain<'_>, RuleParseError> {
    let mut reader = DatReader::new(payload);
    let mut kind = 0_u64;
    let mut value = None;
    while let Some((field, wire)) = reader.read_key()? {
        match (field, wire) {
            (1, WIRE_VARINT) => kind = reader.read_varint()?,
            (2, WIRE_LEN_DELIM) => {
                if value.is_some() {
                    return Err(RuleParseError::InvalidDat);
                }
                value = Some(
                    std::str::from_utf8(reader.read_length_delimited()?)
                        .map_err(|_| RuleParseError::InvalidDat)?,
                );
            }
            _ => reader.skip_field(wire)?,
        }
    }
    let value = value.ok_or(RuleParseError::InvalidDat)?;
    Ok(DatDomain { kind, value })
}

fn normalize_dat_selector(selector: &str, limits: RuleLimits) -> Result<String, RuleParseError> {
    if selector.is_empty() {
        return Err(RuleParseError::InvalidDatSelector);
    }
    if selector.len() > limits.max_selector_bytes {
        return Err(RuleParseError::DatSelectorTooLong);
    }
    normalize_rule_set_selector(selector, limits.max_selector_bytes)
        .ok_or(RuleParseError::InvalidDatSelector)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn domain(value: &str) -> CanonicalDomain {
        CanonicalDomain::parse(value).expect("valid domain")
    }

    #[test]
    fn parses_json_and_applies_exact_suffix_regex_priority() {
        let index = RuleIndex::parse_json(
            r#"{"domain":"WWW.Example.COM.","domain_suffix":["example.com"],"domain_keyword":"keyword","domain_regex":"^api\\.test\\.com$"}"#,
        )
        .expect("valid JSON rules");

        assert_eq!(index.rule_count(), 4);
        assert_eq!(
            index.matches(&domain("www.example.com")),
            Some(RuleMatch::Exact)
        );
        assert_eq!(
            index.matches(&domain("a.example.com")),
            Some(RuleMatch::Suffix { label_count: 2 })
        );
        assert_eq!(
            index.matches(&domain("api.test.com")),
            Some(RuleMatch::Regex { ordinal: 0 })
        );
        assert_eq!(
            index.matches(&domain("has-keyword.test")),
            Some(RuleMatch::Keyword { ordinal: 0 })
        );
        assert_eq!(
            RuleIndex::parse_json(r#"{"domain":[]}"#)
                .expect("legacy empty rule lists remain valid")
                .rule_count(),
            0
        );
    }

    #[test]
    fn parses_sing_box_source_domain_projection_and_ignores_other_rule_fields() {
        let index = RuleIndex::parse_json(
            r#"{
                "version": 2,
                "rules": [
                    {
                        "domain": "exact.example",
                        "domain_suffix": ["suffix.example"],
                        "network": "tcp",
                        "invert": true
                    },
                    {
                        "domain_keyword": "keyword",
                        "domain_regex": "^api[0-9]+\\.example$",
                        "query_type": ["A"]
                    },
                    {
                        "ip_cidr": ["192.0.2.0/24"]
                    }
                ]
            }"#,
        )
        .expect("supported sing-box domain fields should be projected");

        assert_eq!(index.rule_count(), 4);
        assert_eq!(
            index.matches(&domain("exact.example")),
            Some(RuleMatch::Exact)
        );
        assert_eq!(
            index.matches(&domain("www.suffix.example")),
            Some(RuleMatch::Suffix { label_count: 2 })
        );
        assert_eq!(
            index.matches(&domain("has-keyword.example")),
            Some(RuleMatch::Keyword { ordinal: 0 })
        );
        assert_eq!(
            index.matches(&domain("api12.example")),
            Some(RuleMatch::Regex { ordinal: 0 })
        );
    }

    #[test]
    fn sing_box_source_ignores_unsupported_fields_and_tracks_partial_coverage() {
        let high_version =
            RuleIndex::parse_json(r#"{"version":6,"rules":[{"domain":"example.test"}]}"#)
                .expect("JSON parser only validates JSON syntax");
        assert_eq!(high_version.rule_count(), 1);
        assert_eq!(high_version.skipped_unsupported_count(), 0);
        assert!(!high_version.load_summary().is_partial());

        let ip_only =
            RuleIndex::parse_json(r#"{"version":2,"rules":[{"ip_cidr":"192.0.2.0/24"}]}"#)
                .expect("unsupported sing-box rule types should be ignored");
        assert_eq!(ip_only.rule_count(), 0);
        assert_eq!(ip_only.skipped_unsupported_count(), 1);
        assert!(ip_only.load_summary().is_partial());

        let invalid = RuleIndex::parse_json(r#"{"version":2,"rules":"#);
        assert!(matches!(invalid, Err(RuleParseError::InvalidJson)));
    }

    #[test]
    fn parses_clash_with_line_numbers_and_longest_suffix() {
        let index = RuleIndex::parse_clash(
            "# comment\nDOMAIN-SUFFIX,example.com\nDOMAIN-SUFFIX,api.example.com\nDOMAIN,exact.test\n",
        )
        .expect("valid clash rules");

        assert_eq!(
            index.matches(&domain("www.api.example.com")),
            Some(RuleMatch::Suffix { label_count: 3 })
        );
        assert_eq!(index.matches(&domain("exact.test")), Some(RuleMatch::Exact));
        assert!(matches!(
            RuleIndex::parse_clash("DOMAIN,example.com,extra\n"),
            Err(RuleParseError::InvalidFieldCount { line: 1 })
        ));
    }

    #[test]
    fn json_ignores_unknown_fields_and_supports_grouped_regex_alternation() {
        let unknown = RuleIndex::parse_json(r#"{"unknown":"example.com"}"#)
            .expect("valid JSON with unknown fields should not fail");
        assert_eq!(unknown.rule_count(), 0);
        assert_eq!(unknown.skipped_unsupported_count(), 1);

        let grouped = RuleIndex::parse_json(
            r#"{
                "version": 2,
                "rules": [
                    {
                        "domain": ["account-cn.alibabacloud.com"],
                        "domain_regex": [
                            ".+\\.awsdns-cn-[0-9][0-9]\\.(biz|com|net|top)$",
                            "(?:foo|bar)\\.example\\.com$",
                            "(?=lookahead)\\.example\\.com$"
                        ]
                    }
                ]
            }"#,
        )
        .expect("grouped regex should load and unsupported lookahead should be skipped");
        assert_eq!(grouped.rule_count(), 3);
        assert_eq!(grouped.skipped_unsupported_count(), 1);
        assert!(grouped.load_summary().is_partial());
        assert!(matches!(
            grouped.matches(&domain("ns.awsdns-cn-01.biz")),
            Some(RuleMatch::Regex { ordinal: 0 })
        ));
        assert!(matches!(
            grouped.matches(&domain("ns.awsdns-cn-99.top")),
            Some(RuleMatch::Regex { ordinal: 0 })
        ));
        assert_eq!(grouped.matches(&domain("ns.awsdns-cn-99.org")), None);
        assert!(matches!(
            grouped.matches(&domain("bar.example.com")),
            Some(RuleMatch::Regex { ordinal: 1 })
        ));

        assert!(matches!(
            RuleIndex::parse_clash("DOMAIN,*.example.com\n"),
            Err(RuleParseError::InvalidDomain { line: 1 })
        ));
        assert!(matches!(
            RuleIndex::parse_clash("DOMAIN-REGEX,(?=foo)\\.example\\.com\n"),
            Err(RuleParseError::UnsupportedRegex { line: 1 })
        ));
    }

    #[test]
    fn supports_restricted_regex_atoms_without_external_dependency() {
        let index = RuleIndex::parse_clash(
            "DOMAIN-REGEX,^api[0-9]+\\.example\\.com$\nDOMAIN-REGEX,.*\\.internal\\.test$\n",
        )
        .expect("valid regex rules");

        assert!(matches!(
            index.matches(&domain("api12.example.com")),
            Some(RuleMatch::Regex { ordinal: 0 })
        ));
        assert!(matches!(
            index.matches(&domain("a.internal.test")),
            Some(RuleMatch::Regex { ordinal: 1 })
        ));
        assert_eq!(index.matches(&domain("api.example.com")), None);
    }

    #[test]
    fn enforces_limits_and_hides_rule_contents_in_debug() {
        let limits = RuleLimits {
            max_rules: 1,
            ..RuleLimits::default()
        };
        assert!(matches!(
            RuleIndex::parse_clash_with_limits("DOMAIN,a.example\nDOMAIN,b.example\n", limits),
            Err(RuleParseError::TooManyRules)
        ));
        let debug = format!(
            "{:?}",
            RuleIndex::parse_clash("DOMAIN,secret.example\n").unwrap()
        );
        assert!(!debug.contains("secret.example"));
    }

    fn varint(value: u64) -> Vec<u8> {
        let mut value = value;
        let mut bytes = Vec::new();
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            bytes.push(byte);
            if value == 0 {
                return bytes;
            }
        }
    }

    fn field(number: u64, wire: u64, payload: &[u8]) -> Vec<u8> {
        let mut bytes = varint((number << 3) | wire);
        if wire == u64::from(WIRE_LEN_DELIM) {
            bytes.extend(varint(payload.len() as u64));
        }
        bytes.extend(payload);
        bytes
    }

    fn dat_domain(kind: u64, value: &str) -> Vec<u8> {
        let mut bytes = field(1, u64::from(WIRE_VARINT), &varint(kind));
        bytes.extend(field(2, u64::from(WIRE_LEN_DELIM), value.as_bytes()));
        bytes
    }

    fn dat_site(selector: &str, domains: &[(u64, &str)]) -> Vec<u8> {
        let mut site = field(1, u64::from(WIRE_LEN_DELIM), selector.as_bytes());
        for (kind, value) in domains {
            site.extend(field(
                2,
                u64::from(WIRE_LEN_DELIM),
                &dat_domain(*kind, value),
            ));
        }
        field(1, u64::from(WIRE_LEN_DELIM), &site)
    }

    #[test]
    fn parses_geosite_dat_selectors_and_domain_types() {
        let mut input = dat_site(
            "CN",
            &[
                (0, "keyword"),
                (1, "^api[0-9]+\\.example\\.com$"),
                (2, "suffix.example"),
                (3, "exact.example"),
            ],
        );
        input.extend(dat_site("GEOLOCATION-!CN", &[(3, "external.example")]));

        let index = RuleIndex::parse_dat(&input).expect("valid geosite.dat payload");
        assert_eq!(index.selector_count(), 2);
        assert_eq!(index.selector("cn").unwrap().keyword_count(), 1);
        let cn = index.selector("cn").unwrap();
        assert_eq!(
            cn.matches(&domain("keyword.example")),
            Some(RuleMatch::Keyword { ordinal: 0 })
        );
        assert_eq!(
            cn.matches(&domain("api12.example.com")),
            Some(RuleMatch::Regex { ordinal: 0 })
        );
        assert_eq!(
            cn.matches(&domain("a.suffix.example")),
            Some(RuleMatch::Suffix { label_count: 2 })
        );
        assert_eq!(cn.matches(&domain("exact.example")), Some(RuleMatch::Exact));
        assert_eq!(
            index
                .selector("geolocation-!cn")
                .unwrap()
                .matches(&domain("external.example")),
            Some(RuleMatch::Exact)
        );
        assert!(!format!("{index:?}").contains("suffix.example"));
    }

    #[test]
    fn dat_parser_rejects_duplicates_malformed_payload_and_limits() {
        let mut duplicate = dat_site("cn", &[(3, "example.test")]);
        duplicate.extend(dat_site("CN", &[(3, "other.test")]));
        assert!(matches!(
            RuleIndex::parse_dat(&duplicate),
            Err(RuleParseError::InvalidDatSelector)
        ));

        assert!(matches!(
            RuleIndex::parse_dat(&[0x0a, 0x05, 0x0a]),
            Err(RuleParseError::InvalidDat)
        ));
        let input = dat_site("cn", &[(3, "example.test")]);
        assert!(matches!(
            RuleIndex::parse_dat_with_limits(
                &input,
                RuleLimits {
                    max_selectors: 0,
                    ..RuleLimits::default()
                },
                DatSelection::All,
            ),
            Err(RuleParseError::TooManySelectors)
        ));
        assert!(matches!(
            RuleIndex::parse_dat_with_limits(
                &input,
                RuleLimits {
                    max_selector_bytes: 1,
                    ..RuleLimits::default()
                },
                DatSelection::All,
            ),
            Err(RuleParseError::DatSelectorTooLong)
        ));
    }

    #[test]
    fn dat_parser_skips_unsupported_regex_and_keeps_other_domains() {
        let input = dat_site("cn", &[(1, "(?=foo)"), (3, "example.test")]);
        let index = RuleIndex::parse_dat(&input).expect("unsupported regex is best effort");
        assert_eq!(index.skipped_unsupported_count(), 1);
        assert!(index.load_summary().is_partial());
        assert!(
            index
                .selector("cn")
                .unwrap()
                .matches(&domain("example.test"))
                .is_some()
        );
    }

    fn selectors(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn geosite_fixture() -> Vec<u8> {
        let mut input = dat_site("CN", &[(2, "cn"), (3, "exact.cn.example")]);
        input.extend(dat_site("gfw", &[(2, "blocked.example")]));
        input.extend(dat_site(
            "category-ads-all",
            &[
                (2, "ads1.example"),
                (2, "ads2.example"),
                (2, "ads3.example"),
            ],
        ));
        input
    }

    #[test]
    fn dat_selection_indexes_only_referenced_selectors_and_counts_loaded_rules() {
        let input = geosite_fixture();
        let wanted = selectors(&["cn", "gfw"]);
        let limits = RuleLimits::default().with_max_rules(3);

        let index =
            RuleIndex::parse_dat_with_limits(&input, limits, DatSelection::Only(&wanted)).unwrap();
        assert!(index.is_selector_map());
        assert_eq!(index.selector_count(), 2);
        assert_eq!(index.rule_count(), 3);
        assert!(index.selector("category-ads-all").is_none());
        assert_eq!(
            index
                .selector("gfw")
                .unwrap()
                .matches(&domain("www.blocked.example")),
            Some(RuleMatch::Suffix { label_count: 2 })
        );

        // 全量加载会把未引用的 3 条广告规则计入上限。
        assert_eq!(
            RuleIndex::parse_dat_with_limits(&input, limits, DatSelection::All),
            Err(RuleParseError::TooManyRules)
        );
    }

    #[test]
    fn dat_selection_only_checks_structure_of_unreferenced_selectors() {
        let wanted = selectors(&["cn"]);
        let mut input = dat_site("cn", &[(3, "example.test")]);
        // 未引用 selector 中的未知 domain 类型和非法域名不解码，因此不影响加载。
        input.extend(dat_site("bad-content", &[(9, "x"), (3, "*.invalid")]));
        let index = RuleIndex::parse_dat_with_limits(
            &input,
            RuleLimits::default(),
            DatSelection::Only(&wanted),
        )
        .unwrap();
        assert_eq!(index.selector_count(), 1);
        assert_eq!(
            RuleIndex::parse_dat(&input),
            Err(RuleParseError::UnsupportedDatDomainType)
        );

        // 未引用 selector 的 protobuf 框架截断、非法或重复 selector 仍然拒绝。
        let mut truncated_site = field(1, u64::from(WIRE_LEN_DELIM), b"broken");
        truncated_site.extend([0x12, 0x05, 0x0a]);
        let mut truncated = dat_site("cn", &[(3, "example.test")]);
        truncated.extend(field(1, u64::from(WIRE_LEN_DELIM), &truncated_site));
        assert_eq!(
            RuleIndex::parse_dat_with_limits(
                &truncated,
                RuleLimits::default(),
                DatSelection::Only(&wanted)
            ),
            Err(RuleParseError::InvalidDat)
        );
        let mut duplicate = dat_site("cn", &[(3, "example.test")]);
        duplicate.extend(dat_site("other", &[]));
        duplicate.extend(dat_site("OTHER", &[]));
        assert_eq!(
            RuleIndex::parse_dat_with_limits(
                &duplicate,
                RuleLimits::default(),
                DatSelection::Only(&wanted)
            ),
            Err(RuleParseError::InvalidDatSelector)
        );
    }

    #[test]
    fn dat_selection_rejects_missing_referenced_selector_with_diagnostic() {
        let input = dat_site("cn", &[(3, "example.test")]);
        let wanted = selectors(&["cn", "gfw"]);
        let error = RuleIndex::parse_dat_with_limits(
            &input,
            RuleLimits::default(),
            DatSelection::Only(&wanted),
        )
        .unwrap_err();
        assert_eq!(
            error,
            RuleParseError::DatSelectorNotFound {
                selector: "gfw".to_owned()
            }
        );
        let diagnostic = error.diagnostic(RuleLimits::default());
        assert_eq!(diagnostic.code, "RULE_DAT_SELECTOR_NOT_FOUND");
        assert!(diagnostic.message.contains("选择器=gfw"));
    }

    #[test]
    fn dat_selection_without_references_keeps_selector_map_kind() {
        let empty = BTreeSet::new();
        let index = RuleIndex::parse_dat_with_limits(
            &geosite_fixture(),
            RuleLimits::default(),
            DatSelection::Only(&empty),
        )
        .unwrap();
        assert!(index.is_selector_map());
        assert_eq!(index.selector_count(), 0);
        assert!(index.is_empty());
        assert_eq!(
            RuleIndex::parse_dat_with_limits(
                &[],
                RuleLimits::default(),
                DatSelection::Only(&empty)
            ),
            Err(RuleParseError::InvalidDat)
        );
    }

    #[test]
    fn binary_cache_roundtrips_json_and_dat_and_rejects_mismatch_or_tampering() {
        let json_index = RuleIndex::parse_json(
            r#"{
                "version": 2,
                "rules": [{
                    "domain": ["exact.example.com", "exact.example.com"],
                    "domain_suffix": ["cn.example.com", "api.cn.example.com", "net.example.com"],
                    "domain_keyword": ["tracker", "ads"],
                    "domain_regex": ["^(?:a|b)[0-9]+\\.regex\\.test$"]
                }]
            }"#,
        )
        .unwrap();
        assert_eq!(json_index.exact_count(), 1);
        assert_eq!(json_index.suffix_count(), 3);
        assert_eq!(json_index.keyword_count(), 2);
        assert_eq!(json_index.regex_count(), 1);

        let key = RuleBinaryCacheKey {
            source_hash: "abc123",
            format: RuleSetFormat::Json,
            limits: RuleLimits::default(),
            selection: DatSelection::All,
        };
        let encoded = json_index.encode_binary(&key).expect("encode json index");
        let decoded = RuleIndex::decode_binary(&encoded, &key).expect("decode json index");
        assert_eq!(decoded, json_index);
        assert_eq!(
            decoded.matches(&domain("exact.example.com")),
            Some(RuleMatch::Exact)
        );
        assert_eq!(
            decoded.matches(&domain("v1.api.cn.example.com")),
            Some(RuleMatch::Suffix { label_count: 4 })
        );
        assert_eq!(
            decoded.matches(&domain("a42.regex.test")),
            Some(RuleMatch::Regex { ordinal: 0 })
        );

        // 来源哈希变化必须使缓存失效。
        let other_key = RuleBinaryCacheKey {
            source_hash: "def456",
            ..key
        };
        assert!(RuleIndex::decode_binary(&encoded, &other_key).is_none());

        // 篡改任一字节必须被 SHA-256 校验尾拒绝。
        let mut tampered = encoded.clone();
        tampered[42] ^= 0xFF;
        assert!(RuleIndex::decode_binary(&tampered, &key).is_none());

        // DAT selector map 也能无损往返并在 selector 集合变更时失效。
        let wanted = selectors(&["cn", "gfw"]);
        let dat_index = RuleIndex::parse_dat_with_limits(
            &geosite_fixture(),
            RuleLimits::default(),
            DatSelection::Only(&wanted),
        )
        .unwrap();
        let dat_key = RuleBinaryCacheKey {
            source_hash: "dat-hash",
            format: RuleSetFormat::Dat,
            limits: RuleLimits::default(),
            selection: DatSelection::Only(&wanted),
        };
        let encoded_dat = dat_index.encode_binary(&dat_key).expect("encode dat index");
        let decoded_dat =
            RuleIndex::decode_binary(&encoded_dat, &dat_key).expect("decode dat index");
        assert_eq!(decoded_dat, dat_index);

        let smaller = selectors(&["cn"]);
        let changed_selection = RuleBinaryCacheKey {
            selection: DatSelection::Only(&smaller),
            ..dat_key
        };
        assert!(RuleIndex::decode_binary(&encoded_dat, &changed_selection).is_none());
    }
}
