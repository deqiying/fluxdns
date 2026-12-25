import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { serviceMetricsFixture } from "@/mocks/fixtures";
import type { ServiceMetrics } from "./api";
import { MetricsTrendChart } from "./MetricsTrendChart";
import { RPM_WINDOW_SECONDS, TREND_WINDOW_MS, rollingRpm, type RateSample, type RateTrend } from "./rateTrend";
import { TimeZoneContext } from "@/shared/time/TimeZoneContext";

const sampledAt = Date.parse("2026-09-22T13:16:15Z");
const startAt = sampledAt - TREND_WINDOW_MS;
const WIDTH = 1000;
const GAP_INDEX = 300;

const metrics: ServiceMetrics = { ...serviceMetricsFixture, sampled_at_ms: sampledAt };

/** 逐秒 QPS 覆盖整个窗口，缺口秒返回不可用，用于验证不插值与 RPM 窗口完整性。 */
function qpsSeries(gapIndex: number | undefined, extra: RateSample[] = []): RateSample[] {
  const series = Array.from({ length: 600 }, (_, index): RateSample => ({
    at_ms: startAt + index * 1_000,
    value: index === gapIndex
      ? { state: "unavailable", reason: "observation_gap", observed_seconds: null }
      : { state: "available", value: 2 },
  }));
  return [...extra, ...series].sort((left, right) => left.at_ms - right.at_ms);
}

function rateTrend(gapIndex: number | undefined = GAP_INDEX, extra: RateSample[] = []): RateTrend {
  const qps = qpsSeries(gapIndex, extra);
  return { qps, rpm: rollingRpm(qps, startAt, sampledAt) };
}

/** 折线顶点数，等于该段上的逐秒采样点数量。 */
function vertices(path: Element): number {
  return (path.getAttribute("d") ?? "").split(" L ").length;
}

/** 横轴时间标签；左右轴的数值标签带专属类名，需要排除。 */
function tickLabels(container: HTMLElement): (string | null)[] {
  return [...container.querySelectorAll("text.metrics-chart-axis:not(.metrics-chart-axis-qps):not(.metrics-chart-axis-rpm)")]
    .map((node) => node.textContent);
}

describe("MetricsTrendChart", () => {
  it("服务端时区统一作用于轴、范围、提示框与无障碍标签", () => {
    const { container } = render(<TimeZoneContext.Provider value={{ timeZone: "Asia/Shanghai", fallbackReason: null }}><MetricsTrendChart metrics={metrics} rateTrend={rateTrend()} /></TimeZoneContext.Provider>);
    expect(tickLabels(container)[0]).toBe("21:06");
    expect(tickLabels(container).at(-1)).toBe("21:16");
    const chart = screen.getByRole("group");
    expect(chart).toHaveAttribute("aria-label", "21:16:14 Asia/Shanghai (UTC+08:00)，QPS 2，RPM 120");
    expect(container.querySelector(".metrics-chart-range")).toHaveTextContent("21:06:15 – 21:16:15 Asia/Shanghai (UTC+08:00)");
    fireEvent.focus(chart);
    expect(container.querySelector(".metrics-chart-tooltip")).toHaveTextContent("21:16:14 Asia/Shanghai (UTC+08:00)");
    expect(container.querySelector("desc")).toHaveTextContent("Asia/Shanghai 时间轴");
  });

  it("QPS 每秒一个点，RPM 为过去 60 秒请求数并在缺口处断开", () => {
    const { container } = render(<MetricsTrendChart metrics={metrics} rateTrend={rateTrend()} />);
    expect(screen.getByRole("img", { name: /QPS 与 RPM 请求趋势/ })).toBeInTheDocument();
    expect(screen.getByText("请求/秒 · 左轴")).toBeInTheDocument();
    expect(screen.getByText("请求/分钟 · 右轴")).toBeInTheDocument();
    expect(screen.getByRole("group")).toHaveAttribute("aria-label", "13:16:14 UTC，QPS 2，RPM 120");
    // 缺口秒不参与连线：QPS 分成 300 与 299 个逐秒点。
    expect([...container.querySelectorAll(".metrics-chart-qps-line")].map(vertices)).toEqual([300, 299]);
    // 前 9 秒暖机不连线，满 10 秒后推算 RPM；中间缺口会让其后 60 秒窗口不完整，分成 291 与 240 个逐秒点。
    expect([...container.querySelectorAll(".metrics-chart-rpm-line")].map(vertices)).toEqual([291, 240]);
    expect(container.querySelector(".metrics-chart-qps-area")).toBeNull();
  });

  it("时间轴刻度标签按分钟给出，首尾对齐窗口边界", () => {
    const { container } = render(<MetricsTrendChart metrics={metrics} rateTrend={rateTrend()} />);
    const labels = tickLabels(container);
    expect(labels).toHaveLength(11);
    expect(labels[0]).toBe("13:06");
    expect(labels.at(-1)).toBe("13:16");
  });

  it("相邻可用样本间隔过大时按缺口断开，不跨秒点网格连线", () => {
    const qps: RateSample[] = [
      { at_ms: startAt, value: { state: "available", value: 2 } },
      { at_ms: startAt + 1_000, value: { state: "available", value: 2 } },
      { at_ms: startAt + 2_000, value: { state: "available", value: 2 } },
      { at_ms: startAt + 30_347, value: { state: "available", value: 2 } },
      { at_ms: startAt + 31_347, value: { state: "available", value: 2 } },
    ];
    const { container } = render(
      <MetricsTrendChart metrics={metrics} rateTrend={{ qps, rpm: rollingRpm(qps, startAt, sampledAt) }} />,
    );
    expect([...container.querySelectorAll(".metrics-chart-qps-line")].map(vertices)).toEqual([3, 2]);
  });

  it("键盘按秒选点，缺口秒不伪造零值", () => {
    const { container } = render(<MetricsTrendChart metrics={metrics} rateTrend={rateTrend()} />);
    const chart = screen.getByRole("group");
    // 该 fixture 未带窗口起点前的 60 秒前瞻样本（等价服务启动不足 660 秒），最左一分钟 RPM 不可用但不影响 QPS。
    fireEvent.keyDown(chart, { key: "Home" });
    expect(chart).toHaveAttribute("aria-label", "13:06:15 UTC，QPS 2，RPM 暂不可用");
    fireEvent.keyDown(chart, { key: "End" });
    expect(chart).toHaveAttribute("aria-label", "13:16:14 UTC，QPS 2，RPM 120");
    fireEvent.keyDown(chart, { key: "ArrowLeft" });
    expect(chart).toHaveAttribute("aria-label", "13:16:13 UTC，QPS 2，RPM 120");

    const svg = screen.getByRole("img", { name: /QPS 与 RPM 请求趋势/ });
    vi.spyOn(svg, "getBoundingClientRect").mockReturnValue({ left: 0, width: WIDTH } as DOMRect);
    fireEvent.pointerDown(svg, { clientX: 42 + (300_000 / TREND_WINDOW_MS) * (WIDTH - 42 - 48) });
    expect(chart).toHaveAttribute("aria-label", "13:11:15 UTC，QPS 暂不可用，RPM 暂不可用");
    expect(container.querySelector(".metrics-chart-point-qps")).toBeNull();
    expect(container.querySelector(".metrics-chart-tooltip")).not.toBeNull();
    fireEvent.blur(chart);
    expect(container.querySelector(".metrics-chart-tooltip")).toBeNull();
  });

  it("窗口外的高值不影响当前刻度或可选样本", () => {
    const { container } = render(
      <MetricsTrendChart
        metrics={metrics}
        rateTrend={rateTrend(undefined, [
          { at_ms: startAt - 700_000, value: { state: "available", value: 99_999 } },
          { at_ms: sampledAt + 1_000, value: { state: "available", value: 99_999 } },
        ])}
      />,
    );
    // 窗口内峰值是 2，计数轴取整数刻度 0/1/2/3/4；窗口外的 99_999 不参与。
    expect(container.querySelector(".metrics-chart-axis-qps")).toHaveTextContent("4");
    fireEvent.keyDown(screen.getByRole("group"), { key: "Home" });
    expect(screen.getByRole("group")).toHaveAttribute("aria-label", "13:06:15 UTC，QPS 2，RPM 暂不可用");
  });

  it("计数轴按整数刻度贴近峰值，暖机不出现小数", () => {
    const rpmLabels = (container: HTMLElement) => [...container.querySelectorAll(".metrics-chart-axis-rpm")].map((node) => node.textContent);
    const rpmPeak = (value: number): RateTrend => ({ qps: [], rpm: [{ at_ms: sampledAt, value: { state: "available", value } }] });
    const { container, rerender } = render(<MetricsTrendChart metrics={metrics} rateTrend={rpmPeak(86)} />);
    // 峰值 86 只需 25 一格的 100；旧规则会跳到 40 一格、上限 160，曲线只占 54% 高度。
    expect(rpmLabels(container)).toEqual(["100", "75", "50", "25", "0"]);
    // 大值区补上 120/125 一格：峰值 460 从 600 收到 480，峰值 500 正好落在 500，都仍是整数刻度。
    rerender(<MetricsTrendChart metrics={metrics} rateTrend={rpmPeak(460)} />);
    expect(rpmLabels(container)).toEqual(["480", "360", "240", "120", "0"]);
    rerender(<MetricsTrendChart metrics={metrics} rateTrend={rpmPeak(500)} />);
    expect(rpmLabels(container)).toEqual(["500", "375", "250", "125", "0"]);
    rerender(<MetricsTrendChart metrics={metrics} rateTrend={rpmPeak(906)} />);
    expect(rpmLabels(container)).toEqual(["1,000", "750", "500", "250", "0"]);
    // RPM 是请求计数：暖机没有可用样本时轴仍是整数刻度 1/2/3/4，不出现 0.25/0.5/0.75。
    rerender(
      <MetricsTrendChart
        metrics={metrics}
        rateTrend={{ qps: [], rpm: [{ at_ms: sampledAt, value: { state: "unavailable", reason: "warmup", observed_seconds: 41 } }] }}
      />,
    );
    expect(rpmLabels(container)).toEqual(["4", "3", "2", "1", "0"]);
  });

  it("空趋势与全部不可用都有明确提示，不制造折线", () => {
    const { container, rerender } = render(<MetricsTrendChart metrics={metrics} rateTrend={{ qps: [], rpm: [] }} />);
    expect(screen.getByText("最近十分钟暂无趋势样本")).toBeInTheDocument();
    expect(container.querySelector(".metrics-chart-tooltip")).toBeNull();
    rerender(
      <MetricsTrendChart
        metrics={metrics}
        rateTrend={{
          qps: [{ at_ms: startAt + 1_000, value: { state: "unavailable", reason: "observation_gap", observed_seconds: null } }],
          rpm: [],
        }}
      />,
    );
    expect(screen.getByText("趋势样本暂不可用，等待有效采样")).toBeInTheDocument();
    expect(container.querySelectorAll(".metrics-chart-qps-line, .metrics-chart-rpm-line")).toHaveLength(0);
  });

  it("启动 10 秒暖机完成后给出归一化 RPM，单点孤立样本保留零长度线段", () => {
    const tenSeconds = qpsSeries(undefined).filter(({ at_ms }) => at_ms >= startAt + 590_000);
    const trend = { qps: tenSeconds, rpm: rollingRpm(tenSeconds, startAt, sampledAt) };
    expect(trend.rpm).toHaveLength(10);
    // 前 9 秒处于 10 秒暖机期，仅第 10 秒达到阈值并输出归一化 RPM。
    expect(trend.rpm.filter(({ value }) => value.state === "available")).toHaveLength(1);
    expect(trend.rpm.at(-1)?.value).toEqual({ state: "available", value: 120 });
    expect(trend.rpm.at(-2)?.value.state).toBe("unavailable");
    const { container } = render(<MetricsTrendChart metrics={metrics} rateTrend={trend} />);
    const rpmPaths = [...container.querySelectorAll(".metrics-chart-rpm-line")];
    expect(rpmPaths).toHaveLength(1);
    // 孤立样本用零长度线段保留可见点。
    expect(rpmPaths[0]?.getAttribute("d")).toMatch(/^M (.+) L \1$/);
  });

  it("容器变窄后指针仍按同一时间轴选择，tooltip 不越过右边界", () => {
    let resize!: ResizeObserverCallback;
    const original = globalThis.ResizeObserver;
    vi.stubGlobal("ResizeObserver", class {
      constructor(callback: ResizeObserverCallback) { resize = callback; }
      observe() {}
      disconnect() {}
    });
    try {
      const { container } = render(<MetricsTrendChart metrics={metrics} rateTrend={rateTrend()} />);
      act(() => resize([{ contentRect: { width: 300 } } as ResizeObserverEntry], {} as ResizeObserver));
      const chart = screen.getByRole("img", { name: /QPS 与 RPM 请求趋势/ });
      expect(chart).toHaveAttribute("viewBox", "0 0 300 252");
      // 窄屏刻度标签放宽到 5 分钟，避免文字重叠。
      expect(tickLabels(container)).toEqual(["13:06", "13:11", "13:16"]);
      vi.spyOn(chart, "getBoundingClientRect").mockReturnValue({ left: 0, width: 300 } as DOMRect);
      fireEvent.pointerDown(chart, { clientX: 42 + (300 - 42 - 48) / 2 });
      expect(screen.getByRole("group")).toHaveAttribute("aria-label", "13:11:15 UTC，QPS 暂不可用，RPM 暂不可用");
      fireEvent.pointerMove(chart, { clientX: 300 });
      expect(screen.getByRole("group")).toHaveAttribute("aria-label", "13:16:14 UTC，QPS 2，RPM 120");
      expect(container.querySelector(".metrics-chart-tooltip")).toHaveStyle({ left: "200px" });
    } finally {
      vi.stubGlobal("ResizeObserver", original);
    }
  });

  it("可切换到响应延迟模式查看 60s 滚动均耗、共享单轴刻度切换、活跃度微条与无样本语义", () => {
    const clientLatency: RateSample[] = [
      { at_ms: sampledAt - 3_000, value: { state: "unavailable", reason: "no_samples", observed_seconds: null } },
      { at_ms: sampledAt - 2_000, value: { state: "available", value: 1.5 } },
      { at_ms: sampledAt - 1_000, value: { state: "available", value: 2.5 } },
    ];
    const upstreamLatency: RateSample[] = [
      { at_ms: sampledAt - 3_000, value: { state: "unavailable", reason: "no_samples", observed_seconds: null } },
      { at_ms: sampledAt - 2_000, value: { state: "available", value: 20 } },
      { at_ms: sampledAt - 1_000, value: { state: "available", value: 32 } },
    ];
    const { container } = render(
      <MetricsTrendChart
        metrics={{
          ...metrics,
          client_latency_trend: clientLatency,
          upstream_latency_trend: upstreamLatency,
        }}
        rateTrend={rateTrend()}
      />,
    );
    fireEvent.click(screen.getByText("响应延迟"));
    expect(screen.getByRole("img", { name: /客户端与上游响应延迟趋势/ })).toBeInTheDocument();
    expect(screen.getAllByText("ms · 共享轴")).toHaveLength(2);
    expect(screen.getByRole("group")).toHaveAttribute("aria-label", "13:16:14 UTC，客户端均耗 2.5 ms，上游均耗 32 ms");

    // 默认对数刻度，峰值 32ms 落在 0/5/20/50/120ms 档位，共享单左轴不再出现双轴。
    const latencyAxisLabels = () => [...container.querySelectorAll(".metrics-chart-axis-latency")].map((node) => node.textContent);
    expect(latencyAxisLabels()).toEqual(["0", "5ms", "20ms", "50ms", "120ms"]);
    expect(container.querySelector(".metrics-chart-client-latency-area")).not.toBeNull();
    expect(container.querySelector(".metrics-chart-upstream-latency-area")).not.toBeNull();
    expect(container.querySelectorAll(".metrics-chart-activity-bar")).toHaveLength(120);

    // 切换为线性刻度后，峰值 32ms 收紧到 32ms 等分轴（0/8/16/24/32ms）。
    fireEvent.click(screen.getByText("线性"));
    expect(latencyAxisLabels()).toEqual(["0", "8ms", "16ms", "24ms", "32ms"]);

    // 隐藏上游均耗后，共享轴按仅剩的客户端峰值（2.5ms）动态重算到 3.2ms。
    fireEvent.click(screen.getByRole("button", { name: /上游均耗/ }));
    expect(latencyAxisLabels()).toEqual(["0", "0.8ms", "1.6ms", "2.4ms", "3.2ms"]);

    // 重新显示上游并切到无样本秒：明确区分「无请求 / 无回源」并展示 60s 滚动均值口径。
    fireEvent.click(screen.getByRole("button", { name: /上游均耗/ }));
    const chart = screen.getByRole("group");
    fireEvent.keyDown(chart, { key: "Home" });
    expect(chart).toHaveAttribute("aria-label", "13:16:12 UTC，客户端均耗 无请求，上游均耗 无回源");
    expect(container.querySelector(".metrics-chart-tooltip")).toHaveTextContent("过去 60 秒滚动均值");
    expect(container.querySelector(".metrics-chart-tooltip")).toHaveTextContent("无请求");
    expect(container.querySelector(".metrics-chart-tooltip")).toHaveTextContent("无回源");
  });
});
