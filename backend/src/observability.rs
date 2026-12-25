use std::{
    collections::{BTreeMap, VecDeque},
    fmt,
    fs::OpenOptions,
    io::{self, Write},
    path::Path,
    str::FromStr,
    sync::atomic::{AtomicU64, Ordering},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{Instant, SystemTime},
};

use crate::dns::Deadline;
use crate::ports::telemetry::{
    Component as TelemetryComponent, ComponentHealthEvent, ComponentHealthState,
    EventName as TelemetryEventName, HealthSink, LogEvent, LogLevel as TelemetryLogLevel, LogSink,
    MetricEvent, MetricValue, MetricsSink, OutcomeClass, TelemetryFlushSummary,
};
use crate::ports::{PortError, PortErrorClass, PortFuture};
use tracing::Subscriber;
use tracing_subscriber::layer::{Context, Layer};

mod logging;
mod registry;
mod rotation;
pub(crate) mod timezone;
pub use logging::LoggingError;
pub(crate) use logging::{LoggingOwner, LoggingPublishError};
pub use registry::{LatencyHistogram, MetricSnapshot, REQUEST_LATENCY_BUCKETS_MICROS};
use registry::{ObservabilityRegistry, RegistryError};
use rotation::{DailyRotatingFile, display_date_of};

static NEXT_WRITER_INSTANCE: AtomicU64 = AtomicU64::new(0);

static BOOTSTRAP_OUTPUT: OnceLock<Arc<Mutex<OutputTarget>>> = OnceLock::new();
static BOOTSTRAP_METRICS_OUTPUT: OnceLock<Arc<Mutex<OutputTarget>>> = OnceLock::new();
type FilteredRegistry = tracing_subscriber::layer::Layered<
    tracing_subscriber::reload::Layer<
        tracing_subscriber::filter::LevelFilter,
        tracing_subscriber::Registry,
    >,
    tracing_subscriber::Registry,
>;
type ReloadableTracingLayer = Box<dyn Layer<FilteredRegistry> + Send + Sync + 'static>;
static BOOTSTRAP_LAYER: OnceLock<
    tracing_subscriber::reload::Handle<ReloadableTracingLayer, FilteredRegistry>,
> = OnceLock::new();
static BOOTSTRAP_FILTER: OnceLock<
    tracing_subscriber::reload::Handle<
        tracing_subscriber::filter::LevelFilter,
        tracing_subscriber::Registry,
    >,
> = OnceLock::new();

/// 构建仅写 stderr、固定为 INFO 及以上的阶段 1 bootstrap subscriber。
pub fn bootstrap_subscriber() -> impl Subscriber + Send + Sync {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_timer(LogTimer)
        .with_target(false)
        .with_writer(std::io::stderr)
        .finish()
}

/// 安装进程级 bootstrap subscriber；展示时区降级时在安装成功后输出一次安全告警。
pub fn init_bootstrap() -> Result<(), tracing::subscriber::SetGlobalDefaultError> {
    let timezone = timezone::display_timezone();
    let output = BOOTSTRAP_OUTPUT
        .get_or_init(|| Arc::new(Mutex::new(OutputTarget::Stderr)))
        .clone();
    let _ = BOOTSTRAP_METRICS_OUTPUT.get_or_init(|| Arc::new(Mutex::new(OutputTarget::Sink)));
    let (filter, filter_handle) =
        tracing_subscriber::reload::Layer::new(tracing_subscriber::filter::LevelFilter::INFO);
    let _ = BOOTSTRAP_FILTER.set(filter_handle);
    let (layer, layer_handle) = tracing_subscriber::reload::Layer::new(Box::new(
        tracing_subscriber::fmt::layer()
            .with_target(false)
            .with_timer(LogTimer)
            .with_writer(move || SharedOutputWriter(Arc::clone(&output))),
    )
        as ReloadableTracingLayer);
    let _ = BOOTSTRAP_LAYER.set(layer_handle);
    use tracing_subscriber::layer::SubscriberExt as _;
    let subscriber = tracing_subscriber::registry().with(filter).with(layer);
    tracing::subscriber::set_global_default(subscriber)?;
    if let Some(reason) = timezone.fallback_reason {
        tracing::warn!(
            event = "timezone_fallback",
            reason,
            "服务端时区不可用，当前使用 UTC"
        );
    }
    Ok(())
}

/// 在 bootstrap subscriber 已安装后切换到配置指定的真实输出。
///
/// 级别过滤由可 reload 的 bootstrap handle 控制；`enable=false` 时关闭主日志与指标日志输出，
/// Application 的 fatal 退出信息仍由进程边界直接写 stderr。
pub fn configure_final_output(
    enable: bool,
    path: impl AsRef<Path>,
    level: LogLevel,
    retention_days: Option<u32>,
) -> io::Result<()> {
    let output = BOOTSTRAP_OUTPUT.get().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "bootstrap output is not initialized",
        )
    })?;
    let metrics_output =
        BOOTSTRAP_METRICS_OUTPUT.get_or_init(|| Arc::new(Mutex::new(OutputTarget::Sink)));
    let (log_target, metrics_target) = if !enable {
        (OutputTarget::Sink, OutputTarget::Sink)
    } else {
        let log_path = path.as_ref().to_path_buf();
        let metrics_path = crate::config::resolve::derive_metrics_log_path(&log_path);
        let log_file = DailyRotatingFile::open(log_path, retention_days)?;
        let metrics_file = DailyRotatingFile::open(metrics_path, retention_days)?;
        (
            OutputTarget::RotatingFile(log_file),
            OutputTarget::RotatingFile(metrics_file),
        )
    };
    let filter = BOOTSTRAP_FILTER.get().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "bootstrap filter is not initialized",
        )
    })?;
    let mut output = lock_unpoisoned(output);
    let mut metrics = lock_unpoisoned(metrics_output);
    filter
        .reload(if enable {
            level.as_filter()
        } else {
            tracing_subscriber::filter::LevelFilter::OFF
        })
        .map_err(|_| io::Error::other("bootstrap filter reload failed"))?;
    *output = log_target;
    *metrics = metrics_target;
    Ok(())
}

/// 后台周期清理当前主日志与指标日志的过期归档（仅尝试拿锁，不阻塞写入路径）。
pub(crate) fn cleanup_expired_bootstrap_logs() {
    if let Some(output) = BOOTSTRAP_OUTPUT.get()
        && let Ok(mut guard) = output.try_lock()
    {
        guard.cleanup_for_today();
    }
    if let Some(metrics) = BOOTSTRAP_METRICS_OUTPUT.get()
        && let Ok(mut guard) = metrics.try_lock()
    {
        guard.cleanup_for_today();
    }
}

/// 将进程级 subscriber 的输出层切换为 typed telemetry layer。
pub fn install_final_tracing(
    writer: Arc<TelemetryWriter>,
) -> Result<(), TelemetryRuntimeBuildError> {
    let handle = BOOTSTRAP_LAYER
        .get()
        .ok_or(TelemetryRuntimeBuildError::BootstrapNotInitialized)?;
    handle
        .reload(Box::new(TypedTracingLayer { writer }) as ReloadableTracingLayer)
        .map_err(|_| TelemetryRuntimeBuildError::FinalLayerReload)
}

enum OutputTarget {
    Stderr,
    RotatingFile(DailyRotatingFile),
    Sink,
}

impl OutputTarget {
    fn write_line_for_day(&mut self, record_day: jiff::civil::Date, line: &str) -> io::Result<()> {
        match self {
            Self::Stderr => write_line_to(&mut io::stderr(), line),
            Self::RotatingFile(rotating) => rotating.write_line_for_day(record_day, line),
            Self::Sink => Ok(()),
        }
    }

    fn set_retention_days(&mut self, retention_days: Option<u32>) {
        if let Self::RotatingFile(rotating) = self {
            rotating.set_retention_days(retention_days);
        }
    }

    fn cleanup_for_today(&mut self) {
        if let Self::RotatingFile(rotating) = self {
            rotating.cleanup_for_today();
        }
    }
}

/// 冷启动先创建日志父目录；文件打开失败仍保留原始 I/O 错误供启动边界分类。
fn open_log_file(path: &Path) -> io::Result<std::fs::File> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    OpenOptions::new().create(true).append(true).open(path)
}

struct SharedOutputWriter(Arc<Mutex<OutputTarget>>);

impl Write for SharedOutputWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match &mut *lock_unpoisoned(&self.0) {
            OutputTarget::Stderr => io::stderr().write(bytes),
            OutputTarget::RotatingFile(file) => file.write_raw(bytes),
            OutputTarget::Sink => Ok(bytes.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut *lock_unpoisoned(&self.0) {
            OutputTarget::Stderr => io::stderr().flush(),
            OutputTarget::RotatingFile(file) => file.flush_raw(),
            OutputTarget::Sink => Ok(()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    const fn as_filter(self) -> tracing_subscriber::filter::LevelFilter {
        match self {
            Self::Trace => tracing_subscriber::filter::LevelFilter::TRACE,
            Self::Debug => tracing_subscriber::filter::LevelFilter::DEBUG,
            Self::Info => tracing_subscriber::filter::LevelFilter::INFO,
            Self::Warn => tracing_subscriber::filter::LevelFilter::WARN,
            Self::Error => tracing_subscriber::filter::LevelFilter::ERROR,
        }
    }
}

impl FromStr for LogLevel {
    type Err = ParseLogLevelError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        if input.eq_ignore_ascii_case("trace") {
            Ok(Self::Trace)
        } else if input.eq_ignore_ascii_case("debug") {
            Ok(Self::Debug)
        } else if input.eq_ignore_ascii_case("info") {
            Ok(Self::Info)
        } else if input.eq_ignore_ascii_case("warn") {
            Ok(Self::Warn)
        } else if input.eq_ignore_ascii_case("error") {
            Ok(Self::Error)
        } else {
            Err(ParseLogLevelError)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("日志级别必须是 trace、debug、info、warn 或 error")]
pub struct ParseLogLevelError;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum TelemetryWriterBuildError {
    #[error("telemetry writer capacity must be greater than zero")]
    ZeroCapacity,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TelemetryWriterStats {
    pending: usize,
    emitted: u64,
    dropped_low_priority: u64,
    failed: u64,
    closed: bool,
    rejected_metrics: u64,
}

impl TelemetryWriterStats {
    pub const fn pending(self) -> usize {
        self.pending
    }

    pub const fn emitted(self) -> u64 {
        self.emitted
    }

    pub const fn dropped_low_priority(self) -> u64 {
        self.dropped_low_priority
    }

    pub const fn failed(self) -> u64 {
        self.failed
    }

    pub const fn closed(self) -> bool {
        self.closed
    }

    pub const fn rejected_metrics(self) -> u64 {
        self.rejected_metrics
    }
}

/// Telemetry writer 的同步输出边界。
///
/// 输出端不得把原始 adapter 错误、query、header 或 secret 写回 `PortError`；writer
/// 只负责有界排队和生命周期，具体 tracing/file/stderr 输出由 typed layer 和 output
/// adapter 提供。
pub trait TelemetryOutput: Send + Sync {
    fn write_log(&self, event: &LogEvent) -> Result<(), PortError>;
    fn write_metric(&self, event: &MetricEvent) -> Result<(), PortError>;
    /// 输出累计/瞬时快照；重复输出不能作为新输入再次累加。
    fn write_metric_snapshot(
        &self,
        instance: &str,
        metric: &MetricSnapshot,
    ) -> Result<(), PortError>;
    fn write_health(&self, event: &ComponentHealthEvent) -> Result<(), PortError>;
}

enum OutputChannel {
    Plain(Mutex<Box<dyn Write + Send>>),
    Rotating(Arc<Mutex<OutputTarget>>),
}

impl OutputChannel {
    fn write_line(&self, record_day: jiff::civil::Date, line: &str) -> io::Result<()> {
        match self {
            Self::Plain(writer) => write_line_to(&mut **lock_unpoisoned(writer), line),
            Self::Rotating(target) => lock_unpoisoned(target).write_line_for_day(record_day, line),
        }
    }
}

/// 将已经通过 typed telemetry 契约校验的事件写入真实文本输出。
///
/// 输出 adapter 不接收原始请求、header 或 adapter error；生产路径将主日志（log/health）
/// 与指标快照（metric）路由到各自的按日滚动文件，主输出失败时尝试写入 stderr fallback。
pub struct StructuredTelemetryOutput {
    log_channel: OutputChannel,
    metrics_channel: Option<OutputChannel>,
    fallback: Mutex<Option<Box<dyn Write + Send>>>,
}

impl StructuredTelemetryOutput {
    /// 绑定同步输出目标；该入口不配置失败 fallback，log/metric 共用同一 writer（供单测与工具使用）。
    pub(crate) fn from_writer(writer: Box<dyn Write + Send>) -> Self {
        Self::from_writer_with_fallback(writer, None)
    }

    fn from_writer_with_fallback(
        writer: Box<dyn Write + Send>,
        fallback: Option<Box<dyn Write + Send>>,
    ) -> Self {
        Self {
            log_channel: OutputChannel::Plain(Mutex::new(writer)),
            metrics_channel: None,
            fallback: Mutex::new(fallback),
        }
    }

    fn shared_pair(
        log_output: Arc<Mutex<OutputTarget>>,
        metrics_output: Arc<Mutex<OutputTarget>>,
    ) -> Self {
        Self {
            log_channel: OutputChannel::Rotating(log_output),
            metrics_channel: Some(OutputChannel::Rotating(metrics_output)),
            fallback: Mutex::new(Some(Box::new(io::stderr()))),
        }
    }

    pub fn file(path: impl AsRef<Path>) -> io::Result<Self> {
        let writer = open_log_file(path.as_ref())?;
        Ok(Self::from_writer_with_fallback(
            Box::new(writer),
            Some(Box::new(io::stderr())),
        ))
    }

    pub fn stderr() -> Self {
        Self::from_writer(Box::new(io::stderr()))
    }

    fn write_to_channel(
        &self,
        channel: &OutputChannel,
        record_day: jiff::civil::Date,
        line: &str,
    ) -> Result<(), PortError> {
        if channel.write_line(record_day, line).is_ok() {
            return Ok(());
        }

        let fallback_succeeded = {
            let mut fallback = lock_unpoisoned(&self.fallback);
            fallback
                .as_mut()
                .is_some_and(|writer| write_line_to(&mut **writer, line).is_ok())
        };
        if fallback_succeeded {
            return Ok(());
        }

        Err(PortError::new(
            PortErrorClass::Unavailable,
            "observability.telemetry.output",
        )
        .with_safe_context("output write failed"))
    }

    fn write_log_line(&self, record_day: jiff::civil::Date, line: &str) -> Result<(), PortError> {
        self.write_to_channel(&self.log_channel, record_day, line)
    }

    fn write_metrics_line(
        &self,
        record_day: jiff::civil::Date,
        line: &str,
    ) -> Result<(), PortError> {
        let channel = self.metrics_channel.as_ref().unwrap_or(&self.log_channel);
        self.write_to_channel(channel, record_day, line)
    }
}

fn write_line_to(writer: &mut dyn Write, line: &str) -> io::Result<()> {
    writer.write_all(line.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

impl TelemetryOutput for StructuredTelemetryOutput {
    fn write_log(&self, event: &LogEvent) -> Result<(), PortError> {
        let mut extra = String::new();
        if let Some(op) = &event.operation {
            extra.push_str(",\"operation\":");
            extra.push_str(&json_escape(op.as_str()));
        }
        if let Some(cls) = &event.error_class {
            extra.push_str(",\"error_class\":");
            extra.push_str(&json_escape(cls.as_str()));
        }
        let line = format!(
            "{{\"time\":{},\"kind\":\"log\",\"level\":\"{}\",\"event\":{},\"component\":\"{}\",\"has_request_digest\":{},\"has_configured_id\":{},\"outcome\":\"{}\",\"runtime_revision\":{},\"message\":{}{}}}",
            json_escape(&format_log_time(event.occurred_at)?),
            enum_name(event.level),
            json_escape(event.name.as_str()),
            enum_name(event.component),
            event.request_digest.is_some(),
            event.configured_id.is_some(),
            enum_name(event.outcome),
            event
                .runtime_revision
                .map_or_else(|| "null".to_owned(), |revision| revision.0.to_string()),
            json_escape(event.message),
            extra,
        );
        self.write_log_line(display_date_of(event.occurred_at), &line)
    }

    fn write_metric(&self, event: &MetricEvent) -> Result<(), PortError> {
        let now = SystemTime::now();
        let labels = event
            .labels()
            .iter()
            .map(metric_label)
            .collect::<Vec<_>>()
            .join(",");
        let line = format!(
            "{{\"time\":{},\"kind\":\"metric\",\"name\":\"{}\",\"labels\":[{}],\"value\":\"{:?}\"}}",
            json_escape(&format_log_time(now)?),
            enum_name(event.name()),
            labels,
            event.value(),
        );
        self.write_metrics_line(display_date_of(now), &line)
    }

    fn write_metric_snapshot(
        &self,
        instance: &str,
        metric: &MetricSnapshot,
    ) -> Result<(), PortError> {
        let now = SystemTime::now();
        let temporality = match metric.value {
            MetricValue::Counter(_) => "cumulative",
            MetricValue::Gauge(_) => "instantaneous",
            MetricValue::DurationMicros(_) => unreachable!("duration events are not aggregated"),
        };
        let mut labels =
            vec![serde_json::json!({"key": "component", "value": enum_name(metric.component)})];
        if let Some(outcome) = metric.outcome {
            labels.push(serde_json::json!({"key": "outcome", "value": enum_name(outcome)}));
        }
        if let Some(cache) = metric.cache_status {
            labels.push(serde_json::json!({"key": "cache_status", "value": enum_name(cache)}));
        }
        let histogram = metric.histogram.map(|value| serde_json::json!({
            "unit": "microseconds",
            "count": value.count,
            "sum": value.sum_micros,
            "buckets": REQUEST_LATENCY_BUCKETS_MICROS.into_iter().zip(value.buckets).map(|(upper, count)| {
                serde_json::json!({"le": if upper == u64::MAX { serde_json::json!("+Inf") } else { serde_json::json!(upper) }, "count": count})
            }).collect::<Vec<_>>(),
        }));
        // 顶层字段显式排序，避免 serde_json::Value 将 histogram 等字段排到时间之前。
        let line = format!(
            "{{\"time\":{},\"kind\":\"metric\",\"name\":\"{}\",\"labels\":{},\"value\":\"{:?}\",\"histogram\":{},\"temporality\":\"{}\",\"writer_instance\":{}}}",
            json_escape(&format_log_time(now)?),
            enum_name(metric.name),
            serde_json::json!(labels),
            metric.value,
            serde_json::json!(histogram),
            temporality,
            json_escape(instance),
        );
        self.write_metrics_line(display_date_of(now), &line)
    }

    fn write_health(&self, event: &ComponentHealthEvent) -> Result<(), PortError> {
        let now = SystemTime::now();
        let line = format!(
            "{{\"time\":{},\"kind\":\"health\",\"component\":\"{}\",\"state\":\"{}\",\"retry_count\":{},\"stale_age_micros\":{},\"persistence_gap\":{}}}",
            json_escape(&format_log_time(now)?),
            enum_name(event.component),
            enum_name(event.state),
            event.retry_count,
            event
                .stale_age_micros
                .map_or_else(|| "null".to_owned(), |value| value.to_string()),
            event.persistence_gap,
        );
        self.write_log_line(display_date_of(now), &line)
    }
}

fn metric_label(label: &crate::ports::telemetry::MetricLabel) -> String {
    use crate::ports::telemetry::MetricLabelValue;

    let value = match label.value() {
        MetricLabelValue::Component(value) => enum_name(*value),
        MetricLabelValue::Transport(value) => enum_name(*value),
        MetricLabelValue::Outcome(value) => enum_name(*value),
        MetricLabelValue::CacheStatus(value) => enum_name(*value),
        MetricLabelValue::ConfiguredId(value) => {
            format!("{}:{}", enum_name(value.kind()), value.as_str())
        }
    };
    format!(
        "{{\"key\":\"{}\",\"value\":{}}}",
        enum_name(label.key()),
        json_escape(&value),
    )
}

fn enum_name<T: fmt::Debug>(value: T) -> String {
    format!("{value:?}").to_ascii_lowercase()
}

fn json_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            character if character.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(escaped, "\\u{:04x}", character as u32);
            }
            character => escaped.push(character),
        }
    }
    escaped.push('"');
    escaped
}

/// 与管理面共用启动时冻结的展示时区；无法提供 IANA 名称时统一使用 UTC。
fn format_log_time(time: SystemTime) -> Result<String, PortError> {
    format_log_time_in_zone(time, timezone::display_timezone().zone.clone())
}

/// 只在输出层截断到毫秒，保留事件发生时间；不改动存储和 API 的整数时间契约。
fn format_log_time_in_zone(
    time: SystemTime,
    timezone: jiff::tz::TimeZone,
) -> Result<String, PortError> {
    let timestamp = jiff::Timestamp::try_from(time).map_err(|_| {
        PortError::new(PortErrorClass::InvalidInput, "observability.telemetry.time")
            .with_safe_context("event time is out of range")
    })?;
    Ok(timestamp
        .to_zoned(timezone)
        .strftime("%Y-%m-%dT%H:%M:%S%.3f%:z")
        .to_string())
}

/// bootstrap 文本日志与正式 JSON 日志共用时间格式和时区。
struct LogTimer;

impl tracing_subscriber::fmt::time::FormatTime for LogTimer {
    fn format_time(&self, writer: &mut tracing_subscriber::fmt::format::Writer<'_>) -> fmt::Result {
        let time = format_log_time(SystemTime::now()).map_err(|_| fmt::Error)?;
        write!(writer, "{time}")
    }
}

enum TelemetryItem {
    Log(LogEvent),
    Metric(MetricEvent),
    Health(ComponentHealthEvent),
}

struct TelemetryWriterState {
    queue: VecDeque<TelemetryItem>,
    log_filter: tracing_subscriber::filter::LevelFilter,
    in_flight: usize,
    emitted: u64,
    dropped_low_priority: u64,
    failed: u64,
    closed: bool,
    rejected_metrics: u64,
}

#[derive(Clone, Copy)]
struct TelemetryHealthRecord {
    state: ComponentHealthState,
    first_seen: Instant,
    last_changed: Instant,
    last_success: Option<Instant>,
    retry_count: u64,
    stale_age_micros: Option<u64>,
    persistence_gap: bool,
    /// 记录最近一次真正入队落盘的健康事件是否为无 gap 的 Healthy，避免内部恢复误抑制恢复日志。
    last_emitted_healthy: bool,
}

impl TelemetryHealthRecord {
    fn from_event(event: &ComponentHealthEvent, emitted: bool) -> Self {
        Self {
            state: event.state,
            first_seen: event.first_seen,
            last_changed: event.last_changed,
            last_success: event.last_success,
            retry_count: event.retry_count,
            stale_age_micros: event.stale_age_micros,
            persistence_gap: event.persistence_gap,
            last_emitted_healthy: emitted
                && event.state == ComponentHealthState::Healthy
                && !event.persistence_gap,
        }
    }

    fn normalize(&self, mut event: ComponentHealthEvent) -> ComponentHealthEvent {
        event.first_seen = self.first_seen;
        if event.state == self.state || event.last_changed < self.last_changed {
            event.last_changed = self.last_changed;
        }
        event.last_success = match (self.last_success, event.last_success) {
            (Some(previous), Some(current)) => Some(previous.max(current)),
            (Some(previous), None) => Some(previous),
            (None, current) => current,
        };
        event.retry_count = event.retry_count.max(self.retry_count);
        event.stale_age_micros = if event.state == ComponentHealthState::Healthy {
            None
        } else {
            match (self.stale_age_micros, event.stale_age_micros) {
                (Some(previous), Some(current)) => Some(previous.max(current)),
                (Some(previous), None) => Some(previous),
                (None, current) => current,
            }
        };
        if self.persistence_gap && event.state != ComponentHealthState::Healthy {
            event.persistence_gap = true;
        }
        event
    }
}

/// 面向稳定 telemetry ports 的非阻塞有界 writer。
///
/// `emit`/`record`/`update` 只执行内存操作，不等待输出端；低优先级日志在拥塞时计数
/// 丢弃，warn/error 会优先淘汰已排队的低优先级日志，否则返回明确的容量错误。
/// 健康事件只保留每个组件一条有界 lifecycle record，用于归一化首次时间、最近成功、
/// 重试次数、stale age 和 persistence gap，不会把任意请求字段存入 writer 状态。
pub struct TelemetryWriter {
    capacity: usize,
    output: Arc<dyn TelemetryOutput>,
    state: Mutex<TelemetryWriterState>,
    flush_lock: Mutex<()>,
    health: Mutex<BTreeMap<TelemetryComponent, TelemetryHealthRecord>>,
    metrics: ObservabilityRegistry,
    last_emitted_metrics: Mutex<Option<Vec<MetricSnapshot>>>,
    instance: String,
}

impl TelemetryWriter {
    pub fn new(
        capacity: usize,
        output: Arc<dyn TelemetryOutput>,
    ) -> Result<Self, TelemetryWriterBuildError> {
        if capacity == 0 {
            return Err(TelemetryWriterBuildError::ZeroCapacity);
        }
        Ok(Self {
            capacity,
            output,
            state: Mutex::new(TelemetryWriterState {
                queue: VecDeque::with_capacity(capacity),
                log_filter: tracing_subscriber::filter::LevelFilter::TRACE,
                in_flight: 0,
                emitted: 0,
                dropped_low_priority: 0,
                failed: 0,
                closed: false,
                rejected_metrics: 0,
            }),
            flush_lock: Mutex::new(()),
            health: Mutex::new(BTreeMap::new()),
            metrics: ObservabilityRegistry::new(),
            last_emitted_metrics: Mutex::new(None),
            instance: format!(
                "{}-{}-{}",
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                std::process::id(),
                NEXT_WRITER_INSTANCE.fetch_add(1, Ordering::Relaxed)
            ),
        })
    }

    pub fn stats(&self) -> TelemetryWriterStats {
        let state = lock_unpoisoned(&self.state);
        TelemetryWriterStats {
            pending: state.queue.len(),
            emitted: state.emitted,
            dropped_low_priority: state.dropped_low_priority,
            failed: state.failed,
            closed: state.closed,
            rejected_metrics: state.rejected_metrics,
        }
    }

    pub(crate) fn metric_snapshot(&self) -> Vec<MetricSnapshot> {
        self.metrics.snapshot()
    }

    /// 后台完成事件聚合与 shutdown 共用接收边界；失败只增加固定诊断计数。
    pub(crate) fn record_resolution(&self, event: &crate::ports::observation::ResolutionEvent) {
        let mut state = lock_unpoisoned(&self.state);
        if state.closed || self.metrics.record_resolution(event).is_err() {
            state.rejected_metrics = state.rejected_metrics.saturating_add(1);
        }
    }

    /// 采样失败只更新固定诊断计数，不通过故障中的指标/日志路径递归发布。
    pub(crate) fn record_metric_rejection(&self) {
        let mut state = lock_unpoisoned(&self.state);
        state.rejected_metrics = state.rejected_metrics.saturating_add(1);
    }

    pub fn shutdown(&self, deadline: Deadline) -> Result<TelemetryFlushSummary, PortError> {
        {
            let mut state = lock_unpoisoned(&self.state);
            state.closed = true;
        }
        self.flush_now(deadline)
    }

    fn enqueue(&self, item: TelemetryItem, low_priority: bool) -> Result<(), PortError> {
        let mut state = lock_unpoisoned(&self.state);
        if state.closed {
            return Err(PortError::new(
                PortErrorClass::Unavailable,
                "observability.telemetry.enqueue",
            )
            .with_safe_context("writer closed"));
        }
        if !item.matches_log_filter(state.log_filter) {
            return Ok(());
        }

        if state.queue.len() + state.in_flight < self.capacity {
            state.queue.push_back(item);
            return Ok(());
        }

        if low_priority {
            state.dropped_low_priority = state.dropped_low_priority.saturating_add(1);
            return Ok(());
        }

        if let Some(index) = state.queue.iter().position(TelemetryItem::is_low_priority) {
            let _ = state.queue.remove(index);
            state.dropped_low_priority = state.dropped_low_priority.saturating_add(1);
            state.queue.push_back(item);
            return Ok(());
        }

        Err(PortError::new(
            PortErrorClass::ResourceExhausted,
            "observability.telemetry.enqueue",
        )
        .with_safe_context("high-priority queue full"))
    }

    fn flush_now(&self, deadline: Deadline) -> Result<TelemetryFlushSummary, PortError> {
        self.flush_with_mode(deadline, MetricFlushMode::All)
    }

    /// 后台周期刷盘入口：始终刷出队列中的日志与健康变化，仅在 `emit_metrics=true` 时增量刷出有变化的指标快照。
    pub(crate) fn flush_periodic(
        &self,
        deadline: Deadline,
        emit_metrics: bool,
    ) -> Result<TelemetryFlushSummary, PortError> {
        let mode = if emit_metrics {
            MetricFlushMode::ChangedOnly
        } else {
            MetricFlushMode::Skip
        };
        self.flush_with_mode(deadline, mode)
    }

    fn flush_with_mode(
        &self,
        deadline: Deadline,
        metric_mode: MetricFlushMode,
    ) -> Result<TelemetryFlushSummary, PortError> {
        let _flush_guard = lock_unpoisoned(&self.flush_lock);
        let batch_len = lock_unpoisoned(&self.state).queue.len();
        // 每次只处理有界批次，持续日志入队不能饿死聚合快照输出。
        self.check_flush_deadline(deadline)?;
        for _ in 0..batch_len {
            if deadline.is_expired(Instant::now()) {
                return Err(PortError::new(
                    PortErrorClass::Timeout,
                    "observability.telemetry.flush",
                ));
            }

            let item = {
                let mut state = lock_unpoisoned(&self.state);
                let item = state.queue.pop_front();
                state.in_flight += usize::from(item.is_some());
                item
            };
            let Some(item) = item else {
                break;
            };

            let result = match &item {
                TelemetryItem::Log(event) => self.output.write_log(event),
                TelemetryItem::Metric(event) => self.output.write_metric(event),
                TelemetryItem::Health(event) => self.output.write_health(event),
            };
            match result {
                Ok(()) => {
                    let mut state = lock_unpoisoned(&self.state);
                    state.in_flight -= 1;
                    state.emitted = state.emitted.saturating_add(1);
                }
                Err(error) => {
                    let mut state = lock_unpoisoned(&self.state);
                    state.in_flight -= 1;
                    state.failed = state.failed.saturating_add(1);
                    state.queue.push_front(item);
                    drop(state);
                    self.record_output_failure(Instant::now());
                    return Err(error);
                }
            }
        }
        if metric_mode != MetricFlushMode::Skip {
            let current = self.metric_snapshot();
            let previous = lock_unpoisoned(&self.last_emitted_metrics).clone();
            for metric in &current {
                if metric_mode == MetricFlushMode::ChangedOnly
                    && previous
                        .as_ref()
                        .is_some_and(|prev| prev.iter().any(|old| old == metric))
                {
                    continue;
                }
                self.check_flush_deadline(deadline)?;
                match self.output.write_metric_snapshot(&self.instance, metric) {
                    Ok(()) => {
                        let mut state = lock_unpoisoned(&self.state);
                        state.emitted = state.emitted.saturating_add(1);
                    }
                    Err(error) => {
                        let mut state = lock_unpoisoned(&self.state);
                        state.failed = state.failed.saturating_add(1);
                        drop(state);
                        self.record_output_failure(Instant::now());
                        return Err(error);
                    }
                }
            }
            *lock_unpoisoned(&self.last_emitted_metrics) = Some(current);
        }
        self.check_flush_deadline(deadline)?;
        self.record_output_recovery(Instant::now());
        let state = lock_unpoisoned(&self.state);
        Ok(TelemetryFlushSummary {
            emitted: state.emitted,
            dropped_low_priority: state.dropped_low_priority,
            failed: state.failed,
        })
    }

    fn check_flush_deadline(&self, deadline: Deadline) -> Result<(), PortError> {
        if deadline.is_expired(Instant::now()) {
            return Err(PortError::new(
                PortErrorClass::Timeout,
                "observability.telemetry.flush",
            ));
        }
        Ok(())
    }

    /// 在输出端与 fallback 均失败时记录进程内最终状态，不递归写入故障输出。
    fn record_output_failure(&self, now: Instant) {
        let mut health = lock_unpoisoned(&self.health);
        let previous = health.get(&TelemetryComponent::Telemetry).copied();
        let retry_count = previous.map_or(1, |record| record.retry_count.saturating_add(1));
        let stale_age_micros =
            previous
                .and_then(|record| record.last_success)
                .map(|last_success| {
                    now.saturating_duration_since(last_success)
                        .as_micros()
                        .min(u128::from(u64::MAX)) as u64
                });
        let event = ComponentHealthEvent {
            component: TelemetryComponent::Telemetry,
            state: ComponentHealthState::Failed,
            first_seen: now,
            last_changed: now,
            last_success: None,
            retry_count,
            stale_age_micros,
            persistence_gap: false,
            safe_reason: Some("telemetry output unavailable"),
        };
        let event = if let Some(previous) = previous {
            previous.normalize(event)
        } else {
            event
        };
        health.insert(
            TelemetryComponent::Telemetry,
            TelemetryHealthRecord::from_event(&event, false),
        );
    }

    /// 在故障后的完整 flush 成功时恢复进程内 Telemetry health。
    fn record_output_recovery(&self, now: Instant) {
        let mut health = lock_unpoisoned(&self.health);
        let Some(previous) = health.get(&TelemetryComponent::Telemetry).copied() else {
            return;
        };
        if previous.state != ComponentHealthState::Failed {
            return;
        }
        let event = previous.normalize(ComponentHealthEvent {
            component: TelemetryComponent::Telemetry,
            state: ComponentHealthState::Healthy,
            first_seen: now,
            last_changed: now,
            last_success: Some(now),
            retry_count: previous.retry_count,
            stale_age_micros: None,
            persistence_gap: false,
            safe_reason: None,
        });
        health.insert(
            TelemetryComponent::Telemetry,
            TelemetryHealthRecord::from_event(&event, false),
        );
    }
}

impl TelemetryItem {
    fn matches_log_filter(&self, filter: tracing_subscriber::filter::LevelFilter) -> bool {
        let Self::Log(event) = self else {
            return true;
        };
        let level = match event.level {
            TelemetryLogLevel::Trace => tracing::Level::TRACE,
            TelemetryLogLevel::Debug => tracing::Level::DEBUG,
            TelemetryLogLevel::Info => tracing::Level::INFO,
            TelemetryLogLevel::Warn => tracing::Level::WARN,
            TelemetryLogLevel::Error => tracing::Level::ERROR,
        };
        filter >= level
    }

    fn is_low_priority(&self) -> bool {
        matches!(
            self,
            Self::Log(LogEvent {
                level: TelemetryLogLevel::Trace
                    | TelemetryLogLevel::Debug
                    | TelemetryLogLevel::Info,
                ..
            })
        )
    }
}

impl LogSink for TelemetryWriter {
    fn emit(&self, event: LogEvent) -> Result<(), PortError> {
        let low_priority = matches!(
            event.level,
            TelemetryLogLevel::Trace | TelemetryLogLevel::Debug | TelemetryLogLevel::Info
        );
        self.enqueue(TelemetryItem::Log(event), low_priority)
    }

    fn flush(
        &self,
        deadline: Deadline,
    ) -> PortFuture<'_, Result<TelemetryFlushSummary, PortError>> {
        Box::pin(async move { self.flush_now(deadline) })
    }
}

impl MetricsSink for TelemetryWriter {
    fn record(&self, event: MetricEvent) -> Result<(), PortError> {
        if matches!(event.value(), MetricValue::DurationMicros(_)) {
            if !matches!(
                event.name(),
                crate::ports::telemetry::MetricName::RequestLatency
                    | crate::ports::telemetry::MetricName::UpstreamLatency
            ) {
                self.record_metric_rejection();
                return Err(PortError::new(
                    PortErrorClass::InvalidInput,
                    "observability.telemetry.metric.validate",
                ));
            }
            let result = event
                .validate()
                .map_err(|_| {
                    PortError::new(
                        PortErrorClass::InvalidInput,
                        "observability.telemetry.metric.validate",
                    )
                })
                .and_then(|()| self.enqueue(TelemetryItem::Metric(event), false));
            if result.is_err() {
                self.record_metric_rejection();
            }
            return result;
        }
        // 与 shutdown 使用同一 lifecycle lock，接收成功的更新必须进入最终快照。
        let mut state = lock_unpoisoned(&self.state);
        let result = if state.closed {
            Err(PortError::new(
                PortErrorClass::Unavailable,
                "observability.telemetry.metric",
            )
            .with_safe_context("writer closed"))
        } else {
            self.metrics.record(&event).map_err(|error| {
                let class = match error {
                    RegistryError::MetricCapacityExhausted | RegistryError::CounterOverflow => {
                        PortErrorClass::ResourceExhausted
                    }
                    _ => PortErrorClass::InvalidInput,
                };
                PortError::new(class, "observability.telemetry.metric")
            })
        };
        if result.is_err() {
            state.rejected_metrics = state.rejected_metrics.saturating_add(1);
        }
        result
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum MetricFlushMode {
    All,
    ChangedOnly,
    Skip,
}

impl HealthSink for TelemetryWriter {
    fn update(&self, event: ComponentHealthEvent) -> Result<(), PortError> {
        let mut health = lock_unpoisoned(&self.health);
        let previous = health.get(&event.component).copied();
        let event = previous.map_or(event.clone(), |record| record.normalize(event));
        // 抑制连续重复的健康态心跳刷屏；首次上报、故障后恢复、状态切换、异常态及 persistence_gap 仍完整落盘。
        let redundant_healthy = previous.is_some_and(|prev| {
            prev.last_emitted_healthy
                && event.state == ComponentHealthState::Healthy
                && !event.persistence_gap
        });
        if !redundant_healthy {
            self.enqueue(TelemetryItem::Health(event.clone()), false)?;
        }
        let emitted = !redundant_healthy || previous.is_some_and(|prev| prev.last_emitted_healthy);
        health.insert(
            event.component,
            TelemetryHealthRecord::from_event(&event, emitted),
        );
        Ok(())
    }
}

pub const DEFAULT_TELEMETRY_QUEUE_CAPACITY: usize = 1_024;

#[derive(Debug, thiserror::Error)]
pub enum TelemetryRuntimeBuildError {
    #[error("bootstrap output is not initialized")]
    BootstrapNotInitialized,
    #[error("telemetry writer could not be created: {0}")]
    Writer(#[from] TelemetryWriterBuildError),
    #[error("final tracing layer could not be installed")]
    FinalLayerReload,
}

/// 创建与进程级 tracing 共用输出目标的运行时 telemetry writer。
pub fn build_runtime_telemetry() -> Result<Arc<TelemetryWriter>, TelemetryRuntimeBuildError> {
    let output = BOOTSTRAP_OUTPUT
        .get()
        .cloned()
        .ok_or(TelemetryRuntimeBuildError::BootstrapNotInitialized)?;
    let metrics_output = BOOTSTRAP_METRICS_OUTPUT
        .get_or_init(|| Arc::new(Mutex::new(OutputTarget::Sink)))
        .clone();
    let output = Arc::new(StructuredTelemetryOutput::shared_pair(
        output,
        metrics_output,
    ));
    TelemetryWriter::new(DEFAULT_TELEMETRY_QUEUE_CAPACITY, output)
        .map(Arc::new)
        .map_err(TelemetryRuntimeBuildError::Writer)
}

struct TypedTracingLayer {
    writer: Arc<TelemetryWriter>,
}

impl<S> Layer<S> for TypedTracingLayer
where
    S: Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
        let mut fields = TracingEventFields::default();
        event.record(&mut fields);
        let event_name = fields
            .event_name
            .as_deref()
            .and_then(|value| TelemetryEventName::parse(value.to_owned()).ok())
            .unwrap_or_else(|| {
                TelemetryEventName::parse("tracing.event").expect("static event name")
            });
        let operation = fields
            .operation
            .as_deref()
            .and_then(|value| TelemetryEventName::parse(value.to_owned()).ok());
        let error_class = fields
            .error_class
            .as_deref()
            .and_then(|value| TelemetryEventName::parse(value.to_owned()).ok());
        let outcome = fields
            .outcome
            .as_deref()
            .map(telemetry_outcome)
            .or_else(|| {
                fields
                    .error_class
                    .as_deref()
                    .map(telemetry_outcome_from_class)
            })
            .unwrap_or(OutcomeClass::Success);
        let log = LogEvent {
            occurred_at: std::time::SystemTime::now(),
            level: telemetry_level(*event.metadata().level()),
            name: event_name,
            component: fields
                .component
                .as_deref()
                .map(telemetry_component)
                .unwrap_or(TelemetryComponent::Application),
            request_digest: None,
            configured_id: None,
            outcome,
            runtime_revision: fields.runtime_revision.map(crate::dns::RuntimeRevision),
            message: event.metadata().name(),
            operation,
            error_class,
        };
        let _ = LogSink::emit(self.writer.as_ref(), log);
    }
}

#[derive(Default)]
struct TracingEventFields {
    event_name: Option<String>,
    component: Option<String>,
    outcome: Option<String>,
    operation: Option<String>,
    error_class: Option<String>,
    runtime_revision: Option<u64>,
}

impl tracing::field::Visit for TracingEventFields {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        match field.name() {
            "event" | "event_name" => self.event_name = Some(value.to_owned()),
            "component" => self.component = Some(value.to_owned()),
            "result" | "outcome" => self.outcome = Some(value.to_owned()),
            "operation" => self.operation = Some(value.to_owned()),
            "class" | "error_class" => self.error_class = Some(value.to_owned()),
            _ => {}
        }
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        if matches!(field.name(), "revision" | "runtime_revision") {
            self.runtime_revision = Some(value);
        }
    }

    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        if value >= 0 && matches!(field.name(), "revision" | "runtime_revision") {
            self.runtime_revision = Some(value as u64);
        }
    }

    fn record_bool(&mut self, _field: &tracing::field::Field, _value: bool) {}

    fn record_debug(&mut self, _field: &tracing::field::Field, _value: &dyn fmt::Debug) {}
}

fn telemetry_outcome_from_class(value: &str) -> OutcomeClass {
    match value {
        "timeout" => OutcomeClass::Timeout,
        "cancelled" | "canceled" => OutcomeClass::Cancelled,
        "invalid_input" | "rejected" => OutcomeClass::Rejected,
        "dropped" => OutcomeClass::Dropped,
        _ => OutcomeClass::Failure,
    }
}

fn telemetry_level(level: tracing::Level) -> TelemetryLogLevel {
    match level {
        tracing::Level::TRACE => TelemetryLogLevel::Trace,
        tracing::Level::DEBUG => TelemetryLogLevel::Debug,
        tracing::Level::INFO => TelemetryLogLevel::Info,
        tracing::Level::WARN => TelemetryLogLevel::Warn,
        tracing::Level::ERROR => TelemetryLogLevel::Error,
    }
}

fn telemetry_component(value: &str) -> TelemetryComponent {
    match value {
        "runtime" => TelemetryComponent::Runtime,
        "listener" => TelemetryComponent::Listener,
        "dns" => TelemetryComponent::Dns,
        "resolution" => TelemetryComponent::Resolution,
        "policy" => TelemetryComponent::Policy,
        "upstream" => TelemetryComponent::Upstream,
        "cache" => TelemetryComponent::Cache,
        "resource" => TelemetryComponent::Resource,
        "storage" => TelemetryComponent::Storage,
        "telemetry" => TelemetryComponent::Telemetry,
        "management" => TelemetryComponent::Management,
        _ => TelemetryComponent::Application,
    }
}

fn telemetry_outcome(value: &str) -> OutcomeClass {
    match value {
        "failure" | "failed" => OutcomeClass::Failure,
        "timeout" => OutcomeClass::Timeout,
        "cancelled" | "canceled" => OutcomeClass::Cancelled,
        "rejected" => OutcomeClass::Rejected,
        "dropped" => OutcomeClass::Dropped,
        _ => OutcomeClass::Success,
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 包装敏感值，并在所有常规格式化路径中固定脱敏。
#[derive(Clone, Copy, Default)]
pub struct Sensitive<T>(T);

impl<T> Sensitive<T> {
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> fmt::Debug for Sensitive<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Sensitive([REDACTED])")
    }
}

impl<T> fmt::Display for Sensitive<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn cold_start_log_creates_parent_and_reopen_appends() {
        use std::io::Write;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("_fluxdns/tests/logging-startup")
            .join(format!(
                "{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        let path = root.join("nested/service.log");
        super::open_log_file(&path)
            .unwrap()
            .write_all(b"first\n")
            .unwrap();
        super::open_log_file(&path)
            .unwrap()
            .write_all(b"second\n")
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"first\nsecond\n");
        assert!(super::open_log_file(&path.join("child.log")).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"first\nsecond\n");
    }

    use std::{
        fs,
        io::{self, Write},
        str::FromStr,
        sync::{Arc, Mutex as StdMutex},
        time::{Duration, Instant, SystemTime},
    };

    use crate::dns::Deadline;
    use crate::ports::PortErrorClass;
    use crate::ports::telemetry::{
        Component as TelemetryComponent, ComponentHealthEvent, ComponentHealthState,
        EventName as TelemetryEventName, HealthSink, LogEvent as TelemetryLogEvent,
        LogLevel as TelemetryLogLevel, LogSink, MetricEvent as TelemetryMetricEvent,
        MetricName as TelemetryMetricName, MetricValue as TelemetryMetricValue, MetricsSink,
    };
    use tracing_subscriber::layer::SubscriberExt as _;

    use super::{
        LogLevel, MetricSnapshot, Sensitive, StructuredTelemetryOutput, TelemetryOutput,
        TelemetryWriter, TelemetryWriterBuildError, TypedTracingLayer, bootstrap_subscriber,
        lock_unpoisoned,
    };

    #[test]
    fn bootstrap_subscriber_can_be_built() {
        let subscriber = bootstrap_subscriber();
        let _dispatch = tracing::Dispatch::new(subscriber);
    }

    #[test]
    fn typed_tracing_layer_maps_safe_fields_into_telemetry_writer() {
        let output = Arc::new(RecordingTelemetryOutput::default());
        let writer = Arc::new(TelemetryWriter::new(4, output.clone()).unwrap());
        let subscriber = tracing_subscriber::registry().with(TypedTracingLayer {
            writer: Arc::clone(&writer),
        });
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                event = "runtime_ready",
                component = "runtime",
                result = "success",
                revision = 7_u64,
                "runtime_ready"
            );
        });

        writer
            .flush_now(Deadline::new(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        let logs = output.logs.lock().unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0], "runtime_ready");
    }

    #[test]
    fn log_level_parsing_is_case_insensitive_and_strict() {
        assert_eq!(LogLevel::from_str("trace"), Ok(LogLevel::Trace));
        assert_eq!(LogLevel::from_str("DEBUG"), Ok(LogLevel::Debug));
        assert_eq!(LogLevel::from_str("Info"), Ok(LogLevel::Info));
        assert_eq!(LogLevel::from_str("WARN"), Ok(LogLevel::Warn));
        assert_eq!(LogLevel::from_str("error"), Ok(LogLevel::Error));
        assert!(LogLevel::from_str("warning").is_err());
        assert!(LogLevel::from_str(" info ").is_err());
    }

    #[test]
    fn sensitive_value_never_appears_in_debug_or_display() {
        let secret = "do-not-log-this-value";
        let sensitive = Sensitive::new(secret);
        let debug = format!("{sensitive:?}");
        let display = format!("{sensitive}");
        let derived_debug = format!("{:?}", Some(sensitive));

        assert!(!debug.contains(secret));
        assert!(!display.contains(secret));
        assert!(!derived_debug.contains(secret));
        assert_eq!(debug, "Sensitive([REDACTED])");
        assert_eq!(display, "[REDACTED]");
        assert_eq!(derived_debug, "Some(Sensitive([REDACTED]))");
    }

    #[derive(Default)]
    struct RecordingTelemetryOutput {
        fail: std::sync::atomic::AtomicBool,
        logs: StdMutex<Vec<String>>,
        metrics: StdMutex<usize>,
        health: StdMutex<usize>,
        health_events: StdMutex<Vec<ComponentHealthEvent>>,
        snapshots: StdMutex<Vec<MetricSnapshot>>,
    }

    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("injected output failure"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("injected output failure"))
        }
    }

    struct RecordingWriter(Arc<StdMutex<Vec<u8>>>);

    impl Write for RecordingWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl RecordingTelemetryOutput {
        fn check(&self, operation: &'static str) -> Result<(), crate::ports::PortError> {
            if self.fail.load(std::sync::atomic::Ordering::Acquire) {
                Err(crate::ports::PortError::new(
                    PortErrorClass::Unavailable,
                    operation,
                ))
            } else {
                Ok(())
            }
        }
    }

    impl TelemetryOutput for RecordingTelemetryOutput {
        fn write_metric_snapshot(
            &self,
            _instance: &str,
            metric: &MetricSnapshot,
        ) -> Result<(), crate::ports::PortError> {
            self.check("test.telemetry.metric_snapshot")?;
            self.snapshots.lock().unwrap().push(*metric);
            Ok(())
        }

        fn write_log(&self, event: &TelemetryLogEvent) -> Result<(), crate::ports::PortError> {
            self.check("test.telemetry.log")?;
            self.logs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event.name.as_str().to_owned());
            Ok(())
        }

        fn write_metric(
            &self,
            _event: &TelemetryMetricEvent,
        ) -> Result<(), crate::ports::PortError> {
            self.check("test.telemetry.metric")?;
            *self
                .metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
            Ok(())
        }

        fn write_health(
            &self,
            event: &ComponentHealthEvent,
        ) -> Result<(), crate::ports::PortError> {
            self.check("test.telemetry.health")?;
            *self
                .health
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
            self.health_events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event.clone());
            Ok(())
        }
    }

    fn telemetry_log(level: TelemetryLogLevel) -> TelemetryLogEvent {
        TelemetryLogEvent {
            occurred_at: SystemTime::UNIX_EPOCH,
            level,
            name: TelemetryEventName::parse("dns.request.complete").unwrap(),
            component: TelemetryComponent::Dns,
            request_digest: None,
            configured_id: None,
            outcome: crate::ports::telemetry::OutcomeClass::Success,
            runtime_revision: None,
            message: "safe message",
            operation: None,
            error_class: None,
        }
    }

    fn telemetry_health() -> ComponentHealthEvent {
        let now = Instant::now();
        ComponentHealthEvent {
            component: TelemetryComponent::Telemetry,
            state: ComponentHealthState::Healthy,
            first_seen: now,
            last_changed: now,
            last_success: Some(now),
            retry_count: 0,
            stale_age_micros: None,
            persistence_gap: false,
            safe_reason: None,
        }
    }

    fn accepted_metric(value: u64) -> TelemetryMetricEvent {
        use crate::ports::telemetry::{MetricLabel, MetricLabelKey, MetricLabelValue};
        TelemetryMetricEvent::new(
            TelemetryMetricName::ResolutionEventsAccepted,
            vec![
                MetricLabel::new(
                    MetricLabelKey::Component,
                    MetricLabelValue::Component(TelemetryComponent::Resolution),
                )
                .unwrap(),
            ],
            TelemetryMetricValue::Counter(value),
        )
        .unwrap()
    }

    #[test]
    fn aggregated_metrics_survive_log_congestion_and_output_retry() {
        let output = Arc::new(RecordingTelemetryOutput::default());
        let writer = TelemetryWriter::new(1, output.clone()).unwrap();
        writer.emit(telemetry_log(TelemetryLogLevel::Warn)).unwrap();
        writer.record(accepted_metric(3)).unwrap();
        writer.record(accepted_metric(4)).unwrap();
        assert_eq!(writer.stats().pending(), 1);
        assert_eq!(
            writer.metric_snapshot()[0].value,
            TelemetryMetricValue::Counter(7)
        );
        output.fail.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(
            writer
                .flush_now(Deadline::new(Instant::now() + Duration::from_secs(1)))
                .is_err()
        );
        assert_eq!(writer.stats().pending(), 1);
        assert_eq!(
            writer.metric_snapshot()[0].value,
            TelemetryMetricValue::Counter(7)
        );
        output
            .fail
            .store(false, std::sync::atomic::Ordering::SeqCst);
        writer
            .flush_now(Deadline::new(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        writer
            .flush_now(Deadline::new(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        assert_eq!(
            output
                .snapshots
                .lock()
                .unwrap()
                .iter()
                .map(|item| item.value)
                .collect::<Vec<_>>(),
            vec![TelemetryMetricValue::Counter(7); 2]
        );
        // 快照写失败不制造待发队列，也不丢掉已聚合的值。
        output.fail.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(
            writer
                .flush_now(Deadline::new(Instant::now() + Duration::from_secs(1)))
                .is_err()
        );
        writer.record(accepted_metric(2)).unwrap();
        assert_eq!(writer.stats().pending(), 0);
        output
            .fail
            .store(false, std::sync::atomic::Ordering::SeqCst);
        writer
            .shutdown(Deadline::new(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        assert_eq!(
            output.snapshots.lock().unwrap().last().unwrap().value,
            TelemetryMetricValue::Counter(9)
        );
        assert!(writer.record(accepted_metric(1)).is_err());
        assert_eq!(writer.stats().rejected_metrics(), 1);
    }

    #[test]
    fn shutdown_snapshot_contains_every_accepted_concurrent_metric() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let output = Arc::new(RecordingTelemetryOutput::default());
        let writer = Arc::new(TelemetryWriter::new(1, output.clone()).unwrap());
        writer.record(accepted_metric(0)).unwrap();
        let accepted = Arc::new(AtomicU64::new(0));
        let barrier = Arc::new(std::sync::Barrier::new(5));
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let writer = writer.clone();
                let accepted = accepted.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    for _ in 0..100 {
                        if writer.record(accepted_metric(1)).is_ok() {
                            accepted.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                })
            })
            .collect();
        barrier.wait();
        writer
            .shutdown(Deadline::new(Instant::now() + Duration::from_secs(2)))
            .unwrap();
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(
            output.snapshots.lock().unwrap().last().unwrap().value,
            TelemetryMetricValue::Counter(accepted.load(Ordering::SeqCst))
        );
    }

    #[test]
    fn log_time_preserves_milliseconds_offsets_and_epoch_boundaries() {
        use jiff::tz::{Offset, TimeZone};

        let time = SystemTime::UNIX_EPOCH + Duration::from_millis(1_794_039_681_586);
        assert_eq!(
            super::format_log_time_in_zone(time, TimeZone::fixed(Offset::from_hours(8).unwrap()))
                .unwrap(),
            "2026-11-07T16:21:21.586+08:00",
        );
        assert_eq!(
            super::format_log_time_in_zone(time, TimeZone::UTC).unwrap(),
            "2026-11-07T08:21:21.586+00:00",
        );
        assert_eq!(
            super::format_log_time_in_zone(SystemTime::UNIX_EPOCH, TimeZone::UTC).unwrap(),
            "1970-01-01T00:00:00.000+00:00",
        );
        assert_eq!(
            super::format_log_time_in_zone(
                SystemTime::UNIX_EPOCH - Duration::from_millis(1),
                TimeZone::UTC
            )
            .unwrap(),
            "1969-12-31T23:59:59.999+00:00",
        );
        assert_eq!(
            super::format_log_time_in_zone(time + Duration::from_nanos(999_999), TimeZone::UTC)
                .unwrap(),
            "2026-11-07T08:21:21.586+00:00",
        );
    }

    #[test]
    fn log_time_disambiguates_repeated_daylight_saving_hour() {
        let timezone = jiff::tz::TimeZone::get("America/New_York").unwrap();
        for (instant, expected) in [
            ("2026-11-01T05:30:00Z", "2026-11-01T01:30:00.000-04:00"),
            ("2026-11-01T06:30:00Z", "2026-11-01T01:30:00.000-05:00"),
        ] {
            let time = SystemTime::from(instant.parse::<jiff::Timestamp>().unwrap());
            assert_eq!(
                super::format_log_time_in_zone(time, timezone.clone()).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn log_time_reports_out_of_range_instead_of_fabricating_epoch() {
        let time = SystemTime::from(jiff::Timestamp::MAX) + Duration::from_secs(86_400);
        let error = super::format_log_time_in_zone(time, jiff::tz::TimeZone::UTC).unwrap_err();
        assert!(matches!(error.class(), PortErrorClass::InvalidInput));
        assert_eq!(error.operation(), "observability.telemetry.time");
    }

    #[test]
    fn structured_records_start_with_readable_time_and_preserve_json_fields() {
        let bytes = Arc::new(StdMutex::new(Vec::new()));
        let output = Arc::new(StructuredTelemetryOutput::from_writer(Box::new(
            RecordingWriter(bytes.clone()),
        )));
        let before = jiff::Timestamp::now().as_millisecond();
        let mut log = telemetry_log(TelemetryLogLevel::Info);
        log.occurred_at = SystemTime::UNIX_EPOCH + Duration::from_millis(1_794_039_681_586);
        log.message = "safe \"quoted\" message\\with\nnewline\tand tab";
        output.write_log(&log).unwrap();
        output.write_metric(&accepted_metric(2)).unwrap();
        let writer = TelemetryWriter::new(1, output.clone()).unwrap();
        writer.record(accepted_metric(2)).unwrap();
        let instance = "instance\"\\\n";
        output
            .write_metric_snapshot(instance, &writer.metric_snapshot()[0])
            .unwrap();
        output.write_health(&telemetry_health()).unwrap();
        let after = jiff::Timestamp::now().as_millisecond();

        let text = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
        let rows: Vec<serde_json::Value> = text
            .lines()
            .map(|line| {
                assert!(line.starts_with("{\"time\":\""), "{line}");
                serde_json::from_str(line).unwrap()
            })
            .collect();
        assert_eq!(rows.len(), 4);
        for (row, kind) in rows.iter().zip(["log", "metric", "metric", "health"]) {
            assert_eq!(row["kind"], kind);
            assert!(row.get("occurred_at_ms").is_none());
            let time = row["time"].as_str().unwrap();
            assert_eq!(time.len(), 29);
            assert_eq!(&time[19..20], ".");
            let parsed = time.parse::<jiff::Timestamp>().unwrap();
            if kind != "log" {
                assert!((before..=after).contains(&parsed.as_millisecond()));
            }
        }
        assert_eq!(
            rows[0]["time"],
            super::format_log_time(log.occurred_at).unwrap()
        );
        assert_eq!(rows[0]["message"], log.message);
        assert_eq!(rows[0]["has_request_digest"], false);
        assert_eq!(rows[0]["has_configured_id"], false);
        assert_eq!(rows[1]["value"], "Counter(2)");
        assert_eq!(rows[2]["value"], "Counter(2)");
        assert_eq!(rows[2]["temporality"], "cumulative");
        assert_eq!(rows[2]["writer_instance"], instance);
        assert_eq!(rows[2]["labels"][0]["key"], "component");
        assert_eq!(rows[2]["labels"][0]["value"], "resolution");
        assert!(rows[2]["histogram"].is_null());
        assert_eq!(rows[3]["state"], "healthy");
    }

    #[test]
    fn bootstrap_timer_uses_readable_time_with_milliseconds_and_offset() {
        use tracing_subscriber::fmt::{format::Writer, time::FormatTime};

        let before = jiff::Timestamp::now().as_millisecond();
        let mut text = String::new();
        super::LogTimer
            .format_time(&mut Writer::new(&mut text))
            .unwrap();
        assert_eq!(text.len(), 29);
        let parsed = text.parse::<jiff::Timestamp>().unwrap().as_millisecond();
        assert!((before..=jiff::Timestamp::now().as_millisecond()).contains(&parsed));
    }

    #[test]
    fn aggregated_output_declares_temporality_and_writer_identity() {
        let bytes = Arc::new(StdMutex::new(Vec::new()));
        let output = Arc::new(StructuredTelemetryOutput::from_writer(Box::new(
            RecordingWriter(bytes.clone()),
        )));
        let writer = TelemetryWriter::new(1, output.clone()).unwrap();
        writer.record(accepted_metric(2)).unwrap();
        writer
            .flush_now(Deadline::new(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        writer
            .shutdown(Deadline::new(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        let next = TelemetryWriter::new(1, output).unwrap();
        next.record(accepted_metric(1)).unwrap();
        next.shutdown(Deadline::new(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        let text = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
        let rows: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["temporality"], "cumulative");
        assert_eq!(rows[0]["value"], "Counter(2)");
        assert_eq!(rows[0]["writer_instance"], rows[1]["writer_instance"]);
        assert_ne!(rows[0]["writer_instance"], rows[2]["writer_instance"]);
        assert!(!text.contains("request_digest"));
    }

    #[test]
    fn unknown_metric_kinds_are_rejected_without_mutation() {
        let output = Arc::new(RecordingTelemetryOutput::default());
        let writer = TelemetryWriter::new(1, output).unwrap();
        writer.record(accepted_metric(u64::MAX)).unwrap();
        assert!(writer.record(accepted_metric(1)).is_err());
        assert!(
            writer
                .record(
                    TelemetryMetricEvent::new(
                        TelemetryMetricName::ResolutionEventsAccepted,
                        vec![],
                        TelemetryMetricValue::DurationMicros(1),
                    )
                    .unwrap()
                )
                .is_err()
        );
        assert_eq!(writer.stats().rejected_metrics(), 2);
        assert_eq!(
            writer.metric_snapshot()[0].value,
            TelemetryMetricValue::Counter(u64::MAX)
        );
    }

    #[test]
    fn telemetry_writer_is_bounded_and_preserves_high_priority_logs() {
        let output = Arc::new(RecordingTelemetryOutput::default());
        assert!(matches!(
            TelemetryWriter::new(0, output.clone()),
            Err(TelemetryWriterBuildError::ZeroCapacity)
        ));
        let writer = TelemetryWriter::new(1, output.clone()).unwrap();

        LogSink::emit(&writer, telemetry_log(TelemetryLogLevel::Info)).unwrap();
        LogSink::emit(&writer, telemetry_log(TelemetryLogLevel::Debug)).unwrap();
        assert_eq!(writer.stats().dropped_low_priority(), 1);
        LogSink::emit(&writer, telemetry_log(TelemetryLogLevel::Error)).unwrap();
        assert_eq!(writer.stats().dropped_low_priority(), 2);

        let summary = writer
            .flush_now(Deadline::new(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        assert_eq!(summary.emitted, 1);
        let logs = output.logs.lock().unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0], "dns.request.complete");
        assert_eq!(writer.stats().pending(), 0);
    }

    #[test]
    fn telemetry_writer_rejects_high_priority_when_no_lower_priority_can_be_evicted() {
        let output = Arc::new(RecordingTelemetryOutput::default());
        let writer = TelemetryWriter::new(1, output).unwrap();
        LogSink::emit(&writer, telemetry_log(TelemetryLogLevel::Warn)).unwrap();
        let error = LogSink::emit(&writer, telemetry_log(TelemetryLogLevel::Error)).unwrap_err();
        assert!(matches!(error.class(), PortErrorClass::ResourceExhausted));
        assert_eq!(writer.stats().pending(), 1);
    }

    #[test]
    fn telemetry_writer_queues_duration_samples_and_health_without_waiting_for_output() {
        let output = Arc::new(RecordingTelemetryOutput::default());
        let writer = TelemetryWriter::new(2, output.clone()).unwrap();
        MetricsSink::record(
            &writer,
            TelemetryMetricEvent::new(
                TelemetryMetricName::RequestLatency,
                Vec::new(),
                TelemetryMetricValue::DurationMicros(1),
            )
            .unwrap(),
        )
        .unwrap();
        HealthSink::update(&writer, telemetry_health()).unwrap();
        writer
            .flush_now(Deadline::new(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        assert_eq!(*output.metrics.lock().unwrap(), 1);
        assert_eq!(*output.health.lock().unwrap(), 1);
    }

    #[test]
    fn telemetry_writer_preserves_health_lifecycle_fields() {
        let output = Arc::new(RecordingTelemetryOutput::default());
        let writer = TelemetryWriter::new(4, output.clone()).unwrap();
        let first = Instant::now();
        let changed = first + Duration::from_secs(1);
        let recovered = changed + Duration::from_secs(1);

        let mut failed = telemetry_health();
        failed.component = TelemetryComponent::Storage;
        failed.state = ComponentHealthState::Failed;
        failed.first_seen = first;
        failed.last_changed = first;
        failed.last_success = None;
        failed.stale_age_micros = Some(3_000_000);
        failed.persistence_gap = true;
        HealthSink::update(&writer, failed.clone()).unwrap();

        let mut repeated = failed.clone();
        repeated.first_seen = changed;
        repeated.last_changed = changed;
        repeated.retry_count = 2;
        HealthSink::update(&writer, repeated).unwrap();

        let mut healthy = failed;
        healthy.state = ComponentHealthState::Healthy;
        healthy.first_seen = recovered;
        healthy.last_changed = recovered;
        healthy.last_success = Some(recovered);
        healthy.retry_count = 0;
        healthy.stale_age_micros = Some(9_000_000);
        healthy.persistence_gap = false;
        HealthSink::update(&writer, healthy).unwrap();

        writer
            .flush_now(Deadline::new(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        let events = output
            .health_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(events.len(), 3);
        assert_eq!(events[1].first_seen, first);
        assert_eq!(events[1].last_changed, first);
        assert_eq!(events[1].retry_count, 2);
        assert_eq!(events[1].stale_age_micros, Some(3_000_000));
        assert_eq!(events[2].first_seen, first);
        assert_eq!(events[2].last_changed, recovered);
        assert_eq!(events[2].last_success, Some(recovered));
        assert_eq!(events[2].retry_count, 2);
        assert_eq!(events[2].stale_age_micros, None);
        assert!(!events[2].persistence_gap);
    }

    #[test]
    fn telemetry_writer_suppresses_repeated_healthy_heartbeats_and_emits_changed_metrics() {
        let output = Arc::new(RecordingTelemetryOutput::default());
        let writer = TelemetryWriter::new(8, output.clone()).unwrap();
        HealthSink::update(&writer, telemetry_health()).unwrap();
        HealthSink::update(&writer, telemetry_health()).unwrap();
        HealthSink::update(&writer, telemetry_health()).unwrap();
        writer
            .flush_periodic(
                Deadline::new(Instant::now() + Duration::from_secs(1)),
                false,
            )
            .unwrap();
        // 连续三次 Healthy 心跳只应落盘首次上报。
        assert_eq!(*output.health.lock().unwrap(), 1);
        assert!(output.snapshots.lock().unwrap().is_empty());

        // 首次周期指标刷盘写出变化快照，第二次无变化时不重复刷盘。
        writer.record(accepted_metric(2)).unwrap();
        writer
            .flush_periodic(Deadline::new(Instant::now() + Duration::from_secs(1)), true)
            .unwrap();
        assert_eq!(output.snapshots.lock().unwrap().len(), 1);
        writer
            .flush_periodic(Deadline::new(Instant::now() + Duration::from_secs(1)), true)
            .unwrap();
        assert_eq!(output.snapshots.lock().unwrap().len(), 1);

        // 指标增长后再次刷盘才会写出新快照。
        writer.record(accepted_metric(1)).unwrap();
        writer
            .flush_periodic(Deadline::new(Instant::now() + Duration::from_secs(1)), true)
            .unwrap();
        assert_eq!(output.snapshots.lock().unwrap().len(), 2);
    }

    #[test]
    fn typed_tracing_layer_preserves_safe_operation_and_error_class() {
        let bytes = Arc::new(StdMutex::new(Vec::new()));
        let output = Arc::new(StructuredTelemetryOutput::from_writer(Box::new(
            RecordingWriter(Arc::clone(&bytes)),
        )));
        let writer = Arc::new(TelemetryWriter::new(4, output).unwrap());
        let subscriber = tracing_subscriber::registry().with(TypedTracingLayer {
            writer: Arc::clone(&writer),
        });
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(
                event = "service_overview_detail_fallback",
                component = "storage",
                operation = "detail_overview.sources",
                class = "timeout",
                "详情分片聚合失败"
            );
        });
        writer
            .flush_periodic(
                Deadline::new(Instant::now() + Duration::from_secs(1)),
                false,
            )
            .unwrap();
        let text = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
        let row: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(row["level"], "warn");
        assert_eq!(row["event"], "service_overview_detail_fallback");
        assert_eq!(row["outcome"], "timeout");
        assert_eq!(row["operation"], "detail_overview.sources");
        assert_eq!(row["error_class"], "timeout");
    }

    #[tokio::test]
    async fn telemetry_writer_requeues_output_failures_and_honors_deadline() {
        let output = Arc::new(RecordingTelemetryOutput::default());
        let writer = TelemetryWriter::new(1, output.clone()).unwrap();
        LogSink::emit(&writer, telemetry_log(TelemetryLogLevel::Error)).unwrap();
        output
            .fail
            .store(true, std::sync::atomic::Ordering::Release);
        let failed = writer.flush_now(Deadline::new(Instant::now() + Duration::from_secs(1)));
        assert!(failed.is_err());
        assert_eq!(writer.stats().pending(), 1);
        assert_eq!(writer.stats().failed(), 1);
        {
            let health = lock_unpoisoned(&writer.health);
            let record = health.get(&TelemetryComponent::Telemetry).unwrap();
            assert_eq!(record.state, ComponentHealthState::Failed);
            assert_eq!(record.retry_count, 1);
        }

        let expired = writer.flush_now(Deadline::new(Instant::now()));
        assert!(matches!(
            expired.unwrap_err().class(),
            PortErrorClass::Timeout
        ));
        assert_eq!(writer.stats().pending(), 1);

        output
            .fail
            .store(false, std::sync::atomic::Ordering::Release);
        let summary = LogSink::flush(
            &writer,
            Deadline::new(Instant::now() + Duration::from_secs(1)),
        )
        .await
        .unwrap();
        assert_eq!(summary.emitted, 1);
        assert_eq!(writer.stats().pending(), 0);
        {
            let health = lock_unpoisoned(&writer.health);
            let record = health.get(&TelemetryComponent::Telemetry).unwrap();
            assert_eq!(record.state, ComponentHealthState::Healthy);
            assert_eq!(record.retry_count, 1);
            assert!(record.last_success.is_some());
        }
    }

    #[test]
    fn telemetry_writer_shutdown_closes_future_emits_after_flush() {
        let output = Arc::new(RecordingTelemetryOutput::default());
        let writer = TelemetryWriter::new(1, output).unwrap();
        LogSink::emit(&writer, telemetry_log(TelemetryLogLevel::Info)).unwrap();
        writer
            .shutdown(Deadline::new(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        assert!(writer.stats().closed());
        let error = LogSink::emit(&writer, telemetry_log(TelemetryLogLevel::Info)).unwrap_err();
        assert!(matches!(error.class(), PortErrorClass::Unavailable));
    }

    #[test]
    fn structured_output_writes_typed_events_to_a_real_file() {
        let path = std::env::temp_dir().join(format!(
            "fluxdns-telemetry-output-{}-{}.log",
            std::process::id(),
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let output = StructuredTelemetryOutput::file(&path).unwrap();
        output
            .write_log(&telemetry_log(TelemetryLogLevel::Info))
            .unwrap();
        output
            .write_metric(
                &TelemetryMetricEvent::new(
                    TelemetryMetricName::RequestsTotal,
                    Vec::new(),
                    TelemetryMetricValue::Counter(1),
                )
                .unwrap(),
            )
            .unwrap();
        output.write_health(&telemetry_health()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.lines().all(|line| line.starts_with("{\"time\":\"")));
        assert!(!content.contains("occurred_at_ms"));
        assert!(content.contains("\"kind\":\"log\""));
        assert!(content.contains("\"event\":\"dns.request.complete\""));
        assert!(content.contains("\"kind\":\"metric\""));
        assert!(content.contains("\"kind\":\"health\""));
        assert!(!content.contains("raw_dns_wire"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn structured_output_falls_back_when_primary_writer_fails() {
        let fallback = Arc::new(StdMutex::new(Vec::new()));
        let output = StructuredTelemetryOutput::from_writer_with_fallback(
            Box::new(FailingWriter),
            Some(Box::new(RecordingWriter(Arc::clone(&fallback)))),
        );

        output
            .write_log(&telemetry_log(TelemetryLogLevel::Error))
            .unwrap();

        let content = String::from_utf8(
            fallback
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        )
        .unwrap();
        assert!(content.starts_with("{\"time\":\""));
        assert!(content.contains("\"kind\":\"log\""));
        assert!(content.contains("\"event\":\"dns.request.complete\""));
    }

    /// 验证主输出与 fallback 同时失败时返回稳定、安全的错误边界。
    #[test]
    fn structured_output_reports_failure_when_primary_and_fallback_fail() {
        let output = StructuredTelemetryOutput::from_writer_with_fallback(
            Box::new(FailingWriter),
            Some(Box::new(FailingWriter)),
        );

        let error = output
            .write_log(&telemetry_log(TelemetryLogLevel::Error))
            .unwrap_err();
        assert!(matches!(error.class(), PortErrorClass::Unavailable));
        assert_eq!(error.operation(), "observability.telemetry.output");
    }
}
