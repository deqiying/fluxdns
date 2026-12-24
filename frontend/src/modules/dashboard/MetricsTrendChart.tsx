import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { Clock3 } from "lucide-react";
import type { ServiceMetrics } from "./api";
import { TREND_WINDOW_MS, type RateSample, type RateTrend } from "./rateTrend";
import { useServerTimeZone } from "@/shared/time/TimeZoneContext";
import { formatTimeParts, timeZoneLabel } from "@/shared/time/time-zone";

const HEIGHT = 252;
const LEFT = 42;
const RIGHT = 48;
const TOP = 18;
const BOTTOM = 34;
const PLOT_HEIGHT = HEIGHT - TOP - BOTTOM;
/** 逐秒序列允许的最大相邻采样间隔，更宽的间隔按缺口处理。 */
const SAMPLE_GAP_MS = 1_500;

/** 双折线共享逐秒时间轴、各用独立的整数计数线性刻度；RPM 由页面推导的过去 60 秒请求数给出，缺口不插值，键盘和指针共用选点状态。 */
export function MetricsTrendChart({ metrics, rateTrend }: { metrics: ServiceMetrics; rateTrend: RateTrend }) {
  const { timeZone } = useServerTimeZone();
  const formatTime = (at: number) => formatTimeParts(at, timeZone).time;
  const plotRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(1000);
  const plotWidth = width - LEFT - RIGHT;
  const startAt = metrics.sampled_at_ms - TREND_WINDOW_MS;
  const endAt = metrics.sampled_at_ms;
  const timeline = useMemo(
    () => [...new Set([...rateTrend.qps, ...rateTrend.rpm].map(({ at_ms }) => at_ms))]
      .filter((at) => at >= startAt && at <= endAt).sort((a, b) => a - b),
    [rateTrend.qps, rateTrend.rpm, startAt, endAt],
  );
  const [selectedAt, setSelectedAt] = useState<number | undefined>(() => timeline.at(-1));
  const [followLatest, setFollowLatest] = useState(true);
  const [showTooltip, setShowTooltip] = useState(false);
  const [showQps, setShowQps] = useState(true);
  const [showRpm, setShowRpm] = useState(true);
  const qpsMax = axisMaximum(rateTrend.qps, startAt, endAt);
  const rpmMax = axisMaximum(rateTrend.rpm, startAt, endAt);
  const selected = timeline.length === 0 ? undefined : followLatest || selectedAt === undefined ? timeline.at(-1) : nearestTime(timeline, selectedAt);
  const selectedX = selected === undefined ? 0 : xPosition(selected, startAt, endAt, width);
  const qpsSelected = nearestSample(rateTrend.qps, selected, startAt, endAt);
  const rpmSelected = nearestSample(rateTrend.rpm, selected, startAt, endAt);
  const hasValues = [...rateTrend.qps, ...rateTrend.rpm].some((sample) => sample.at_ms >= startAt && sample.at_ms <= endAt && sample.value.state === "available");
  const ticks = axisTicks(startAt, endAt, width);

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
    const plotX = Math.max(0, Math.min(plotWidth, (event.clientX - bounds.left) / bounds.width * width - LEFT));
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
      aria-label={selected === undefined ? "最近十分钟没有趋势样本" : selectedLabel(selected, qpsSelected, rpmSelected, timeZone)}
    >
      <div className="metrics-chart-heading">
        <div className="metrics-chart-title">
          <h3>请求趋势</h3>
          <span className="metrics-chart-range"><Clock3 size={13} aria-hidden="true" />{formatTime(startAt)} – {formatTime(endAt)} {timeZoneLabel(timeZone, endAt)}</span>
        </div>
        <div className="metrics-chart-legends">
          <button
            type="button"
            className={`metrics-chart-legend metrics-chart-legend-btn${showQps ? " active" : " muted"}`}
            aria-pressed={showQps}
            onClick={() => { if (!showQps || showRpm) setShowQps((v) => !v); }}
          >
            <i className="qps" /><strong>QPS</strong><span>请求/秒 · 左轴</span>
          </button>
          <button
            type="button"
            className={`metrics-chart-legend metrics-chart-legend-btn${showRpm ? " active" : " muted"}`}
            aria-pressed={showRpm}
            onClick={() => { if (!showRpm || showQps) setShowRpm((v) => !v); }}
          >
            <i className="rpm" /><strong>RPM</strong><span>请求/分钟 · 右轴</span>
          </button>
        </div>
      </div>
      <div className="metrics-chart-plot" ref={plotRef}>
        <svg viewBox={`0 0 ${width} ${HEIGHT}`} role="img" aria-labelledby="metrics-chart-title metrics-chart-description" onPointerMove={selectFromPointer} onPointerDown={selectFromPointer}>
          <title id="metrics-chart-title">QPS 与 RPM 请求趋势</title>
          <desc id="metrics-chart-description">最近十分钟 {timeZone} 时间轴，逐秒一个采样点；左轴 QPS 为每秒请求量，右轴 RPM 为过去 60 秒的请求数，均为线性刻度，刻度值取整数（两轴都是请求计数）；缺口处不连接，快照自带窗口起点前的 60 秒前瞻样本，因此最左一分钟同样绘制 RPM，只有服务启动不足 660 秒时才按不可用处理。方向键按秒选择采样点，Home 和 End 跳转首尾。</desc>
          {[0, 1, 2, 3, 4].map((step) => {
            const y = TOP + PLOT_HEIGHT * step / 4;
            return <line key={step} className="metrics-chart-grid" x1={LEFT} x2={width - RIGHT} y1={y} y2={y} />;
          })}
          {[0, 1, 2, 3, 4].map((step) => {
            const y = TOP + PLOT_HEIGHT * step / 4 + 4;
            return (
              <g key={step}>
                {showQps ? <text className="metrics-chart-axis metrics-chart-axis-qps" x={LEFT - 10} y={y} textAnchor="end">{formatAxis(qpsMax * (4 - step) / 4)}</text> : null}
                {showRpm ? <text className="metrics-chart-axis metrics-chart-axis-rpm" x={width - RIGHT + 10} y={y}>{formatAxis(rpmMax * (4 - step) / 4)}</text> : null}
              </g>
            );
          })}
          {showQps ? seriesPaths(rateTrend.qps, startAt, endAt, qpsMax, width).map((path, index) => (
            <path key={`qps-${index}`} className="metrics-chart-qps-line" d={path} />
          )) : null}
          {showRpm ? seriesPaths(rateTrend.rpm, startAt, endAt, rpmMax, width).map((path, index) => (
            <path key={`rpm-${index}`} className="metrics-chart-rpm-line" d={path} />
          )) : null}
          {selected !== undefined && showTooltip ? <line className="metrics-chart-cursor" x1={selectedX} x2={selectedX} y1={TOP} y2={TOP + PLOT_HEIGHT} /> : null}
          {showTooltip ? [{ sample: qpsSelected, maximum: qpsMax, name: "qps", visible: showQps }, { sample: rpmSelected, maximum: rpmMax, name: "rpm", visible: showRpm }]
            .filter(({ visible }) => visible)
            .map(({ sample, maximum, name }) => sample?.value.state === "available" ? (
              <circle key={name} className={`metrics-chart-point metrics-chart-point-${name}`} cx={xPosition(sample.at_ms, startAt, endAt, width)} cy={TOP + PLOT_HEIGHT - sample.value.value / maximum * PLOT_HEIGHT} r={4} />
            ) : null) : null}
          {ticks.map((at) => (
            <text key={at} className="metrics-chart-axis" x={xPosition(at, startAt, endAt, width)} y={HEIGHT - 10} textAnchor={at === startAt ? "start" : at === endAt ? "end" : "middle"}>{formatTime(at).slice(0, 5)}</text>
          ))}
        </svg>
        {showTooltip && selected !== undefined ? (
          <div className="metrics-chart-tooltip" style={{ left: Math.max(100, Math.min(width - 100, selectedX)) }}>
            <strong>{formatTime(selected)} {timeZoneLabel(timeZone, selected)}</strong>
            {showQps ? <span><i className="qps" /><span>QPS</span><b>{formatSample(qpsSelected)}</b></span> : null}
            {showRpm ? <span><i className="rpm" /><span>RPM</span><b>{formatSample(rpmSelected)}</b></span> : null}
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

/** 轴上限：单格刻度取不小于峰值四分之一的易读整数值，不额外留余量，避免曲线被压在下半区。 */
function axisMaximum(samples: RateSample[], startAt: number, endAt: number): number {
  const peak = Math.max(0, ...samples.flatMap(({ value, at_ms }) => value.state === "available" && at_ms >= startAt && at_ms <= endAt ? [value.value] : []));
  // 没有可用样本时同样给出最小整数轴 0–4：回退到 0–1 会显示 0.25/0.5/0.75 这类不存在于计数序列的小数刻度。
  return integerStep(Math.max(1, Math.ceil(peak)) / AXIS_INTERVALS) * AXIS_INTERVALS;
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

/** 不跨不可用区间或缺失秒连接；孤立样本用零长度线段配合圆端帽保留可见点。 */
function seriesPaths(samples: RateSample[], startAt: number, endAt: number, maximum: number, width: number): string[] {
  const paths: string[] = [];
  let points: string[] = [];
  let previousAt: number | undefined;
  for (const sample of samples) {
    if (sample.value.state !== "available" || sample.at_ms < startAt || sample.at_ms > endAt) {
      if (points.length > 0) paths.push(samplePath(points));
      points = [];
      previousAt = undefined;
      continue;
    }
    // 相邻可用样本间距超过 1.5 秒说明中间缺秒（例如跨后端实例的秒点网格），按缺口断开而不插值。
    if (points.length > 0 && previousAt !== undefined && sample.at_ms - previousAt > SAMPLE_GAP_MS) {
      paths.push(samplePath(points));
      points = [];
    }
    const x = xPosition(sample.at_ms, startAt, endAt, width);
    const y = TOP + PLOT_HEIGHT - sample.value.value / maximum * PLOT_HEIGHT;
    points.push(`${x.toFixed(2)} ${y.toFixed(2)}`);
    previousAt = sample.at_ms;
  }
  if (points.length > 0) paths.push(samplePath(points));
  return paths;
}

function samplePath(points: string[]): string {
  return `M ${points.join(" L ")}${points.length === 1 ? ` L ${points[0]}` : ""}`;
}

function xPosition(at: number, startAt: number, endAt: number, width: number): number {
  return LEFT + Math.max(0, Math.min(1, (at - startAt) / Math.max(1, endAt - startAt))) * (width - LEFT - RIGHT);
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

function formatAxis(value: number): string {
  return new Intl.NumberFormat("zh-CN", { maximumSignificantDigits: 3, notation: value >= 10_000 ? "compact" : "standard" }).format(value);
}

function selectedLabel(at: number, qps: RateSample | undefined, rpm: RateSample | undefined, timeZone: string): string {
  return `${formatTimeParts(at, timeZone).time} ${timeZoneLabel(timeZone, at)}，QPS ${formatSample(qps)}，RPM ${formatSample(rpm)}`;
}
