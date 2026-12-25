import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { Segmented } from "antd";
import { Clock3 } from "lucide-react";
import type { ServiceMetrics } from "./api";
import { TREND_WINDOW_MS, type RateSample, type RateTrend } from "./rateTrend";
import { useServerTimeZone } from "@/shared/time/TimeZoneContext";
import { formatTimeParts, timeZoneLabel } from "@/shared/time/time-zone";

const RATE_HEIGHT = 252;
const LATENCY_HEIGHT = 288;
const RATE_LEFT = 42;
const RATE_RIGHT = 48;
const LATENCY_LEFT = 54;
const LATENCY_RIGHT = 18;
const TOP = 18;
const BOTTOM = 34;
const ACTIVITY_GAP = 10;
const ACTIVITY_HEIGHT = 26;
/** 活跃度微条按 5 秒聚合一个柱，10 分钟窗口共 120 根。 */
const ACTIVITY_BUCKET_MS = 5_000;
/** 逐秒序列允许的最大相邻采样间隔，更宽的间隔按缺口处理。 */
const SAMPLE_GAP_MS = 1_500;

type ChartMode = "rate" | "latency";
type LatencyScale = "log" | "linear";

interface LatencyYScale {
  ceiling: number;
  ticks: number[];
  yOf: (value: number) => number;
}

interface SeriesSegment {
  line: string;
  area?: string;
}

interface ActivityBucket {
  at_ms: number;
  count: number;
}

/** 双模式实时趋势图：「请求速率」(QPS/RPM 逐秒双轴) 与「响应延迟」(60 秒滚动均值共享单轴 + 底部活跃度微条)。 */
export function MetricsTrendChart({ metrics, rateTrend }: { metrics: ServiceMetrics; rateTrend: RateTrend }) {
  const { timeZone } = useServerTimeZone();
  const formatTime = (at: number) => formatTimeParts(at, timeZone).time;
  const plotRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(1000);
  const [mode, setMode] = useState<ChartMode>("rate");
  const [latencyScale, setLatencyScale] = useState<LatencyScale>("log");
  const isLatency = mode === "latency";
  const svgHeight = isLatency ? LATENCY_HEIGHT : RATE_HEIGHT;
  const leftPad = isLatency ? LATENCY_LEFT : RATE_LEFT;
  const rightPad = isLatency ? LATENCY_RIGHT : RATE_RIGHT;
  const plotWidth = width - leftPad - rightPad;
  const plotHeight = isLatency
    ? svgHeight - TOP - BOTTOM - ACTIVITY_GAP - ACTIVITY_HEIGHT
    : svgHeight - TOP - BOTTOM;
  const activityTop = TOP + plotHeight + ACTIVITY_GAP;
  const startAt = metrics.sampled_at_ms - TREND_WINDOW_MS;
  const endAt = metrics.sampled_at_ms;

  const leftSeries = mode === "rate" ? rateTrend.qps : metrics.client_latency_trend;
  const rightSeries = mode === "rate" ? rateTrend.rpm : metrics.upstream_latency_trend;

  const timeline = useMemo(
    () => [...new Set([...leftSeries, ...rightSeries].map(({ at_ms }) => at_ms))]
      .filter((at) => at >= startAt && at <= endAt).sort((a, b) => a - b),
    [leftSeries, rightSeries, startAt, endAt],
  );
  const [selectedAt, setSelectedAt] = useState<number | undefined>(() => timeline.at(-1));
  const [followLatest, setFollowLatest] = useState(true);
  const [showTooltip, setShowTooltip] = useState(false);
  const [showLeft, setShowLeft] = useState(true);
  const [showRight, setShowRight] = useState(true);

  const leftRateMax = mode === "rate" ? axisMaximum(leftSeries, startAt, endAt) : 1;
  const rightRateMax = mode === "rate" ? axisMaximum(rightSeries, startAt, endAt) : 1;

  // 延迟模式两条曲线同单位（ms）共享单一左 Y 轴，只按当前可见系列动态缩放。
  const sharedLatencyScale = useMemo(() => {
    if (!isLatency) return undefined;
    const visibleSeries: RateSample[] = [
      ...(showLeft ? leftSeries : []),
      ...(showRight ? rightSeries : []),
    ];
    const peak = visiblePeak(visibleSeries, startAt, endAt);
    return buildLatencyYScale(peak, latencyScale, TOP, plotHeight);
  }, [isLatency, showLeft, showRight, leftSeries, rightSeries, startAt, endAt, latencyScale, plotHeight]);

  // 延迟模式底部 5 秒活跃度微条，直接复用当前窗口的逐秒 QPS 样本。
  const activityBuckets = useMemo(
    () => (isLatency ? buildActivityBuckets(rateTrend.qps, startAt, endAt) : []),
    [isLatency, rateTrend.qps, startAt, endAt],
  );
  const maxActivityCount = useMemo(
    () => Math.max(1, ...activityBuckets.map((bucket) => bucket.count)),
    [activityBuckets],
  );

  const selected = timeline.length === 0 ? undefined : followLatest || selectedAt === undefined ? timeline.at(-1) : nearestTime(timeline, selectedAt);
  const selectedX = selected === undefined ? 0 : xPosition(selected, startAt, endAt, leftPad, rightPad, width);
  const leftSelected = nearestSample(leftSeries, selected, startAt, endAt);
  const rightSelected = nearestSample(rightSeries, selected, startAt, endAt);
  const hasValues = [...leftSeries, ...rightSeries].some((sample) => sample.at_ms >= startAt && sample.at_ms <= endAt && sample.value.state === "available");
  const ticks = axisTicks(startAt, endAt, width);

  const leftYOf = isLatency && sharedLatencyScale
    ? sharedLatencyScale.yOf
    : (value: number) => TOP + plotHeight - (value / leftRateMax) * plotHeight;
  const rightYOf = isLatency && sharedLatencyScale
    ? sharedLatencyScale.yOf
    : (value: number) => TOP + plotHeight - (value / rightRateMax) * plotHeight;

  const leftSegments = showLeft
    ? seriesSegments(leftSeries, startAt, endAt, leftYOf, leftPad, rightPad, width, TOP + plotHeight, isLatency)
    : [];
  const rightSegments = showRight
    ? seriesSegments(rightSeries, startAt, endAt, rightYOf, leftPad, rightPad, width, TOP + plotHeight, isLatency)
    : [];

  useEffect(() => {
    const plot = plotRef.current;
    if (!plot) return;
    // 以容器像素宽度作为 viewBox，窄屏文字和命中位置不随整幅 SVG 缩小。
    const observer = new ResizeObserver(([entry]) => {
      if (entry && entry.contentRect.width > 0) setWidth(Math.max(200, entry.contentRect.width));
    });
    observer.observe(plot);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    if (followLatest) setSelectedAt(timeline.at(-1));
  }, [followLatest, timeline]);

  const selectFromPointer = (event: PointerEvent<SVGSVGElement>) => {
    if (timeline.length === 0) return;
    const bounds = event.currentTarget.getBoundingClientRect();
    if (bounds.width === 0) return;
    const plotX = Math.max(0, Math.min(plotWidth, (event.clientX - bounds.left) / bounds.width * width - leftPad));
    const at = startAt + (plotX / plotWidth) * (endAt - startAt);
    setFollowLatest(false);
    setShowTooltip(true);
    setSelectedAt(nearestTime(timeline, at));
  };
  const selectFromKeyboard = (event: KeyboardEvent<HTMLDivElement>) => {
    if (timeline.length === 0 || !["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    setFollowLatest(false);
    setShowTooltip(true);
    const current = Math.max(0, timeline.indexOf(selected ?? timeline.at(-1)!));
    const index = event.key === "Home" ? 0
      : event.key === "End" ? timeline.length - 1
        : event.key === "ArrowLeft" ? Math.max(0, current - 1)
          : Math.min(timeline.length - 1, current + 1);
    setSelectedAt(timeline[index]);
  };

  const leftToneClass = mode === "rate" ? "qps" : "client-latency";
  const rightToneClass = mode === "rate" ? "rpm" : "upstream-latency";
  const leftLabel = mode === "rate" ? "QPS" : "客户端均耗";
  const rightLabel = mode === "rate" ? "RPM" : "上游均耗";
  const leftSub = mode === "rate" ? "请求/秒 · 左轴" : "ms · 共享轴";
  const rightSub = mode === "rate" ? "请求/分钟 · 右轴" : "ms · 共享轴";

  return (
    <div
      className="metrics-chart"
      role="group"
      tabIndex={0}
      onKeyDown={selectFromKeyboard}
      onFocus={() => { setSelectedAt((value) => value ?? timeline.at(-1)); setShowTooltip(true); }}
      onBlur={() => { setFollowLatest(true); setShowTooltip(false); }}
      onPointerLeave={(event) => {
        if (document.activeElement !== event.currentTarget) { setFollowLatest(true); setShowTooltip(false); }
      }}
      aria-label={selected === undefined ? "最近十分钟没有趋势样本" : selectedLabel(mode, selected, leftSelected, rightSelected, timeZone)}
    >
      <div className="metrics-chart-heading">
        <div className="metrics-chart-title">
          <h3>{mode === "rate" ? "请求趋势" : "响应延迟"}</h3>
          <Segmented
            size="small"
            value={mode}
            options={[
              { label: "请求速率", value: "rate" },
              { label: "响应延迟", value: "latency" },
            ]}
            onChange={(value) => {
              setMode(value as ChartMode);
              setShowLeft(true);
              setShowRight(true);
              setFollowLatest(true);
            }}
          />
          {isLatency ? (
            <Segmented
              size="small"
              aria-label="延迟纵轴刻度"
              value={latencyScale}
              options={[
                { label: "对数", value: "log" },
                { label: "线性", value: "linear" },
              ]}
              onChange={(value) => setLatencyScale(value as LatencyScale)}
            />
          ) : null}
          <span className="metrics-chart-range"><Clock3 size={13} aria-hidden="true" />{formatTime(startAt)} – {formatTime(endAt)} {timeZoneLabel(timeZone, endAt)}</span>
        </div>
        <div className="metrics-chart-legends">
          <button
            type="button"
            className={`metrics-chart-legend metrics-chart-legend-btn metrics-chart-legend-${leftToneClass}${showLeft ? " active" : " muted is-hidden"}`}
            aria-pressed={showLeft}
            onClick={() => { if (!showLeft || showRight) setShowLeft((v) => !v); }}
          >
            <i className={leftToneClass} /><strong>{leftLabel}</strong><span>{leftSub}</span>
          </button>
          <button
            type="button"
            className={`metrics-chart-legend metrics-chart-legend-btn metrics-chart-legend-${rightToneClass}${showRight ? " active" : " muted is-hidden"}`}
            aria-pressed={showRight}
            onClick={() => { if (!showRight || showLeft) setShowRight((v) => !v); }}
          >
            <i className={rightToneClass} /><strong>{rightLabel}</strong><span>{rightSub}</span>
          </button>
        </div>
      </div>
      <div className={`metrics-chart-plot${isLatency ? " metrics-chart-plot-latency" : ""}`} ref={plotRef}>
        <svg viewBox={`0 0 ${width} ${svgHeight}`} role="img" aria-labelledby="metrics-chart-title metrics-chart-description" onPointerMove={selectFromPointer} onPointerDown={selectFromPointer}>
          <title id="metrics-chart-title">{mode === "rate" ? "QPS 与 RPM 请求趋势" : "客户端与上游响应延迟趋势"}</title>
          <desc id="metrics-chart-description">
            {mode === "rate"
              ? `最近十分钟 ${timeZone} 时间轴，逐秒一个采样点；左轴 QPS 为每秒请求量，右轴 RPM 为过去 60 秒的请求数，均为线性刻度，刻度值取整数（两轴都是请求计数）；缺口处不连接，快照自带窗口起点前的 60 秒前瞻样本，因此最左一分钟同样绘制 RPM，只有服务启动不足 660 秒时才按不可用处理。方向键按秒选择采样点，Home 和 End 跳转首尾。`
              : `最近十分钟 ${timeZone} 时间轴，每点为过去 60 秒滚动加权平均响应耗时（ms），客户端均耗与上游均耗共享单一纵轴（当前为${latencyScale === "log" ? "对数" : "线性"}刻度），底部微条展示每 5 秒请求活跃度；连续 60 秒无样本时保持断开不补零。`}
          </desc>
          {isLatency ? (
            <defs>
              <linearGradient id="metrics-grad-client-latency" x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor="var(--fx-teal)" stopOpacity="0.16" />
                <stop offset="100%" stopColor="var(--fx-teal)" stopOpacity="0.01" />
              </linearGradient>
              <linearGradient id="metrics-grad-upstream-latency" x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor="var(--fx-amber)" stopOpacity="0.14" />
                <stop offset="100%" stopColor="var(--fx-amber)" stopOpacity="0.01" />
              </linearGradient>
            </defs>
          ) : null}
          {isLatency && sharedLatencyScale ? (
            sharedLatencyScale.ticks.map((tickVal) => {
              const y = sharedLatencyScale.yOf(tickVal);
              return (
                <g key={tickVal}>
                  <line
                    className={tickVal === 0 ? "metrics-chart-baseline" : "metrics-chart-grid"}
                    x1={leftPad}
                    x2={width - rightPad}
                    y1={y}
                    y2={y}
                  />
                  <text className="metrics-chart-axis metrics-chart-axis-latency" x={leftPad - 10} y={y + 4} textAnchor="end">
                    {formatLatencyAxis(tickVal)}
                  </text>
                </g>
              );
            })
          ) : (
            <>
              {[0, 1, 2, 3, 4].map((step) => {
                const y = TOP + plotHeight * step / 4;
                return <line key={step} className="metrics-chart-grid" x1={leftPad} x2={width - rightPad} y1={y} y2={y} />;
              })}
              {[0, 1, 2, 3, 4].map((step) => {
                const y = TOP + plotHeight * step / 4 + 4;
                const leftVal = leftRateMax * (4 - step) / 4;
                const rightVal = rightRateMax * (4 - step) / 4;
                return (
                  <g key={step}>
                    {showLeft ? (
                      <text className={`metrics-chart-axis metrics-chart-axis-${leftToneClass}`} x={leftPad - 10} y={y} textAnchor="end">
                        {formatAxis(leftVal)}
                      </text>
                    ) : null}
                    {showRight ? (
                      <text className={`metrics-chart-axis metrics-chart-axis-${rightToneClass}`} x={width - rightPad + 10} y={y}>
                        {formatAxis(rightVal)}
                      </text>
                    ) : null}
                  </g>
                );
              })}
            </>
          )}
          {isLatency ? (
            <>
              {rightSegments.map((segment, index) => (
                <g key={`right-${index}`}>
                  {segment.area ? <path className="metrics-chart-upstream-latency-area" d={segment.area} /> : null}
                  <path className={`metrics-chart-${rightToneClass}-line`} d={segment.line} />
                </g>
              ))}
              {leftSegments.map((segment, index) => (
                <g key={`left-${index}`}>
                  {segment.area ? <path className="metrics-chart-client-latency-area" d={segment.area} /> : null}
                  <path className={`metrics-chart-${leftToneClass}-line`} d={segment.line} />
                </g>
              ))}
              <g className="metrics-chart-activity" aria-hidden="true">
                <line
                  className="metrics-chart-baseline"
                  x1={leftPad}
                  x2={width - rightPad}
                  y1={activityTop + ACTIVITY_HEIGHT}
                  y2={activityTop + ACTIVITY_HEIGHT}
                />
                <text className="metrics-chart-axis metrics-chart-axis-activity" x={leftPad - 10} y={activityTop + ACTIVITY_HEIGHT - 6} textAnchor="end">
                  活跃度
                </text>
                {activityBuckets.map((bucket) => {
                  const barWidth = Math.max(2, (plotWidth / Math.max(1, activityBuckets.length)) * 0.64);
                  const barHeight = bucket.count > 0
                    ? Math.max(3, (bucket.count / maxActivityCount) * (ACTIVITY_HEIGHT - 4))
                    : 1.5;
                  const x = xPosition(bucket.at_ms, startAt, endAt, leftPad, rightPad, width) - barWidth / 2;
                  return (
                    <rect
                      key={bucket.at_ms}
                      className={bucket.count > 0 ? "metrics-chart-activity-bar is-active" : "metrics-chart-activity-bar"}
                      x={x.toFixed(1)}
                      y={(activityTop + ACTIVITY_HEIGHT - barHeight).toFixed(1)}
                      width={barWidth.toFixed(1)}
                      height={barHeight.toFixed(1)}
                      rx={1.5}
                    />
                  );
                })}
              </g>
            </>
          ) : (
            <>
              {leftSegments.map((segment, index) => (
                <path key={`left-${index}`} className={`metrics-chart-${leftToneClass}-line`} d={segment.line} />
              ))}
              {rightSegments.map((segment, index) => (
                <path key={`right-${index}`} className={`metrics-chart-${rightToneClass}-line`} d={segment.line} />
              ))}
            </>
          )}
          {selected !== undefined && showTooltip ? <line className="metrics-chart-cursor" x1={selectedX} x2={selectedX} y1={TOP} y2={TOP + plotHeight} /> : null}
          {showTooltip ? [
            { sample: leftSelected, yOf: leftYOf, name: leftToneClass, visible: showLeft },
            { sample: rightSelected, yOf: rightYOf, name: rightToneClass, visible: showRight },
          ]
            .filter(({ visible }) => visible)
            .map(({ sample, yOf, name }) => sample?.value.state === "available" ? (
              <circle key={name} className={`metrics-chart-point metrics-chart-point-${name}`} cx={xPosition(sample.at_ms, startAt, endAt, leftPad, rightPad, width)} cy={yOf(sample.value.value)} r={4} />
            ) : null) : null}
          {ticks.map((at) => (
            <text key={at} className="metrics-chart-axis" x={xPosition(at, startAt, endAt, leftPad, rightPad, width)} y={svgHeight - 10} textAnchor={at === startAt ? "start" : at === endAt ? "end" : "middle"}>{formatTime(at).slice(0, 5)}</text>
          ))}
        </svg>
        {showTooltip && selected !== undefined ? (
          <div className="metrics-chart-tooltip" style={{ left: Math.max(100, Math.min(width - 100, selectedX)) }}>
            <strong>{formatTime(selected)} {timeZoneLabel(timeZone, selected)}</strong>
            {isLatency ? <em className="metrics-chart-tooltip-sub">过去 60 秒滚动均值</em> : null}
            {showLeft ? <span><i className={leftToneClass} /><span>{leftLabel}</span><b>{formatModeSample(mode, leftSelected, "left")}</b></span> : null}
            {showRight ? <span><i className={rightToneClass} /><span>{rightLabel}</span><b>{formatModeSample(mode, rightSelected, "right")}</b></span> : null}
          </div>
        ) : null}
        {!hasValues ? <div className="metrics-chart-empty">{timeline.length === 0 ? "最近十分钟暂无趋势样本" : "趋势样本暂不可用，等待有效采样"}</div> : null}
      </div>
    </div>
  );
}

/**
 * 单格刻度的候选倍率，按乘数从小到大排列。
 * 两轴都是请求计数，非整数倍率（如 1.2、2.5）在小量级会被整数过滤掉，只在 10 倍量级起参与：
 * 120/125 用来补上 100→150 这段 50% 的跨度，否则 RPM 峰值 460 一类取值会把轴顶到 600。
 */
const AXIS_STEP_MULTIPLIERS = [1, 1.2, 1.25, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10];

/** 两轴共用五条水平网格线（四格），轴上限因此恒为单格刻度的四倍，两侧刻度保持整数并彼此对齐。 */
const AXIS_INTERVALS = 4;

function visiblePeak(samples: RateSample[], startAt: number, endAt: number): number {
  return Math.max(0, ...samples.flatMap(({ value, at_ms }) => value.state === "available" && at_ms >= startAt && at_ms <= endAt ? [value.value] : []));
}

/** 轴上限：单格刻度取不小于峰值四分之一的易读整数值，不额外留余量，避免曲线被压在下半区。 */
function axisMaximum(samples: RateSample[], startAt: number, endAt: number): number {
  const peak = visiblePeak(samples, startAt, endAt);
  // 没有可用样本时同样给出最小整数轴 0–4：回退到 0–1 会显示 0.25/0.5/0.75 这类不存在于计数序列的小数刻度。
  return integerStep(Math.max(1, Math.ceil(peak)) / AXIS_INTERVALS) * AXIS_INTERVALS;
}

/** 延迟线性轴上限（毫秒）：支持亚毫秒和十毫秒级平滑刻度，避免全 0 或过密小数。 */
function latencyCeilingFromPeak(peak: number): number {
  const rawStep = Math.max(0.25, peak / AXIS_INTERVALS);
  const magnitude = 10 ** Math.floor(Math.log10(rawStep));
  const step = AXIS_STEP_MULTIPLIERS.map((m) => m * magnitude).find((c) => c >= rawStep) ?? 10 * magnitude;
  return step * AXIS_INTERVALS;
}

/** 构造共享延迟纵轴映射：对数模式采用 Symlog `ln(1 + v / k)`，0 落在底线，同时展开常态低延迟与长尾尖刺。 */
function buildLatencyYScale(peak: number, scale: LatencyScale, top: number, plotHeight: number): LatencyYScale {
  if (scale === "linear") {
    const ceiling = latencyCeilingFromPeak(peak);
    const ticks = [0, 1, 2, 3, 4].map((step) => ceiling * step / AXIS_INTERVALS);
    return {
      ceiling,
      ticks,
      yOf: (value: number) => top + plotHeight - (Math.max(0, Math.min(ceiling, value)) / ceiling) * plotHeight,
    };
  }

  let ceiling: number;
  let k: number;
  let ticks: number[];
  if (peak <= 20) {
    ceiling = 20;
    k = 2;
    ticks = [0, 2, 5, 10, 20];
  } else if (peak <= 120) {
    ceiling = 120;
    k = 8;
    ticks = [0, 5, 20, 50, 120];
  } else if (peak <= 400) {
    ceiling = 400;
    k = 12;
    ticks = [0, 10, 40, 150, 400];
  } else if (peak <= 1_000) {
    ceiling = 1_000;
    k = 15;
    ticks = [0, 10, 50, 250, 1_000];
  } else {
    ceiling = latencyCeilingFromPeak(peak);
    k = Math.max(20, ceiling / 60);
    ticks = [...new Set([
      0,
      Math.max(10, Math.round(ceiling * 0.02 / 10) * 10),
      Math.round(ceiling * 0.1 / 10) * 10,
      Math.round(ceiling * 0.35 / 50) * 50,
      ceiling,
    ])];
  }
  const denom = Math.log1p(ceiling / k);
  return {
    ceiling,
    ticks,
    yOf: (value: number) => {
      const clamped = Math.max(0, Math.min(ceiling, value));
      const ratio = Math.log1p(clamped / k) / denom;
      return top + plotHeight - ratio * plotHeight;
    },
  };
}

/** 按 5 秒桶聚合窗口内的逐秒请求数，供延迟模式底部活跃度微条渲染。 */
function buildActivityBuckets(samples: RateSample[], startAt: number, endAt: number): ActivityBucket[] {
  const span = Math.max(ACTIVITY_BUCKET_MS, endAt - startAt);
  const bucketCount = Math.max(1, Math.ceil(span / ACTIVITY_BUCKET_MS));
  const counts = new Array<number>(bucketCount).fill(0);
  for (const sample of samples) {
    if (sample.value.state !== "available" || sample.at_ms < startAt || sample.at_ms > endAt) continue;
    const index = Math.min(bucketCount - 1, Math.floor((sample.at_ms - startAt) / ACTIVITY_BUCKET_MS));
    counts[index] = (counts[index] ?? 0) + sample.value.value;
  }
  return counts.map((count, index) => ({
    at_ms: startAt + index * ACTIVITY_BUCKET_MS + ACTIVITY_BUCKET_MS / 2,
    count,
  }));
}

/** 取不小于 value 的最小易读整数刻度：21.5 → 25、3.2 → 4、0.25 → 1。 */
function integerStep(value: number): number {
  const magnitude = 10 ** Math.floor(Math.log10(value));
  return AXIS_STEP_MULTIPLIERS.map((multiplier) => multiplier * magnitude).find((candidate) => Number.isInteger(candidate) && candidate >= value) ?? 10 * magnitude;
}

/** 刻度标签按分钟给出，窄屏逐级放宽到 2/5 分钟；始终保留窗口首尾两个边界标签。 */
function axisTicks(startAt: number, endAt: number, width: number): number[] {
  const step = width < 480 ? 300_000 : width < 720 ? 120_000 : 60_000;
  const ticks: number[] = [];
  for (let at = startAt; at < endAt; at += step) ticks.push(at);
  ticks.push(endAt);
  return ticks;
}

/** 不跨不可用区间或缺失秒连接；孤立样本用零长度线段配合圆端帽保留可见点，延迟模式为多点连续段生成闭合面积路径。 */
function seriesSegments(
  samples: RateSample[],
  startAt: number,
  endAt: number,
  yOf: (value: number) => number,
  leftPad: number,
  rightPad: number,
  width: number,
  baselineY: number,
  withArea: boolean,
): SeriesSegment[] {
  const segments: SeriesSegment[] = [];
  let coords: Array<{ x: string; y: string }> = [];
  let previousAt: number | undefined;
  const flush = () => {
    if (coords.length === 0) return;
    const points = coords.map((point) => `${point.x} ${point.y}`);
    const line = `M ${points.join(" L ")}${points.length === 1 ? ` L ${points[0]}` : ""}`;
    const area = withArea && coords.length >= 2
      ? `${line} L ${coords.at(-1)!.x} ${baselineY.toFixed(2)} L ${coords[0]!.x} ${baselineY.toFixed(2)} Z`
      : undefined;
    segments.push({ line, area });
    coords = [];
  };

  for (const sample of samples) {
    if (sample.value.state !== "available" || sample.at_ms < startAt || sample.at_ms > endAt) {
      flush();
      previousAt = undefined;
      continue;
    }
    // 相邻可用样本间距超过 1.5 秒说明中间缺秒（例如跨后端实例的秒点网格），按缺口断开而不插值。
    if (coords.length > 0 && previousAt !== undefined && sample.at_ms - previousAt > SAMPLE_GAP_MS) {
      flush();
    }
    const x = xPosition(sample.at_ms, startAt, endAt, leftPad, rightPad, width);
    const y = yOf(sample.value.value);
    coords.push({ x: x.toFixed(2), y: y.toFixed(2) });
    previousAt = sample.at_ms;
  }
  flush();
  return segments;
}

function xPosition(at: number, startAt: number, endAt: number, leftPad: number, rightPad: number, width: number): number {
  return leftPad + Math.max(0, Math.min(1, (at - startAt) / Math.max(1, endAt - startAt))) * (width - leftPad - rightPad);
}

function nearestTime(values: number[], target: number): number {
  return values.reduce((best, value) => Math.abs(value - target) < Math.abs(best - target) ? value : best);
}

function nearestSample(samples: RateSample[], at: number | undefined, startAt: number, endAt: number): RateSample | undefined {
  const visible = samples.filter((sample) => sample.at_ms >= startAt && sample.at_ms <= endAt);
  if (at === undefined || visible.length === 0) return undefined;
  return visible.reduce((best, value) => Math.abs(value.at_ms - at) < Math.abs(best.at_ms - at) ? value : best);
}

function formatSample(sample: RateSample | undefined): string {
  if (!sample || sample.value.state !== "available") return "暂不可用";
  return new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 2 }).format(sample.value.value);
}

function formatModeSample(mode: ChartMode, sample: RateSample | undefined, side: "left" | "right"): string {
  if (!sample) return "暂不可用";
  if (sample.value.state !== "available") {
    if (mode === "latency") {
      if (sample.value.reason === "no_samples") return side === "left" ? "无请求" : "无回源";
      if (sample.value.reason === "warmup") return "暖机中";
    }
    return "暂不可用";
  }
  const formatted = new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 2 }).format(sample.value.value);
  return mode === "latency" ? `${formatted} ms` : formatted;
}

function formatAxis(value: number): string {
  return new Intl.NumberFormat("zh-CN", { maximumSignificantDigits: 3, notation: value >= 10_000 ? "compact" : "standard" }).format(value);
}

function formatLatencyAxis(value: number): string {
  if (value === 0) return "0";
  return `${new Intl.NumberFormat("zh-CN", { maximumFractionDigits: value < 10 ? 1 : 0 }).format(value)}ms`;
}

function selectedLabel(mode: ChartMode, at: number, left: RateSample | undefined, right: RateSample | undefined, timeZone: string): string {
  const prefix = `${formatTimeParts(at, timeZone).time} ${timeZoneLabel(timeZone, at)}`;
  if (mode === "rate") {
    return `${prefix}，QPS ${formatSample(left)}，RPM ${formatSample(right)}`;
  }
  return `${prefix}，客户端均耗 ${formatModeSample("latency", left, "left")}，上游均耗 ${formatModeSample("latency", right, "right")}`;
}
