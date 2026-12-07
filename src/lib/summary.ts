import type { QuotaWindow } from "../types/tokenbar-schema";
import type { DayFact, Forecast, HourFact, ProviderEntry, Totals as FactTotals, UsageReport } from "./api";
import type { T } from "./i18n";

export type Range = "24h" | "7d" | "30d";
export const RANGE_DAYS: Record<Range, number> = { "24h": 1, "7d": 7, "30d": 30 };

const HOUR = 3_600_000;
const DAY = 86_400_000;

export interface Totals {
  requests: number;
  tokens: number;
  costUsd: number;
}

export interface UsageSummary extends Totals {
  input: number;
  output: number;
  cacheRead: number;
  cacheWrite: number;
  reasoning: number;
  /** Requests whose model had no price in the feed (cost unknown). */
  unpricedRequests: number;
  byProvider: Array<Totals & { providerId: string }>;
  topModels: Array<Totals & { modelId: string }>;
}

export const factTokens = (f: FactTotals) =>
  f.tokens.input + f.tokens.output + f.tokens.cacheRead + f.tokens.cacheWrite + f.tokens.reasoning;

/** "YYYY-MM-DD" of `ms` in the report's time zone. */
export function localDate(ms: number, tzOffsetMinutes: number): string {
  return new Date(ms + tzOffsetMinutes * 60_000).toISOString().slice(0, 10);
}

/** Facts inside a range: the last 24 local hours, or the last N local days. */
export function factsInRange(report: UsageReport, days: number, now = new Date()): Array<DayFact | HourFact> {
  if (days <= 1) {
    const from = Math.floor(now.getTime() / HOUR) * HOUR - 23 * HOUR;
    return report.hours.filter((h) => Date.parse(h.start) >= from);
  }
  const fromDate = localDate(now.getTime() - (days - 1) * DAY, report.tzOffsetMinutes);
  return report.days.filter((d) => d.date >= fromDate);
}

export function summarize(report: UsageReport, range: Range | number, now = new Date()): UsageSummary {
  const days = typeof range === "number" ? range : RANGE_DAYS[range];
  const s: UsageSummary = {
    requests: 0, tokens: 0, costUsd: 0, input: 0, output: 0, cacheRead: 0, cacheWrite: 0,
    reasoning: 0, unpricedRequests: 0, byProvider: [], topModels: [],
  };
  const providers = new Map<string, Totals>();
  const models = new Map<string, Totals>();
  const add = (m: Map<string, Totals>, k: string, tokens: number, cost: number, req: number) => {
    const cur = m.get(k) ?? { requests: 0, tokens: 0, costUsd: 0 };
    cur.requests += req;
    cur.tokens += tokens;
    cur.costUsd += cost;
    m.set(k, cur);
  };
  for (const f of factsInRange(report, days, now)) {
    const tokens = factTokens(f);
    s.requests += f.requests;
    s.tokens += tokens;
    s.costUsd += f.costUsd;
    s.input += f.tokens.input;
    s.output += f.tokens.output;
    s.cacheRead += f.tokens.cacheRead;
    s.cacheWrite += f.tokens.cacheWrite;
    s.reasoning += f.tokens.reasoning;
    s.unpricedRequests += f.unpricedRequests;
    add(providers, f.provider, tokens, f.costUsd, f.requests);
    add(models, f.model, tokens, f.costUsd, f.requests);
  }
  const byCost = (a: Totals, b: Totals) => b.costUsd - a.costUsd || b.tokens - a.tokens;
  s.byProvider = [...providers].map(([providerId, v]) => ({ providerId, ...v })).sort(byCost);
  s.topModels = [...models].map(([modelId, v]) => ({ modelId, ...v })).sort(byCost).slice(0, 5);
  return s;
}

export interface SeriesSlot {
  /** Hour slots: the real instant. Day slots: the local date at 00:00 "UTC", so UTC formatting prints the local date. */
  start: number;
  hourly: boolean;
  costUsd: number;
  tokens: number;
  requests: number;
  costByProvider: Record<string, number>;
}

/** One slot per local hour (24h) or local day, oldest first, gaps filled with zeros. */
export function usageSeries(report: UsageReport, range: Range | number, now = new Date()): SeriesSlot[] {
  const days = typeof range === "number" ? range : RANGE_DAYS[range];
  const empty = (start: number, hourly: boolean): SeriesSlot => ({
    start, hourly, costUsd: 0, tokens: 0, requests: 0, costByProvider: {},
  });
  const addTo = (slot: SeriesSlot | undefined, f: DayFact | HourFact) => {
    if (!slot) return;
    slot.costUsd += f.costUsd;
    slot.tokens += factTokens(f);
    slot.requests += f.requests;
    slot.costByProvider[f.provider] = (slot.costByProvider[f.provider] ?? 0) + f.costUsd;
  };
  if (days <= 1) {
    const first = Math.floor(now.getTime() / HOUR) * HOUR - 23 * HOUR;
    const slots = Array.from({ length: 24 }, (_, i) => empty(first + i * HOUR, true));
    for (const h of report.hours) addTo(slots[Math.floor((Date.parse(h.start) - first) / HOUR)], h);
    return slots;
  }
  const today = Date.parse(`${localDate(now.getTime(), report.tzOffsetMinutes)}T00:00:00Z`);
  const first = today - (days - 1) * DAY;
  const slots = Array.from({ length: days }, (_, i) => empty(first + i * DAY, false));
  for (const d of report.days) addTo(slots[Math.round((Date.parse(`${d.date}T00:00:00Z`) - first) / DAY)], d);
  return slots;
}

/** One provider's local API-price cost per day, oldest first, for the last `days` local days. */
export function providerDailyCost(report: UsageReport, provider: string, days: number, now = new Date()): number[] {
  const own = { ...report, days: report.days.filter((d) => d.provider === provider) };
  return usageSeries(own, Math.max(2, days), now).map((s) => s.costUsd);
}

/** Plan name minus the words already in the provider name ("ChatGPT Plus" under "ChatGPT" → "Plus"). */
export function planBadge(displayName: string, planName: string): string | null {
  const taken = new Set(displayName.toLowerCase().split(/[^a-z0-9+]+/).filter(Boolean));
  const rest = planName
    .split(/\s+/)
    .filter((w) => w && !taken.has(w.toLowerCase()))
    .join(" ");
  return rest || null;
}

/** Remaining % a perfectly even burn would leave right now; null when the window has barely started. */
export function evenPaceRemaining(
  w: Pick<QuotaWindow, "resetsAt" | "durationSeconds">,
  now = new Date(),
): number | null {
  if (!w.resetsAt || !w.durationSeconds) return null;
  const left = (Date.parse(w.resetsAt) - now.getTime()) / (w.durationSeconds * 1000);
  if (Number.isNaN(left) || left <= 0 || left > 0.95) return null;
  return left * 100;
}

/**
 * API-equivalent value vs. prorated subscription fee, over the same set of
 * providers: paid subscriptions whose usage TokenBar can see in local logs.
 * `null` when no such provider exists (comparing unrelated providers would mislead).
 */
export function subscriptionRoi(
  providers: Pick<ProviderEntry, "providerId" | "key" | "account" | "billingType" | "monthlyPriceUsd">[],
  summary: UsageSummary,
  days: number,
): { feeUsd: number; valueUsd: number } | null {
  const tracked = new Set(summary.byProvider.map((p) => p.providerId));
  const paid = providers.filter(
    (p) => !p.account && p.billingType === "subscription" && (p.monthlyPriceUsd ?? 0) > 0 && tracked.has(p.key),
  );
  if (paid.length === 0) return null;
  const ids = new Set<string>(paid.map((p) => p.key));
  const feeUsd = (paid.reduce((sum, p) => sum + (p.monthlyPriceUsd ?? 0), 0) * days) / 30;
  const valueUsd = summary.byProvider.filter((p) => ids.has(p.providerId)).reduce((sum, p) => sum + p.costUsd, 0);
  return { feeUsd, valueUsd };
}

/** "2h 10m", "3d 4h", "12m" / "2 小时 10 分" … */
export function formatSpan(ms: number, t: T): string {
  const mins = Math.max(0, Math.ceil(ms / 60_000));
  const d = Math.floor(mins / 1440);
  const h = Math.floor((mins % 1440) / 60);
  const m = mins % 60;
  if (d > 0) return t(`${d}d ${h}h`, `${d} 天 ${h} 小时`);
  if (h > 0) return t(`${h}h ${m}m`, `${h} 小时 ${m} 分`);
  return t(`${m}m`, `${m} 分钟`);
}

export function formatCountdown(resetsAt: string | null, now: Date, t: T): string | null {
  if (!resetsAt) return null;
  const ms = Date.parse(resetsAt) - now.getTime();
  if (Number.isNaN(ms)) return null;
  if (ms <= 0) return t("Resetting now", "即将重置");
  return t(`Resets in ${formatSpan(ms, t)}`, `${formatSpan(ms, t)}后重置`);
}

export function paceLabel(ratio: number | null | undefined, t: T): { text: string; fast: boolean } | null {
  if (ratio == null) return null;
  if (ratio <= 1.1) return { text: t("On pace", "节奏正常"), fast: false };
  return { text: t(`${ratio.toFixed(1)}× faster`, `快 ${ratio.toFixed(1)} 倍`), fast: ratio > 1.2 };
}

/** One sentence answering "will this last until the reset?". */
export function forecastText(f: Forecast | undefined, w: QuotaWindow, now: Date, t: T): string | null {
  if (!f || f.verdict === "unknown") return null;
  if (w.remainingPercent <= 0) return null;
  if (f.verdict === "runsOut" && f.runsOutAt) {
    const out = Date.parse(f.runsOutAt) - now.getTime();
    const early = w.resetsAt ? Date.parse(w.resetsAt) - Date.parse(f.runsOutAt) : 0;
    const head = t(`At this pace, runs out in ${formatSpan(out, t)}`, `按目前速度，${formatSpan(out, t)}后用完`);
    return early > 60_000 ? head + t(` (${formatSpan(early, t)} before reset)`, `（比重置早 ${formatSpan(early, t)}）`) : head;
  }
  const left = Math.max(0, 100 - (f.projectedAtReset ?? 0));
  if (f.verdict === "tight") return t(`Will end close to the limit (~${Math.round(left)}% left at reset)`, `会接近上限（重置时约剩 ${Math.round(left)}%）`);
  return t(`~${Math.round(left)}% left at reset at this pace`, `按目前速度，重置时约剩 ${Math.round(left)}%`);
}

export function formatTokens(n: number): string {
  if (n >= 1e9) return `${(n / 1e9).toFixed(n >= 1e10 ? 0 : 1)}B`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(n >= 1e7 ? 0 : 1)}M`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(n >= 1e4 ? 0 : 1)}K`;
  return String(Math.round(n));
}

export function formatUsd(n: number): string {
  if (n > 0 && n < 0.01) return "<$0.01";
  const digits = n >= 1000 ? 0 : 2;
  return `$${n.toLocaleString("en-US", { minimumFractionDigits: digits, maximumFractionDigits: digits })}`;
}

export function formatAgo(iso: string | null, now: Date, t: T): string {
  if (!iso) return t("never", "从未");
  const s = Math.max(0, Math.round((now.getTime() - Date.parse(iso)) / 1000));
  if (s < 60) return t("just now", "刚刚");
  if (s < 3600) return t(`${Math.floor(s / 60)}m ago`, `${Math.floor(s / 60)} 分钟前`);
  if (s < 86400) return t(`${Math.floor(s / 3600)}h ago`, `${Math.floor(s / 3600)} 小时前`);
  return t(`${Math.floor(s / 86400)}d ago`, `${Math.floor(s / 86400)} 天前`);
}

/** Collapses facts by one dimension, most expensive first. */
export function groupBy<K extends string>(
  facts: Array<FactTotals & Record<K, string>>,
  key: K,
): Array<Totals & { key: string; unpriced: number }> {
  const m = new Map<string, Totals & { key: string; unpriced: number }>();
  for (const f of facts) {
    const k = f[key];
    const cur = m.get(k) ?? { key: k, requests: 0, tokens: 0, costUsd: 0, unpriced: 0 };
    cur.requests += f.requests;
    cur.tokens += factTokens(f);
    cur.costUsd += f.costUsd;
    cur.unpriced += f.unpricedRequests;
    m.set(k, cur);
  }
  return [...m.values()].sort((a, b) => b.costUsd - a.costUsd || b.tokens - a.tokens);
}

/** CSV with a header row; values are quoted when needed. */
export function toCsv(rows: Array<Record<string, string | number | null>>): string {
  if (rows.length === 0) return "";
  const cols = Object.keys(rows[0]);
  const esc = (v: string | number | null) => {
    const s = v == null ? "" : String(v);
    return /[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  };
  return [cols.join(","), ...rows.map((r) => cols.map((c) => esc(r[c])).join(","))].join("\n") + "\n";
}
