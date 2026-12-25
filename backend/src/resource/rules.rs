//! 受限规则集的解析、规范化和不可变匹配索引。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::sync::Arc;

use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use thiserror::Error;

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

/// 冻结后的紧凑有序字符串集合：将去重排序后的域名/关键字连续存放于单一字节缓冲，
/// 并以结束偏移数组支持 `O(log N)` 二分查找与零拷贝遍历，避免逐条 `String` 堆分配与 BTree 空槽。
#[derive(Clone, Default, Eq, PartialEq)]
struct CompactDomainSet {
    bytes: Box<[u8]>,
    ends: Box<[u32]>,
}

impl CompactDomainSet {
    fn from_domains(domains: BTreeSet<CanonicalDomain>) -> Result<Self, RuleParseError> {
        Self::from_sorted_strs(domains.iter().map(CanonicalDomain::as_str), domains.len())
    }

    fn from_strings(strings: BTreeSet<String>) -> Result<Self, RuleParseError> {
        Self::from_sorted_strs(strings.iter().map(String::as_str), strings.len())
    }

    fn from_sorted_strs<'a>(
        items: impl Iterator<Item = &'a str> + Clone,
        len: usize,
    ) -> Result<Self, RuleParseError> {
        if len == 0 {
            return Ok(Self::default());
        }
        let total_bytes: usize = items.clone().map(str::len).sum();
        if total_bytes > u32::MAX as usize {
            return Err(RuleParseError::InputTooLarge);
        }
        let mut bytes = Vec::with_capacity(total_bytes);
        let mut ends = Vec::with_capacity(len);
        for item in items {
            bytes.extend_from_slice(item.as_bytes());
            ends.push(bytes.len() as u32);
        }
        Ok(Self {
            bytes: bytes.into_boxed_slice(),
            ends: ends.into_boxed_slice(),
        })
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

    fn contains(&self, needle: &str) -> bool {
        let target = needle.as_bytes();
        let mut low = 0;
        let mut high = self.ends.len();
        while low < high {
            let mid = low + (high - low) / 2;
            match self.slice_bytes(mid).cmp(target) {
                std::cmp::Ordering::Less => low = mid + 1,
                std::cmp::Ordering::Greater => high = mid,
                std::cmp::Ordering::Equal => return true,
            }
        }
        false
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

#[derive(Clone, Eq, PartialEq)]
pub struct RuleIndex {
    exact: CompactDomainSet,
    suffix: CompactDomainSet,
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

/// 规则解析期间使用的临时构建器；完成解析后冻结为紧凑只读的 [`RuleIndex`]。
#[derive(Default)]
struct RuleIndexBuilder {
    exact: BTreeSet<CanonicalDomain>,
    suffix: BTreeSet<CanonicalDomain>,
    keywords: BTreeSet<String>,
    regex: Vec<CompiledRegex>,
    rule_count: usize,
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
        exact: &CompactDomainSet,
        suffix: &CompactDomainSet,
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
        let exact = CompactDomainSet::default();
        let suffix = CompactDomainSet::default();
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
        builder.finish()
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
        builder.finish()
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
    fn finish(mut self) -> Result<RuleIndex, RuleParseError> {
        for regex in &mut self.regex {
            regex.shrink_to_fit();
        }
        self.regex.shrink_to_fit();
        let exact = CompactDomainSet::from_domains(self.exact)?;
        let suffix = CompactDomainSet::from_domains(self.suffix)?;
        let keywords = CompactDomainSet::from_strings(self.keywords)?;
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
            rule_count: self.rule_count,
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
        let inserted = match kind {
            RuleKind::Exact => self.exact.insert(domain),
            RuleKind::Suffix => self.suffix.insert(domain),
        };
        if inserted {
            self.bump_rule_count(limits)?;
        }
        Ok(())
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
        self.bump_rule_count(limits)
    }

    fn add_keyword(&mut self, value: &str, limits: RuleLimits) -> Result<(), RuleParseError> {
        if value.len() > limits.max_rule_bytes || value.is_empty() {
            return Err(RuleParseError::InvalidKeyword);
        }
        let value = value.to_ascii_lowercase();
        if self.keywords.insert(value) {
            self.bump_rule_count(limits)?;
        }
        Ok(())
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

    fn bump_rule_count(&mut self, limits: RuleLimits) -> Result<(), RuleParseError> {
        if self.rule_count >= limits.max_rules {
            return Err(RuleParseError::TooManyRules);
        }
        self.rule_count += 1;
        Ok(())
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
    builder.finish()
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
}
