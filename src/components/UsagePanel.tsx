import { useMemo, type CSSProperties } from "react";
import type { ProviderEntry, UsageReport } from "../lib/api";
import { flyRowProps, MiniBars, type FlyHandlers } from "./QuotaList";
import { useT } from "../lib/i18n";
import { formatTokens, formatUsd, RANGE_DAYS, type Range, subscriptionRoi, summarize, usageSeries } from "../lib/summary";
import { providerColor, providerOrder, providerShortName } from "../lib/providers";
import { useTween } from "../lib/motion";
import { UsageChart } from "./UsageChart";
import { ChartIcon, ChevronIcon } from "./Icons";
import { api } from "../lib/api";

export const RANGES: Range[] = ["24h", "7d", "30d"];

export function Segmented<V extends string>({
  values,
  value,
  onChange,
  label,
  render = (v) => v,
}: {
  values: V[];
  value: V;
  onChange: (v: V) => void;
  label: string;
  render?: (v: V) => string;
}) {
  const index = values.indexOf(value);
  return (
    <div
      role="tablist"
      aria-label={label}
      className="relative grid shrink-0 rounded-lg bg-fill-2 p-0.5"
      style={{ gridTemplateColumns: `repeat(${values.length}, minmax(0, 1fr))` }}
    >
      <span
        aria-hidden
        className="absolute inset-y-0.5 left-0.5 rounded-md bg-white shadow-sm transition-transform duration-300 [transition-timing-function:var(--ease-spring)] dark:bg-white/22"
        style={{ width: `calc((100% - 4px) / ${values.length})`, transform: `translateX(${index * 100}%)` }}
      />
      {values.map((r) => (
        <button
          key={r}
          role="tab"
          aria-selected={r === value}
          onClick={() => onChange(r)}
          className={`relative rounded-md px-2.5 py-0.5 text-[11px] font-medium transition-colors ${
            r === value ? "text-label" : "text-label-2 hover:text-label"
          }`}
        >
          {render(r)}
        </button>
      ))}
    </div>
  );
}

export function UsagePanel({
  report,
  providers,
  range,
  onRange,
  now,
  openKey,
  order,
}: {
  report: UsageReport;
  providers: ProviderEntry[];
  range: Range;
  onRange: (r: Range) => void;
  now: Date;
  openKey: number;
  order: number;
}) {
  const t = useT();
  const period: Record<Range, string> = {
    "24h": t("last 24 hours", "近 24 小时"),
    "7d": t("last 7 days", "近 7 天"),
    "30d": t("last 30 days", "近 30 天"),
  };
  const s = useMemo(() => summarize(report, range, now), [report, range, now]);
  const slots = useMemo(() => usageSeries(report, range, now), [report, range, now]);
  const roi = subscriptionRoi(providers, s, RANGE_DAYS[range]);
  const tools = s.byProvider.map((p) => p.providerId).sort((a, b) => providerOrder(a) - providerOrder(b));
  const cost = useTween(s.costUsd, openKey);
  const cachePct = Math.round((s.cacheRead / Math.max(1, s.tokens)) * 100);

  return (
    <section className="tb-stagger pb-1 pt-3" style={{ "--i": order } as CSSProperties}>
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <p className="font-rounded text-[28px] font-semibold leading-none tracking-tight">{formatUsd(cost)}</p>
          <p className="mt-1.5 text-[11px] text-label-2">{t(`API value, ${period[range]}`, `API 等价价值，${period[range]}`)}</p>
        </div>
        <Segmented values={RANGES} value={range} onChange={onRange} label={t("Time range", "时间范围")} />
      </div>

      {s.requests === 0 ? (
        <p className="mt-4 rounded-xl bg-fill px-3 py-4 text-center text-[12px] text-label-2">
          {t(`No local agent activity in the ${period[range]}.`, `${period[range]}没有本地 Agent 使用记录。`)}
        </p>
      ) : (
        <>
          <UsageChart key={range} slots={slots} providers={tools} />

          {tools.length > 1 && (
            <ul className="mt-2.5 flex flex-wrap gap-x-3.5 gap-y-1 text-[11px]">
              {s.byProvider.map((p) => (
                <li key={p.providerId} className="flex items-center gap-1.5">
                  <span className="size-2 rounded-[2px]" style={{ background: providerColor(p.providerId) }} />
                  <span className="text-label">{providerShortName(p.providerId)}</span>
                  <span className="tabular-nums text-label-2">{formatUsd(p.costUsd)}</span>
                </li>
              ))}
            </ul>
          )}

          <dl className="mt-3 grid grid-cols-3 gap-2 rounded-xl bg-fill px-3 py-2">
            <div>
              <dt className="text-[10.5px] text-label-2">Tokens</dt>
              <dd className="font-rounded text-[14px] font-semibold">{formatTokens(s.tokens)}</dd>
            </div>
            <div>
              <dt className="text-[10.5px] text-label-2">{t("Requests", "请求")}</dt>
              <dd className="font-rounded text-[14px] font-semibold">{s.requests.toLocaleString("en-US")}</dd>
            </div>
            <div>
              <dt className="text-[10.5px] text-label-2">{t("From cache", "缓存命中")}</dt>
              <dd className="font-rounded text-[14px] font-semibold">{cachePct}%</dd>
            </div>
          </dl>

          {roi && roi.feeUsd > 0 && roi.valueUsd > 0 && (
            <p className="mt-2.5 flex items-baseline gap-2 text-[11px] text-label-2">
              <span className="min-w-0 flex-1">
                {t(
                  `Subscriptions delivered ${formatUsd(roi.valueUsd)} of API value for ${formatUsd(roi.feeUsd)} in fees`,
                  `订阅费 ${formatUsd(roi.feeUsd)}，换来 ${formatUsd(roi.valueUsd)} 的 API 价值`,
                )}
              </span>
              <span className="shrink-0 font-rounded text-[15px] font-semibold text-label">{(roi.valueUsd / roi.feeUsd).toFixed(1)}×</span>
            </p>
          )}

          {s.topModels.length > 0 && (
            <div className="mt-3">
              <p className="mb-1 text-[11px] text-label-3">{t("Top models", "花费最多的模型")}</p>
              {s.topModels.slice(0, 3).map((m) => (
                <div key={m.modelId} className="flex justify-between gap-3 py-0.5 text-[12px]">
                  <span className="truncate">{m.modelId}</span>
                  <span className="shrink-0 tabular-nums text-label-2">{formatUsd(m.costUsd)}</span>
                </div>
              ))}
            </div>
          )}

          {s.unpricedRequests > 0 && (
            <p className="mt-2 text-[10.5px] leading-snug text-label-3">
              {t(
                `${s.unpricedRequests.toLocaleString("en-US")} requests used models without a public price and count as $0.`,
                `有 ${s.unpricedRequests.toLocaleString("en-US")} 次请求用的模型没有公开价格，按 $0 计。`,
              )}
            </p>
          )}

          <button
            onClick={() => api.openWindow("usage")}
            className="mt-3 inline-flex items-center gap-1.5 text-[11.5px] font-medium text-accent hover:underline"
          >
            <ChartIcon size={13} />
            {t("Open Usage & Spend", "打开用量与花费")}
          </button>
        </>
      )}
    </section>
  );
}

/** The popover's one-line usage summary; the full panel opens in the flyout. */
export function UsageSummaryRow({
  report,
  now,
  openKey,
  order,
  focused,
  fly,
}: {
  report: UsageReport;
  now: Date;
  openKey: number;
  order: number;
  focused: boolean;
  fly: FlyHandlers;
}) {
  const t = useT();
  const s = useMemo(() => summarize(report, "24h", now), [report, now]);
  const hours = useMemo(() => usageSeries(report, "24h", now).map((x) => x.costUsd), [report, now]);
  const cost = useTween(s.costUsd, openKey);
  return (
    <section
      className={`tb-row tb-stagger -mx-2 mt-1 flex items-center gap-3 rounded-xl px-2 py-2.5 transition-colors ${focused ? "bg-fill" : ""}`}
      style={{ "--i": order } as CSSProperties}
      data-entry="usage"
      {...flyRowProps(fly, { kind: "usage", id: null })}
    >
      <div className="min-w-0 flex-1">
        <p className="text-[11px] text-label-2">{t("Local agents at API prices, last 24 hours", "本地 Agent 按 API 价，近 24 小时")}</p>
        <p className="mt-1 flex items-baseline gap-2">
          <span className="font-rounded text-[20px] font-semibold leading-none tracking-tight tabular-nums">{formatUsd(cost)}</span>
          {s.requests > 0 ? (
            <span className="truncate text-[11px] text-label-3">
              {formatTokens(s.tokens)} tokens · {s.requests.toLocaleString("en-US")} {t("requests", "次请求")}
            </span>
          ) : (
            <span className="truncate text-[11px] text-label-3">{t("No activity yet", "暂无使用")}</span>
          )}
        </p>
      </div>
      {s.requests > 0 && <MiniBars values={hours.slice(-12)} label={t("Cost per hour, last 12 hours", "近 12 小时每小时花费")} />}
      <ChevronIcon size={11} className="tb-row-chevron shrink-0 text-label-3" />
    </section>
  );
}
