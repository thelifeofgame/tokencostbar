import { describe, expect, it } from "vitest";
import type { DayFact, Forecast, HourFact, ProviderEntry, UsageReport } from "./api";
import type { T } from "./i18n";
import {
  evenPaceRemaining,
  forecastText,
  formatCountdown,
  formatTokens,
  formatUsd,
  groupBy,
  localDate,
  paceLabel,
  planBadge,
  providerDailyCost,
  subscriptionRoi,
  summarize,
  toCsv,
  usageSeries,
} from "./summary";

const en: T = (e) => e;
const zh: T = (_e, z) => z;
const now = new Date("2026-12-01T12:30:00Z");

const tokens = { input: 100, output: 50, cacheRead: 1000, cacheWrite: 200, reasoning: 10 };
const day = (date: string, over: Partial<DayFact> = {}): DayFact => ({
  date, provider: "claude", model: "claude-opus-5.5", requests: 1, tokens, costUsd: 0.5, unpricedRequests: 0, ...over,
});
const hour = (start: string, over: Partial<HourFact> = {}): HourFact => ({
  start, provider: "claude", model: "claude-opus-5.5", requests: 1, tokens, costUsd: 0.5, unpricedRequests: 0, ...over,
});
const report = (days: DayFact[], hours: HourFact[] = [], tz = 0): UsageReport => ({
  generatedAt: now.toISOString(), tzOffsetMinutes: tz, days, hours, projects: [], sessions: [], blocks: [],
});

describe("summarize", () => {
  const r = report(
    [
      day("2026-12-01", { requests: 3, costUsd: 2 }),
      day("2026-11-25", { provider: "openai", model: "gpt-6-astra", costUsd: 0, unpricedRequests: 1 }),
      day("2026-11-24", { requests: 9 }), // 8 days back, outside 7d
    ],
    [
      hour("2026-12-01T12:00:00Z"),
      hour("2026-11-30T13:00:00Z"), // 24th hour back, included
      hour("2026-11-30T12:00:00Z"), // 25 hours back, excluded
    ],
  );

  it("uses hourly facts for 24h", () => {
    const s = summarize(r, "24h", now);
    expect(s.requests).toBe(2);
    expect(s.costUsd).toBeCloseTo(1);
    expect(s.tokens).toBe(2 * 1360);
  });

  it("uses local days for 7d/30d and tracks unpriced usage", () => {
    const s = summarize(r, "7d", now);
    expect(s.requests).toBe(4);
    expect(s.costUsd).toBeCloseTo(2);
    expect(s.unpricedRequests).toBe(1);
    expect(s.byProvider.map((p) => p.providerId)).toEqual(["claude", "openai"]);
    expect(summarize(r, "30d", now).requests).toBe(13);
  });

  it("follows the report's time zone for 'today'", () => {
    // 23:30 UTC on Nov 30 is already Dec 1 at UTC+8.
    const late = new Date("2026-11-30T23:30:00Z");
    expect(localDate(late.getTime(), 480)).toBe("2026-12-01");
    const s = usageSeries(report([day("2026-12-01")], [], 480), "7d", late);
    expect(s[6].requests).toBe(1);
    expect(new Date(s[6].start).toISOString().slice(0, 10)).toBe("2026-12-01");
  });
});

describe("usageSeries", () => {
  it("fills one slot per hour for 24h, oldest first", () => {
    const r = report([], [
      hour("2026-12-01T12:00:00Z", { costUsd: 1 }),
      hour("2026-12-01T12:00:00Z", { provider: "openai", costUsd: 2 }),
      hour("2026-11-30T13:00:00Z"),
      hour("2026-11-30T12:00:00Z"), // outside the 24 slots
    ]);
    const s = usageSeries(r, "24h", now);
    expect(s).toHaveLength(24);
    expect(s[0].start).toBe(Date.parse("2026-11-30T13:00:00Z"));
    expect(s[23].costUsd).toBeCloseTo(3);
    expect(s[23].costByProvider).toEqual({ claude: 1, openai: 2 });
    expect(s.slice(1, 23).every((x) => x.requests === 0)).toBe(true);
  });

  it("supports long day ranges", () => {
    const s = usageSeries(report([day("2026-01-05"), day("2026-12-01")]), 365, now);
    expect(s).toHaveLength(365);
    expect(s[364].requests).toBe(1);
    expect(s.reduce((a, x) => a + x.requests, 0)).toBe(2);
  });
});

describe("text helpers", () => {
  it("formats countdowns in both languages", () => {
    expect(formatCountdown("2026-12-01T14:12:00Z", now, en)).toBe("Resets in 1h 42m");
    expect(formatCountdown("2026-12-04T16:30:00Z", now, en)).toBe("Resets in 3d 4h");
    expect(formatCountdown("2026-12-01T12:42:00Z", now, zh)).toBe("12 分钟后重置");
    expect(formatCountdown("2026-12-01T12:00:00Z", now, en)).toBe("Resetting now");
    expect(formatCountdown(null, now, en)).toBeNull();
  });

  it("labels burn pace", () => {
    expect(paceLabel(1.0, en)).toEqual({ text: "On pace", fast: false });
    expect(paceLabel(1.5, en)).toEqual({ text: "1.5× faster", fast: true });
    expect(paceLabel(null, en)).toBeNull();
  });

  it("explains forecasts", () => {
    const w = { windowId: "session_5h", label: "5-hour", durationSeconds: 18000, usedPercent: 50, remainingPercent: 50, resetsAt: "2026-12-01T15:30:00Z" } as const;
    const f: Forecast = { entryId: "openai", label: "5-hour", burnPerHour: 40, projectedAtReset: 170, runsOutAt: "2026-12-01T13:45:00Z", verdict: "runsOut", recent: true };
    expect(forecastText(f, w, now, en)).toBe("At this pace, runs out in 1h 15m (1h 45m before reset)");
    expect(forecastText({ ...f, verdict: "comfortable", projectedAtReset: 64.6, runsOutAt: null }, w, now, zh)).toBe("按目前速度，重置时约剩 35%");
    expect(forecastText({ ...f, verdict: "unknown" }, w, now, en)).toBeNull();
  });

  it("formats tokens and dollars", () => {
    expect(formatTokens(1234)).toBe("1.2K");
    expect(formatTokens(45_600_000)).toBe("46M");
    expect(formatUsd(1234.5)).toBe("$1,235");
    expect(formatUsd(0.004)).toBe("<$0.01");
    expect(formatUsd(12.3)).toBe("$12.30");
  });

  it("builds CSV with quoting", () => {
    expect(toCsv([{ a: "x,y", b: 1 }, { a: 'q"', b: null }])).toBe('a,b\n"x,y",1\n"q""",\n');
    expect(toCsv([])).toBe("");
  });

  it("groups facts by a dimension", () => {
    const g = groupBy([day("2026-12-01", { costUsd: 1 }), day("2026-11-30", { costUsd: 2 }), day("2026-11-30", { model: "m2", costUsd: 5 })], "model");
    expect(g.map((x) => x.key)).toEqual(["m2", "claude-opus-5.5"]);
    expect(g[1].costUsd).toBe(3);
  });
});

describe("planBadge", () => {
  it("drops words the provider name already says", () => {
    expect(planBadge("ChatGPT", "ChatGPT Plus")).toBe("Plus");
    expect(planBadge("GitHub Copilot", "Copilot Pro+")).toBe("Pro+");
    expect(planBadge("Cursor", "Cursor Enterprise")).toBe("Enterprise");
    expect(planBadge("Claude", "Max 20x")).toBe("Max 20x");
    expect(planBadge("Claude", "Claude")).toBeNull();
  });
});

describe("evenPaceRemaining", () => {
  it("is the share of the window still ahead", () => {
    expect(evenPaceRemaining({ resetsAt: "2026-12-01T14:30:00Z", durationSeconds: 5 * 3600 }, now)).toBeCloseTo(40);
  });

  it("is null without timing data or right after a reset", () => {
    expect(evenPaceRemaining({ resetsAt: null, durationSeconds: 3600 }, now)).toBeNull();
    expect(evenPaceRemaining({ resetsAt: "2026-12-01T17:29:00Z", durationSeconds: 5 * 3600 }, now)).toBeNull();
    expect(evenPaceRemaining({ resetsAt: "2026-12-01T12:00:00Z", durationSeconds: 5 * 3600 }, now)).toBeNull();
  });
});

describe("subscriptionRoi", () => {
  const p = (over: Partial<ProviderEntry>) =>
    ({ providerId: "claude", key: "claude", account: null, billingType: "subscription", monthlyPriceUsd: 200, ...over }) as ProviderEntry;
  const r = report([day("2026-12-01", { costUsd: 30 }), day("2026-12-01", { provider: "openai", model: "gpt-6-astra", costUsd: 4 })]);

  it("compares value and fees over the same tracked, paid providers", () => {
    const providers = [
      p({}),
      p({ providerId: "openai", key: "openai", monthlyPriceUsd: 20 }),
      p({ providerId: "copilot", key: "copilot", monthlyPriceUsd: 10 }), // no local logs: excluded
      p({ key: "claude", account: "work", monthlyPriceUsd: 100 }), // extra account: excluded
      p({ providerId: "openrouter", key: "openrouter", billingType: "api_prepaid", monthlyPriceUsd: 50 }),
    ];
    const roi = subscriptionRoi(providers, summarize(r, "30d", now), 30)!;
    expect(roi.feeUsd).toBeCloseTo(220);
    expect(roi.valueUsd).toBeCloseTo(34);
    expect(subscriptionRoi(providers, summarize(r, "7d", now), 7)!.feeUsd).toBeCloseTo((220 * 7) / 30);
  });

  it("does not attribute usage to an unrelated provider's fee", () => {
    const providers = [p({ monthlyPriceUsd: null }), p({ providerId: "copilot", key: "copilot", monthlyPriceUsd: 10 })];
    expect(subscriptionRoi(providers, summarize(r, "30d", now), 30)).toBeNull();
  });
});

describe("providerDailyCost", () => {
  it("lists one provider's last N local days, oldest first, with gaps as zero", () => {
    const r = report([
      day("2026-12-01", { costUsd: 2 }),
      day("2026-11-29", { costUsd: 1 }),
      day("2026-12-01", { provider: "openai", costUsd: 9 }),
      day("2026-11-20", { costUsd: 5 }),
    ]);
    expect(providerDailyCost(r, "claude", 3, now)).toEqual([1, 0, 2]);
    expect(providerDailyCost(r, "gemini", 7, now)).toEqual([0, 0, 0, 0, 0, 0, 0]);
  });
});
