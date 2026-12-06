use std::fmt;
use std::time::Duration;

use hickory_proto::{
    op::{Edns, Message, MessageType, OpCode, Query, ResponseCode},
    rr::{
        DNSClass, Name, RData, Record, RecordType,
        rdata::opt::{ClientSubnet, EdnsCode, EdnsOption},
    },
};
use thiserror::Error;

/// transport/upstream 为一条 DNS wire message 分配的关联 ID。
///
/// canonical message 内部始终使用 ID 0；adapter 在编码请求时显式设置该值，
/// 并在接受响应前把同一个值交回校验器。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DnsMessageId(u16);

impl DnsMessageId {
    pub const fn new(value: u16) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u16 {
        self.0
    }
}

/// 经过大小写和根点规范化的 DNS question。
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct CanonicalQuestion {
    name: Name,
    query_type: RecordType,
    query_class: DNSClass,
}

impl fmt::Debug for CanonicalQuestion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CanonicalQuestion")
            .field("label_count", &self.name.num_labels())
            .field("query_type", &self.query_type)
            .field("query_class", &self.query_class)
            .finish()
    }
}

impl CanonicalQuestion {
    fn from_query(query: &Query) -> Self {
        let mut name = query.name().to_lowercase();
        name.set_fqdn(true);
        Self {
            name,
            query_type: query.query_type(),
            query_class: query.query_class(),
        }
    }

    fn to_query(&self) -> Query {
        let mut query = Query::query(self.name.clone(), self.query_type);
        query.set_query_class(self.query_class);
        query
    }

    pub fn name(&self) -> &Name {
        &self.name
    }

    pub fn query_type(&self) -> RecordType {
        self.query_type
    }

    pub fn query_class(&self) -> DNSClass {
        self.query_class
    }
}

/// 与 transport envelope 和客户端 DNS ID 解耦的 query。
#[derive(Clone, Eq, PartialEq)]
pub struct CanonicalQuery {
    message: Message,
    question: CanonicalQuestion,
}

impl fmt::Debug for CanonicalQuery {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let edns = self.message.edns.as_ref();
        formatter
            .debug_struct("CanonicalQuery")
            .field("question", &self.question)
            .field(
                "recursion_desired",
                &self.message.metadata.recursion_desired,
            )
            .field("authentic_data", &self.message.metadata.authentic_data)
            .field(
                "checking_disabled",
                &self.message.metadata.checking_disabled,
            )
            .field("edns_present", &edns.is_some())
            .field(
                "dnssec_ok",
                &edns.is_some_and(|edns| edns.flags().dnssec_ok),
            )
            .finish()
    }
}

impl CanonicalQuery {
    pub fn from_message(message: Message) -> Result<Self, CanonicalMessageError> {
        validate_common(&message, MessageType::Query)?;

        let question = CanonicalQuestion::from_query(&message.queries[0]);
        let mut canonical = Message::new(0, MessageType::Query, OpCode::Query);
        canonical.metadata.recursion_desired = message.metadata.recursion_desired;
        canonical.metadata.authentic_data = message.metadata.authentic_data;
        canonical.metadata.checking_disabled = message.metadata.checking_disabled;
        canonical.add_query(question.to_query());
        if let Some(edns) = message.edns.clone() {
            canonical.set_edns(edns);
        }

        Ok(Self {
            message: canonical,
            question,
        })
    }

    pub fn question(&self) -> &CanonicalQuestion {
        &self.question
    }

    pub fn as_message(&self) -> &Message {
        &self.message
    }

    /// 返回 canonical query 当前携带的首个 ECS；不存在时返回 `None`。
    pub(crate) fn edns_client_subnet(&self) -> Option<ClientSubnet> {
        match self.message.edns.as_ref()?.option(EdnsCode::Subnet)? {
            EdnsOption::Subnet(subnet) => Some(*subnet),
            _ => None,
        }
    }

    /// 创建只替换 ECS 的 canonical query，并保留其他 EDNS flags/options。
    ///
    /// `None` 只删除 ECS；即使 EDNS 中已无其他 option，也保留原有 EDNS envelope。
    pub(crate) fn with_edns_client_subnet(&self, subnet: Option<ClientSubnet>) -> Self {
        let mut query = self.clone();
        if let Some(edns) = query.message.edns.as_mut() {
            edns.options_mut().remove(EdnsCode::Subnet);
        }
        if let Some(subnet) = subnet {
            query
                .message
                .edns
                .get_or_insert_with(Edns::new)
                .options_mut()
                .insert(EdnsOption::Subnet(subnet));
        }
        query
    }

    /// 为 transport/upstream 编码创建带关联 ID 的副本，不修改 canonical query。
    pub fn message_with_id(&self, id: DnsMessageId) -> Message {
        let mut message = self.message.clone();
        message.metadata.id = id.value();
        message
    }

    pub fn into_message(self) -> Message {
        self.message
    }
}

impl TryFrom<Message> for CanonicalQuery {
    type Error = CanonicalMessageError;

    fn try_from(message: Message) -> Result<Self, Self::Error> {
        Self::from_message(message)
    }
}

/// DNS response 的稳定行为分类。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ResponseClass {
    Positive,
    NoData,
    NxDomain,
    Refused,
    ServFail,
    Truncated,
    Other(ResponseCode),
}

/// 从 response RR 中提取的原始 TTL 信息。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct TtlMetadata {
    pub min_ttl: Option<u32>,
    pub negative_ttl: Option<u32>,
}

/// 已完成协议校验且不含上游 DNS ID 的 response。
#[derive(Clone, Eq, PartialEq)]
pub struct CanonicalResponse {
    message: Message,
    class: ResponseClass,
    ttl: TtlMetadata,
}

impl fmt::Debug for CanonicalResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let question = CanonicalQuestion::from_query(&self.message.queries[0]);
        let edns = self.message.edns.as_ref();
        formatter
            .debug_struct("CanonicalResponse")
            .field("question", &question)
            .field("class", &self.class)
            .field("answer_count", &self.message.answers.len())
            .field("authority_count", &self.message.authorities.len())
            .field("additional_count", &self.message.additionals.len())
            .field("authoritative", &self.message.metadata.authoritative)
            .field("truncated", &self.message.metadata.truncation)
            .field(
                "recursion_available",
                &self.message.metadata.recursion_available,
            )
            .field("authentic_data", &self.message.metadata.authentic_data)
            .field(
                "checking_disabled",
                &self.message.metadata.checking_disabled,
            )
            .field("edns_present", &edns.is_some())
            .field(
                "dnssec_ok",
                &edns.is_some_and(|edns| edns.flags().dnssec_ok),
            )
            .field("ttl", &self.ttl)
            .finish()
    }
}

impl CanonicalResponse {
    pub(crate) fn response_with_code(
        query: &CanonicalQuery,
        code: ResponseCode,
        answers: impl IntoIterator<Item = Record>,
    ) -> Result<Self, CanonicalMessageError> {
        let mut message = Message::response(0, OpCode::Query);
        message.metadata.recursion_desired = query.as_message().metadata.recursion_desired;
        message.metadata.checking_disabled = query.as_message().metadata.checking_disabled;
        message.metadata.response_code = code;
        message.add_query(query.question().to_query());
        message.add_answers(answers);
        Self::from_message(message, query, DnsMessageId::new(0))
    }

    /// 构造带 answer records 的 canonical 成功响应。
    pub(crate) fn response_with_answers(
        query: &CanonicalQuery,
        answers: impl IntoIterator<Item = Record>,
    ) -> Result<Self, CanonicalMessageError> {
        Self::response_with_code(query, ResponseCode::NoError, answers)
    }

    /// 构造不携带 transport envelope 的空错误响应。
    pub(crate) fn empty_response(
        query: &CanonicalQuery,
        code: ResponseCode,
    ) -> Result<Self, CanonicalMessageError> {
        Self::response_with_code(query, code, std::iter::empty())
    }

    pub fn from_message(
        mut message: Message,
        expected_query: &CanonicalQuery,
        expected_id: DnsMessageId,
    ) -> Result<Self, CanonicalMessageError> {
        validate_common(&message, MessageType::Response)?;

        if message.metadata.id != expected_id.value() {
            return Err(CanonicalMessageError::MessageIdMismatch {
                expected: expected_id.value(),
                actual: message.metadata.id,
            });
        }

        let actual_question = CanonicalQuestion::from_query(&message.queries[0]);
        if &actual_question != expected_query.question() {
            return Err(CanonicalMessageError::QuestionMismatch);
        }

        message.metadata.id = 0;
        message.queries[0] = actual_question.to_query();
        let class = classify_response(&message);
        let ttl = extract_ttl_metadata(&message, class);

        Ok(Self {
            message,
            class,
            ttl,
        })
    }

    /// 从已通过协议校验、ID 为 0 且 question 已规范化的缓存 DNS wire 字节重建应答。
    pub fn from_canonical_wire(wire: &[u8]) -> Result<Self, CanonicalMessageError> {
        let mut message =
            Message::from_vec(wire).map_err(|_| CanonicalMessageError::InvalidWire)?;
        validate_common(&message, MessageType::Response)?;
        if message.metadata.id != 0 {
            return Err(CanonicalMessageError::MessageIdMismatch {
                expected: 0,
                actual: message.metadata.id,
            });
        }
        let actual_question = CanonicalQuestion::from_query(&message.queries[0]);
        message.queries[0] = actual_question.to_query();
        let class = classify_response(&message);
        let ttl = extract_ttl_metadata(&message, class);
        Ok(Self {
            message,
            class,
            ttl,
        })
    }

    pub fn as_message(&self) -> &Message {
        &self.message
    }

    pub fn into_message(self) -> Message {
        self.message
    }

    pub fn class(&self) -> ResponseClass {
        self.class
    }

    pub fn ttl(&self) -> TtlMetadata {
        self.ttl
    }

    /// 返回上游应答携带的首个 ECS；缓存按它的 scope 决定答案可共享的网段。
    pub(crate) fn edns_client_subnet(&self) -> Option<ClientSubnet> {
        match self.message.edns.as_ref()?.option(EdnsCode::Subnet)? {
            EdnsOption::Subnet(subnet) => Some(*subnet),
            _ => None,
        }
    }

    /// REFUSED 或 Answer 为空的有效响应只短暂缓存，避免拒绝/空结果长期遮蔽新记录。
    /// 只包含 CNAME 的成功答案并非空响应；TC 等标志不改变空 Answer 的判定。
    pub(crate) fn short_cache_ttl(&self) -> Option<Duration> {
        (self.message.metadata.response_code == ResponseCode::Refused
            || self.message.answers.is_empty())
        .then_some(Duration::from_secs(10))
    }

    /// 同步短期响应的 RR TTL 与 SOA.MINIMUM；无记录时不合成记录或改写 RCODE。
    /// 首答、fresh 命中（剩余寿命）和 stale 乐观返回均复用该函数；零值同样生效，不允许 TTL override 再次延长。
    pub(crate) fn rewrite_short_cache_ttl(&mut self, ttl: Duration) {
        if self.short_cache_ttl().is_none() {
            return;
        }
        let ttl = u32::try_from(ttl.as_secs()).unwrap_or(u32::MAX);
        for record in self
            .message
            .answers
            .iter_mut()
            .chain(&mut self.message.authorities)
            .chain(&mut self.message.additionals)
        {
            record.ttl = ttl;
            if let RData::SOA(soa) = &mut record.data {
                soa.minimum = ttl;
            }
        }
        self.ttl = extract_ttl_metadata(&self.message, self.class);
    }

    /// 对所有客户端可见 RR 应用 TTL 上下界，并同步刷新派生 TTL 元数据。
    ///
    /// `Duration::ZERO` 表示该边界未设置；调用方应在缓存写入完成后再调用，避免
    /// 客户端级覆写延长缓存条目的实际生命周期。
    pub(crate) fn clamp_ttl(&mut self, min: Option<Duration>, max: Option<Duration>) {
        let min = ttl_bound_seconds(min);
        let max = ttl_bound_seconds(max);
        for record in self
            .message
            .answers
            .iter_mut()
            .chain(&mut self.message.authorities)
            .chain(&mut self.message.additionals)
        {
            if let Some(min) = min {
                record.ttl = record.ttl.max(min);
            }
            if let Some(max) = max {
                record.ttl = record.ttl.min(max);
            }
        }
        self.ttl = extract_ttl_metadata(&self.message, self.class);
    }

    /// 按缓存中已经过的整秒递减全部 RR TTL，并同步刷新派生 TTL 元数据。
    pub(crate) fn age_ttl(&mut self, elapsed: Duration) {
        let elapsed = u32::try_from(elapsed.as_secs()).unwrap_or(u32::MAX);
        for record in self
            .message
            .answers
            .iter_mut()
            .chain(&mut self.message.authorities)
            .chain(&mut self.message.additionals)
        {
            record.ttl = record.ttl.saturating_sub(elapsed);
        }
        self.ttl = extract_ttl_metadata(&self.message, self.class);
    }

    /// 将 stale 响应中的全部 RR TTL 设置为配置的乐观应答 TTL。
    pub(crate) fn set_ttl(&mut self, ttl: Duration) {
        let ttl = u32::try_from(ttl.as_secs()).unwrap_or(u32::MAX);
        for record in self
            .message
            .answers
            .iter_mut()
            .chain(&mut self.message.authorities)
            .chain(&mut self.message.additionals)
        {
            record.ttl = ttl;
        }
        self.ttl = extract_ttl_metadata(&self.message, self.class);
    }

    /// 是否为 NODATA/NXDOMAIN 负应答。
    pub fn is_negative(&self) -> bool {
        matches!(self.class, ResponseClass::NoData | ResponseClass::NxDomain)
    }

    /// 仅对 NODATA/NXDOMAIN 把全部 RR TTL 压到 `max` 以内，并同步刷新派生 TTL 元数据。
    ///
    /// 与 [`Self::clamp_ttl`] 不同，`max` 为零时同样生效（条目剩余寿命不足 1 秒）；
    /// 完整应答、SERVFAIL/TC 保持原样，保证负缓存上限不会波及正常解析。
    pub(crate) fn cap_negative_ttl(&mut self, max: Duration) {
        if !self.is_negative() {
            return;
        }
        let max = u32::try_from(max.as_secs()).unwrap_or(u32::MAX);
        for record in self
            .message
            .answers
            .iter_mut()
            .chain(&mut self.message.authorities)
            .chain(&mut self.message.additionals)
        {
            record.ttl = record.ttl.min(max);
        }
        self.ttl = extract_ttl_metadata(&self.message, self.class);
    }

    pub fn matches_query(&self, query: &CanonicalQuery) -> bool {
        CanonicalQuestion::from_query(&self.message.queries[0]) == *query.question()
    }
}

/// 将配置时长转换为 DNS wire 可表达的秒数，零值表示未设置。
fn ttl_bound_seconds(value: Option<Duration>) -> Option<u32> {
    value
        .filter(|value| !value.is_zero())
        .map(|value| u32::try_from(value.as_secs()).unwrap_or(u32::MAX))
}

/// canonical message 构造失败的稳定分类。
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum CanonicalMessageError {
    #[error("expected DNS {expected:?}, got {actual:?}")]
    UnexpectedMessageType {
        expected: MessageType,
        actual: MessageType,
    },
    #[error("unsupported DNS opcode: {0:?}")]
    UnsupportedOpCode(OpCode),
    #[error("expected exactly one DNS question, got {0}")]
    QuestionCount(usize),
    #[error("unsupported EDNS version: {0}")]
    UnsupportedEdnsVersion(u8),
    #[error("DNS response ID mismatch: expected {expected}, got {actual}")]
    MessageIdMismatch { expected: u16, actual: u16 },
    #[error("DNS response question does not match the expected query")]
    QuestionMismatch,
    #[error("cached DNS response wire payload could not be decoded")]
    InvalidWire,
}

fn validate_common(
    message: &Message,
    expected_type: MessageType,
) -> Result<(), CanonicalMessageError> {
    if message.metadata.message_type != expected_type {
        return Err(CanonicalMessageError::UnexpectedMessageType {
            expected: expected_type,
            actual: message.metadata.message_type,
        });
    }
    if message.metadata.op_code != OpCode::Query {
        return Err(CanonicalMessageError::UnsupportedOpCode(
            message.metadata.op_code,
        ));
    }
    if message.queries.len() != 1 {
        return Err(CanonicalMessageError::QuestionCount(message.queries.len()));
    }
    if let Some(edns) = &message.edns
        && edns.version() != 0
    {
        return Err(CanonicalMessageError::UnsupportedEdnsVersion(
            edns.version(),
        ));
    }
    Ok(())
}

fn classify_response(message: &Message) -> ResponseClass {
    if message.metadata.truncation {
        return ResponseClass::Truncated;
    }

    match message.metadata.response_code {
        ResponseCode::NoError if message.answers.is_empty() => ResponseClass::NoData,
        ResponseCode::NoError => ResponseClass::Positive,
        ResponseCode::NXDomain => ResponseClass::NxDomain,
        ResponseCode::Refused => ResponseClass::Refused,
        ResponseCode::ServFail => ResponseClass::ServFail,
        code => ResponseClass::Other(code),
    }
}

fn extract_ttl_metadata(message: &Message, class: ResponseClass) -> TtlMetadata {
    let min_ttl = message
        .answers
        .iter()
        .chain(&message.authorities)
        .chain(&message.additionals)
        .map(|record| record.ttl)
        .min();

    let negative_ttl = matches!(class, ResponseClass::NoData | ResponseClass::NxDomain)
        .then(|| {
            message.authorities.iter().filter_map(|record| {
                let RData::SOA(soa) = &record.data else {
                    return None;
                };
                Some(record.ttl.min(soa.minimum))
            })
        })
        .and_then(Iterator::min);

    TtlMetadata {
        min_ttl,
        negative_ttl,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_proto::rr::{
        RData, Record,
        rdata::{A, opt::NSIDPayload},
    };
    use std::{net::Ipv4Addr, str::FromStr};

    fn query(id: u16, name: &str) -> Message {
        let mut message = Message::new(id, MessageType::Query, OpCode::Query);
        message.metadata.recursion_desired = true;
        message.add_query(Query::query(Name::from_str(name).unwrap(), RecordType::A));
        message
    }

    fn response(expected: &CanonicalQuery, code: ResponseCode) -> Message {
        let mut message = Message::new(77, MessageType::Response, OpCode::Query);
        message.metadata.response_code = code;
        message.add_query(expected.question().to_query());
        message
    }

    #[test]
    fn different_dns_ids_produce_equal_canonical_queries() {
        let first = CanonicalQuery::from_message(query(1, "Example.COM")).unwrap();
        let second = CanonicalQuery::from_message(query(65535, "Example.COM")).unwrap();

        assert_eq!(first, second);
        assert_eq!(first.as_message().metadata.id, 0);
    }

    #[test]
    fn qname_is_lowercase_and_fully_qualified() {
        let query = CanonicalQuery::from_message(query(1, "WWW.Example.COM")).unwrap();

        assert_eq!(query.question().name().to_ascii(), "www.example.com.");
        assert!(query.question().name().is_fqdn());
    }

    #[test]
    fn ecs_replacement_preserves_other_edns_options_and_flags() {
        let mut message = query(1, "example.com.");
        let mut edns = Edns::new();
        edns.flags_mut().dnssec_ok = true;
        edns.options_mut()
            .insert(EdnsOption::Subnet("198.51.100.0/24".parse().unwrap()));
        edns.options_mut()
            .insert(EdnsOption::NSID(NSIDPayload::new([1, 2, 3]).unwrap()));
        message.set_edns(edns);
        let query = CanonicalQuery::from_message(message).unwrap();
        let replacement = "203.0.113.0/24".parse().unwrap();

        let replaced = query.with_edns_client_subnet(Some(replacement));

        assert_eq!(replaced.edns_client_subnet(), Some(replacement));
        let edns = replaced.as_message().edns.as_ref().unwrap();
        assert!(edns.flags().dnssec_ok);
        assert!(edns.option(EdnsCode::NSID).is_some());
        assert_eq!(edns.options().get_all(EdnsCode::Subnet).len(), 1);
    }

    #[test]
    fn ecs_removal_preserves_existing_edns_envelope() {
        let mut message = query(1, "example.com.");
        let mut edns = Edns::new();
        edns.options_mut()
            .insert(EdnsOption::Subnet("198.51.100.0/24".parse().unwrap()));
        message.set_edns(edns);
        let query = CanonicalQuery::from_message(message).unwrap();

        let without_ecs = query.with_edns_client_subnet(None);

        assert_eq!(without_ecs.edns_client_subnet(), None);
        assert!(without_ecs.as_message().edns.is_some());
    }

    #[test]
    fn rejects_wrong_opcode_question_count_and_edns_version() {
        let mut wrong_opcode = query(1, "example.com.");
        wrong_opcode.metadata.op_code = OpCode::Status;
        assert!(matches!(
            CanonicalQuery::from_message(wrong_opcode),
            Err(CanonicalMessageError::UnsupportedOpCode(OpCode::Status))
        ));

        let no_question = Message::new(1, MessageType::Query, OpCode::Query);
        assert_eq!(
            CanonicalQuery::from_message(no_question),
            Err(CanonicalMessageError::QuestionCount(0))
        );

        let mut unsupported_edns = query(1, "example.com.");
        let mut edns = Edns::new();
        edns.set_version(1);
        unsupported_edns.set_edns(edns);
        assert_eq!(
            CanonicalQuery::from_message(unsupported_edns),
            Err(CanonicalMessageError::UnsupportedEdnsVersion(1))
        );
    }

    #[test]
    fn response_requires_matching_question_and_is_classified() {
        let expected = CanonicalQuery::from_message(query(1, "example.com.")).unwrap();
        let mut mismatch = response(&expected, ResponseCode::NoError);
        mismatch.queries[0].set_name(Name::from_str("other.example.").unwrap());
        assert_eq!(
            CanonicalResponse::from_message(mismatch, &expected, DnsMessageId::new(77)),
            Err(CanonicalMessageError::QuestionMismatch)
        );

        let nxdomain = CanonicalResponse::from_message(
            response(&expected, ResponseCode::NXDomain),
            &expected,
            DnsMessageId::new(77),
        )
        .unwrap();
        assert_eq!(nxdomain.class(), ResponseClass::NxDomain);
        assert_eq!(nxdomain.as_message().metadata.id, 0);

        let mut positive = response(&expected, ResponseCode::NoError);
        positive.add_answer(Record::from_rdata(
            Name::from_str("example.com.").unwrap(),
            120,
            RData::A(A(Ipv4Addr::new(192, 0, 2, 1))),
        ));
        let positive =
            CanonicalResponse::from_message(positive, &expected, DnsMessageId::new(77)).unwrap();
        assert_eq!(positive.class(), ResponseClass::Positive);
        assert_eq!(positive.ttl().min_ttl, Some(120));

        let mut truncated = response(&expected, ResponseCode::NoError);
        truncated.metadata.truncation = true;
        let truncated =
            CanonicalResponse::from_message(truncated, &expected, DnsMessageId::new(77)).unwrap();
        assert_eq!(truncated.class(), ResponseClass::Truncated);
    }

    #[test]
    fn ttl_bounds_apply_to_all_rr_sections_and_metadata() {
        let expected = CanonicalQuery::from_message(query(1, "example.com.")).unwrap();
        let record = |ttl, address| {
            Record::from_rdata(
                Name::from_str("example.com.").unwrap(),
                ttl,
                RData::A(A(address)),
            )
        };
        let mut message = response(&expected, ResponseCode::NoError);
        message.add_answer(record(5, Ipv4Addr::new(192, 0, 2, 1)));
        message
            .authorities
            .push(record(50, Ipv4Addr::new(192, 0, 2, 2)));
        message
            .additionals
            .push(record(500, Ipv4Addr::new(192, 0, 2, 3)));
        let mut response =
            CanonicalResponse::from_message(message, &expected, DnsMessageId::new(77)).unwrap();

        response.clamp_ttl(
            Some(Duration::from_secs(10)),
            Some(Duration::from_secs(100)),
        );

        assert_eq!(response.as_message().answers[0].ttl, 10);
        assert_eq!(response.as_message().authorities[0].ttl, 50);
        assert_eq!(response.as_message().additionals[0].ttl, 100);
        assert_eq!(response.ttl().min_ttl, Some(10));
    }

    #[test]
    fn cached_ttl_ages_without_underflow() {
        let expected = CanonicalQuery::from_message(query(1, "example.com.")).unwrap();
        let mut message = response(&expected, ResponseCode::NoError);
        message.add_answer(Record::from_rdata(
            Name::from_str("example.com.").unwrap(),
            30,
            RData::A(A(Ipv4Addr::new(192, 0, 2, 1))),
        ));
        let mut response =
            CanonicalResponse::from_message(message, &expected, DnsMessageId::new(77)).unwrap();

        response.age_ttl(Duration::from_secs(40));

        assert_eq!(response.as_message().answers[0].ttl, 0);
        assert_eq!(response.ttl().min_ttl, Some(0));
    }

    #[test]
    fn stale_ttl_replaces_all_rr_sections_and_metadata() {
        let expected = CanonicalQuery::from_message(query(1, "example.com.")).unwrap();
        let record = |ttl, address| {
            Record::from_rdata(
                Name::from_str("example.com.").unwrap(),
                ttl,
                RData::A(A(address)),
            )
        };
        let mut message = response(&expected, ResponseCode::NoError);
        message.add_answer(record(5, Ipv4Addr::new(192, 0, 2, 1)));
        message
            .authorities
            .push(record(50, Ipv4Addr::new(192, 0, 2, 2)));
        message
            .additionals
            .push(record(500, Ipv4Addr::new(192, 0, 2, 3)));
        let mut response =
            CanonicalResponse::from_message(message, &expected, DnsMessageId::new(77)).unwrap();

        response.set_ttl(Duration::from_secs(10));

        assert_eq!(response.as_message().answers[0].ttl, 10);
        assert_eq!(response.as_message().authorities[0].ttl, 10);
        assert_eq!(response.as_message().additionals[0].ttl, 10);
        assert_eq!(response.ttl().min_ttl, Some(10));
    }

    #[test]
    fn response_requires_matching_dns_id_before_canonicalization() {
        let expected = CanonicalQuery::from_message(query(1, "example.com.")).unwrap();
        let response = response(&expected, ResponseCode::NoError);

        assert_eq!(
            CanonicalResponse::from_message(response, &expected, DnsMessageId::new(76)),
            Err(CanonicalMessageError::MessageIdMismatch {
                expected: 76,
                actual: 77,
            })
        );
        assert_eq!(
            expected.message_with_id(DnsMessageId::new(42)).metadata.id,
            42
        );
        assert_eq!(expected.as_message().metadata.id, 0);
    }

    #[test]
    fn empty_response_preserves_question_and_safe_flags() {
        let mut request = query(42, "Example.COM");
        request.metadata.checking_disabled = true;
        let expected = CanonicalQuery::from_message(request).unwrap();

        let response =
            CanonicalResponse::empty_response(&expected, ResponseCode::ServFail).unwrap();

        assert_eq!(response.as_message().metadata.id, 0);
        assert_eq!(
            response.as_message().metadata.message_type,
            MessageType::Response
        );
        assert!(response.as_message().metadata.recursion_desired);
        assert!(response.as_message().metadata.checking_disabled);
        assert!(!response.as_message().metadata.recursion_available);
        assert_eq!(response.as_message().queries, expected.as_message().queries);
        assert!(response.as_message().edns.is_none());
    }

    #[test]
    fn empty_response_is_classified_without_echoing_query_edns() {
        let mut request = query(42, "example.com.");
        let mut edns = Edns::new();
        edns.options_mut()
            .insert(EdnsOption::Subnet("198.51.100.0/24".parse().unwrap()));
        request.set_edns(edns);
        let expected = CanonicalQuery::from_message(request).unwrap();

        let response =
            CanonicalResponse::empty_response(&expected, ResponseCode::ServFail).unwrap();

        assert_eq!(response.class(), ResponseClass::ServFail);
        assert!(response.as_message().edns.is_none());
    }

    #[test]
    fn response_with_answers_keeps_canonical_id_and_ttl_metadata() {
        let expected = CanonicalQuery::from_message(query(42, "example.com.")).unwrap();
        let answer = Record::from_rdata(
            Name::from_str("example.com.").unwrap(),
            120,
            RData::A(A(Ipv4Addr::new(192, 0, 2, 1))),
        );

        let response = CanonicalResponse::response_with_answers(&expected, [answer]).unwrap();

        assert_eq!(response.as_message().metadata.id, 0);
        assert_eq!(response.class(), ResponseClass::Positive);
        assert_eq!(response.ttl().min_ttl, Some(120));
        assert_eq!(response.as_message().answers.len(), 1);
        assert_eq!(response.as_message().edns, None);
    }

    #[test]
    fn canonical_debug_redacts_dns_content() {
        const QNAME: &str = "private-service.secret-example.test.";
        const ECS_ADDRESS: &str = "198.51.100.0";
        const RESPONSE_ADDRESS: &str = "203.0.113.99";

        let mut query_message = query(42, QNAME);
        let mut edns = Edns::new();
        edns.options_mut()
            .insert(EdnsOption::Subnet("198.51.100.0/24".parse().unwrap()));
        query_message.set_edns(edns.clone());
        let query = CanonicalQuery::from_message(query_message).unwrap();

        let mut response_message = response(&query, ResponseCode::NoError);
        response_message.set_edns(edns);
        response_message.add_answer(Record::from_rdata(
            Name::from_str(QNAME).unwrap(),
            300,
            RData::A(A(Ipv4Addr::new(203, 0, 113, 99))),
        ));
        let response =
            CanonicalResponse::from_message(response_message, &query, DnsMessageId::new(77))
                .unwrap();

        let question_debug = format!("{:?}", query.question());
        let query_debug = format!("{query:?}");
        let response_debug = format!("{response:?}");
        for debug in [&question_debug, &query_debug, &response_debug] {
            assert!(!debug.contains(QNAME));
            assert!(!debug.contains(ECS_ADDRESS));
            assert!(!debug.contains(RESPONSE_ADDRESS));
            assert!(!debug.contains("Subnet"));
        }

        assert!(query_debug.contains("query_type: A"));
        assert!(response_debug.contains("class: Positive"));
        assert!(response_debug.contains("answer_count: 1"));
        assert!(response_debug.contains("min_ttl: Some(300)"));
    }
}
