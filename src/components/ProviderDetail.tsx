import { useEffect, useMemo, useState } from "react";
import type { QuotaWindow } from "../types/tokenbar-schema";
import { api, entryId, type Brand, type Catalog, type DailySpend, type Forecast, type ProviderEntry, type QuotaSample, type UsageReport } from "../lib/api";
import { useLang, useT } from "../lib/i18n";
import { useStatusText } from "../lib/status";
import { forecastText, formatAgo, formatCountdown, formatSpan, formatTokens, formatUsd, planBadge, summarize } from "../lib/summary";
import { amount, BrandDot, detailLabel, FixButtons, meterColor, richText, sourceLabel } from "./QuotaList";
import { ExternalIcon, RefreshIcon } from "./Icons";

const W = 300;
const H = 92;

/** Remaining quota across the current window cycle, against the even-pace line. */
function Burndown({ w, samples, now }: { w: QuotaWindow; samples: QuotaSample[]; now: Date }) {
  const t = useT();
  const reset = w.resetsAt ? Date.parse(w.resetsAt) / 1000 : null;
  const dur = w.durationSeconds;
  if (!reset || !dur) return null;
  const start = reset - dur;
  const cycle = samples.filter((s) => s.resetsAt != null && Math.abs(s.resetsAt - reset) <= 120 && s.ts >= start);
  const nowS = now.getTime() / 1000;
  const pts = [...cycle.map((s) => ({ ts: s.ts, rem: 100 - s.usedPercent })), { ts: Math.min(nowS, reset), rem: w.remainingPercent }];
  const x = (ts: number) => ((ts - start) / dur) * W;
  const y = (rem: number) => H - (rem / 100) * H;
  const line = pts.map((p, i) => `${i ? "L" : "M"}${x(p.ts).toFixed(1)},${y(p.rem).toFixed(1)}`).join(" ");
  const last = pts[pts.length - 1];
  const color = meterColor(w.remainingPercent);
  return (
    <figure className="mt-2">
      <svg viewBox={`-4 -4 ${W + 8} ${H + 8}`} className="w-full overflow-visible" role="img" aria-label={t(`${w.label} history`, `${w.label} 历史`)}>
        <line x1={0} y1={H} x2={W} y2={H} stroke="var(--sep)" strokeWidth={1} />
        <line x1={0} y1={0} x2={W} y2={H} stroke="var(--label-3)" strokeWidth={1} strokeDasharray="3 3" />
        <line x1={x(nowS)} y1={0} x2={x(nowS)} y2={H} stroke="var(--sep)" strokeWidth={1} />
        {pts.length > 1 && <path d={line} fill="none" stroke={color} strokeWidth={2} strokeLinejoin="round" strokeLinecap="round" />}
        <circle cx={x(last.ts)} cy={y(last.rem)} r={4} fill={color} stroke="var(--solid-plane)" strokeWidth={2} />
      </svg>
      <figcaption className="mt-1 flex justify-between text-[10.5px] text-label-3">
        <span>{t("Window start", "周期开始")}</span>
        <span>{cycle.length < 2 ? t("History fills in as TokenBar runs", "历史会随运行逐步积累") : t("Dashed: even pace", "虚线：匀速参考")}</span>
        <span>{t("Reset", "重置")}</span>
      </figcaption>
    </figure>
  );
}

/** A gateway's spend per day (single series: the heading names it). */
function SpendColumns({ days }: { days: DailySpend[] }) {
  const t = useT();
  const locale = useLang() === "zh" ? "zh-CN" : "en-US";
  const max = Math.max(0, ...days.map((d) => d.costUsd));
  const peak = days.findIndex((d) => d.costUsd === max);
  const label = (d: DailySpend) => new Date(`${d.date}T00:00:00Z`).toLocaleDateString(locale, { weekday: "short", timeZone: "UTC" });
  return (
    <div className="mt-2" role="img" aria-label={t("Spend per day", "每日花费")}>
      <div className="flex h-16 items-end gap-1.5">
        {days.map((d, i) => (
          <div key={d.date} className="relative flex h-full flex-1 flex-col justify-end" title={`${d.date} · ${formatUsd(d.costUsd)} · ${d.requests}`}>
            {(i === peak || i === days.length - 1) && d.costUsd > 0 && (
              <span className="mb-0.5 text-center text-[9.5px] tabular-nums text-label-2">{formatUsd(d.costUsd)}</span>
            )}
            <span
              className="tb-col block rounded-t-[4px] rounded-b-[1px]"
              style={{ height: max > 0 && d.costUsd > 0 ? Math.max(3, (d.costUsd / max) * 44) : 2, background: d.costUsd > 0 ? "var(--meter)" : "var(--fill-2)" }}
            />
          </div>
        ))}
      </div>
      <div className="mt-1 flex gap-1.5 text-center text-[9.5px] text-label-3">
        {days.map((d) => (
          <span key={d.date} className="flex-1 truncate">
            {label(d)}
          </span>
        ))}
      </div>
    </div>
  );
}

/**
 * Banked usage resets (Codex, Claude). Spending one can't be undone, so the
 * button asks once more before it calls the provider.
 */
function ResetCredits({ entry, now, onNotice }: { entry: ProviderEntry; now: Date; onNotice: (m: string) => void }) {
  const t = useT();
  const [step, setStep] = useState<"idle" | "confirm" | "busy">("idle");
  const rc = entry.resetCredits;
  if (!rc || rc.available <= 0) return null;
  const left = rc.expiresAt ? Date.parse(rc.expiresAt) - now.getTime() : NaN;
  const expiry = Number.isFinite(left) && left > 0 ? t(`the next one expires in ${formatSpan(left, t)}`, `最早一次 ${formatSpan(left, t)}后过期`) : null;

  const redeem = async () => {
    setStep("busy");
    try {
      const r = await api.redeemReset(entry.key, entry.account ?? null);
      const msg = {
        reset: t("Usage reset. Your limits start fresh.", "已重置，用量限制重新开始计算。"),
        not_needed: t("Your usage doesn't need a reset right now; none was used.", "当前用量还不需要重置，没有用掉次数。"),
        none_left: t("No resets are left to use.", "已经没有可用的重置次数了。"),
        already_used: t("That reset was already used.", "这次重置已经用过了。"),
        cooldown: t("Too soon after the last reset. Try again later.", "距离上次重置太近，稍后再试。"),
        unavailable: t("Resets aren't available for this account right now.", "这个账号现在不能使用重置。"),
      }[r];
      onNotice(msg);
    } catch (e) {
      onNotice(t(`Couldn't reset usage: ${e}`, `重置失败：${e}`));
    } finally {
      setStep("idle");
    }
  };

  return (
    <section className="rounded-xl bg-fill px-3 py-2.5">
      <div className="flex items-baseline justify-between gap-3">
        <h3 className="text-[12px] font-medium">{t("Usage resets", "用量重置")}</h3>
        <span className="text-[12px] tabular-nums text-label-2">{t(`${rc.available} available`, `可用 ${rc.available} 次`)}</span>
      </div>
      <p className="text-[11px] leading-snug text-label-3">
        {t(`Spending one starts your ${entry.displayName} limits over right away.`, `用掉一次，${entry.displayName} 的用量限制立即重新开始。`)}
        {expiry && ` ${expiry}${t(".", "。")}`}
      </p>
      {step === "confirm" ? (
        <div className="mt-2 rounded-lg bg-fill-2 px-2.5 py-2">
          <p className="text-[11.5px] leading-snug">{t("Use 1 reset now? This can't be undone.", "现在用掉 1 次重置？用掉后不能撤回。")}</p>
          <div className="mt-1.5 flex gap-2">
            <button onClick={redeem} className="tb-press rounded-md bg-accent px-2.5 py-1 text-[12px] font-medium text-white">
              {t("Use reset", "确认使用")}
            </button>
            <button onClick={() => setStep("idle")} className="tb-press rounded-md px-2.5 py-1 text-[12px] text-label-2">
              {t("Cancel", "取消")}
            </button>
          </div>
        </div>
      ) : (
        <button
          onClick={() => setStep("confirm")}
          disabled={step === "busy"}
          className="tb-press mt-2 inline-flex items-center gap-1.5 rounded-lg bg-fill-2 px-3 py-1.5 text-[12px] font-medium disabled:opacity-50"
        >
          <RefreshIcon size={13} className={step === "busy" ? "tb-spin" : ""} />
          {step === "busy" ? t("Resetting…", "正在重置…") : t("Use a reset", "使用一次重置")}
        </button>
      )}
    </section>
  );
}

export function ProviderDetail({
  entry,
  brand,
  insights,
  report,
  catalog,
  now,
  onNotice,
}: {
  entry: ProviderEntry;
  brand: Brand | undefined;
  insights: Forecast[];
  report: UsageReport;
  catalog: Catalog | null;
  now: Date;
  onNotice: (m: string) => void;
}) {
  const t = useT();
  const st = useStatusText();
  const [samples, setSamples] = useState<QuotaSample[]>([]);
  const [refreshing, setRefreshing] = useState(false);
  const id = entryId(entry);
  const session = entry.cursorSession;
  const browser = entry.grokSource && entry.grokSource !== "cli"
    ? entry.grokSource
    : session && !["desktop", "saved"].includes(session.source) ? session.source : null;
  const meta = catalog?.providers.find((m) => m.key === entry.key) ?? catalog?.tools.find((m) => m.key === entry.key);

  useEffect(() => {
    let active = true;
    setSamples([]);
    api
      .quotaHistory(entry.key, 7)
      .then((s) => {
        if (active) setSamples(s.filter((x) => x.account === (entry.account ?? "")));
      })
      .catch(() => {});
    return () => { active = false; };
  }, [entry.key, entry.account, entry.updatedAt, entry.grokSource, session?.historyKey]);

  const week = useMemo(() => {
    const own = { ...report, days: report.days.filter((d) => d.provider === entry.key), hours: [] };
    return summarize(own, 7, now);
  }, [report, entry.key, now]);

  const badge = planBadge(entry.displayName, entry.planName);
  return (
    <div className="space-y-4 py-3">
      <header>
        <div className="flex items-baseline gap-2">
          <BrandDot brand={brand} className="self-center" />
          <h2 className="text-[15px] font-semibold">{entry.displayName}</h2>
          {badge && <span className="rounded-full bg-fill-2 px-1.5 py-px text-[10.5px] font-medium text-label-2">{badge}</span>}
          {entry.account && <span className="text-[11px] text-label-2">{entry.account}</span>}
        </div>
        <p className="mt-0.5 text-[11px] text-label-2">
          {sourceLabel(entry, t)} · {t("updated", "更新于")} {formatAgo(entry.updatedAt, now, t)}
        </p>
        {session && entry.status === "ok" && (session.accountHint || !badge || entry.windows.length === 0) && (
          <div className="mt-1 text-[11px] leading-snug text-label-2">
            {session.accountHint && <p className="truncate">{t("Account", "账号")} · {session.accountHint}</p>}
            {!badge && <p>{t("Cursor did not identify the plan.", "Cursor 未提供可识别的套餐类型。")}</p>}
            {entry.windows.length === 0 && <p>{t("No included quota reported.", "Cursor 未返回可用的套餐额度。")}</p>}
          </div>
        )}
        {entry.status !== "ok" && entry.statusMessage && (
          <p className="mt-1.5 rounded-lg bg-fill px-2.5 py-1.5 text-[11px] leading-snug text-label">{richText(st(entry.statusMessage))}</p>
        )}
      </header>

      {entry.balanceUsd != null && (
        <section className="rounded-xl bg-fill px-3 py-2.5">
          <div className="flex items-baseline justify-between">
            <h3 className="text-[12px] font-medium">{t("Balance", "余额")}</h3>
            <span className="font-rounded text-[22px] font-semibold tabular-nums">{formatUsd(entry.balanceUsd)}</span>
          </div>
          {entry.dailySpend && entry.dailySpend.length > 0 && (
            <>
              <p className="mt-1 text-[11px] text-label-3">{t("Spend per day", "每日花费")}</p>
              <SpendColumns days={entry.dailySpend.slice(-7)} />
            </>
          )}
        </section>
      )}

      {entry.windows.map((w) => {
        const f = insights.find((x) => x.entryId === id && x.label === w.label);
        const verdict = forecastText(f, w, now, t);
        const key = `${w.windowId}|${w.label}`;
        return (
          <section key={key} className="rounded-xl bg-fill px-3 py-2.5">
            <div className="flex items-baseline justify-between">
              <h3 className="text-[12px] font-medium">{detailLabel(w.label, t)}</h3>
              <span className="font-rounded text-[18px] font-semibold tabular-nums">
                {entry.key === "grok" && <span className="mr-1 text-[11px] text-label-2">{t("Left", "剩余")}</span>}
                {Math.round(w.remainingPercent)}
                <span className="text-[11px] text-label-2">%</span>
              </span>
            </div>
            <p className="text-[11px] text-label-3">
              {[formatCountdown(w.resetsAt, now, t), entry.key === "grok" ? t(`${w.usedPercent}% used`, `已用 ${w.usedPercent}%`) : amount(w, t)].filter(Boolean).join(" · ")}
            </p>
            {verdict && <p className="mt-1 text-[11px] text-label">{verdict}</p>}
            {f?.burnPerHour != null && f.burnPerHour > 0 && (
              <p className="text-[10.5px] text-label-3">
                {w.windowId === "weekly"
                  ? t(`Averaging ${(f.burnPerHour * 24).toFixed(1)} points/day this cycle`, `本轮周额度平均每天消耗 ${(f.burnPerHour * 24).toFixed(1)} 个百分点`)
                  : t(`Burning ${f.burnPerHour.toFixed(1)} points/hour`, `每小时消耗 ${f.burnPerHour.toFixed(1)} 个百分点`) +
                    (f.recent ? t(" (last hour)", "（最近一小时）") : t(" (window average)", "（整个周期平均）"))}
              </p>
            )}
            <Burndown w={w} samples={samples.filter((s) => s.windowId === key)} now={now} />
          </section>
        );
      })}

      <ResetCredits entry={entry} now={now} onNotice={onNotice} />

      {entry.details.length > 0 && (
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 rounded-xl bg-fill px-3 py-2.5 text-[12px]">
          {entry.details.map((d) => (
            <div key={d.label} className="contents">
              <dt className="text-label-2">{detailLabel(d.label, t)}</dt>
              <dd className="text-right tabular-nums">{d.value}</dd>
            </div>
          ))}
        </dl>
      )}

      {entry.topModels && entry.topModels.length > 0 && (
        <section>
          <h3 className="mb-1 text-[11px] text-label-3">{t("Top models, last 7 days", "近 7 天花费最多的模型")}</h3>
          {entry.topModels.map((m) => (
            <div key={m.model} className="flex justify-between gap-3 py-0.5 text-[12px]">
              <span className="truncate">{m.model}</span>
              <span className="shrink-0 tabular-nums text-label-2">
                {formatUsd(m.costUsd)}
                <span className="text-label-3"> · {m.requests.toLocaleString("en-US")}</span>
              </span>
            </div>
          ))}
        </section>
      )}

      {week.requests > 0 && (
        <section>
          <h3 className="mb-1 text-[11px] text-label-3">{t("Local usage, last 7 days", "本地用量（近 7 天）")}</h3>
          <p className="text-[12px]">
            <span className="font-rounded text-[16px] font-semibold">{formatUsd(week.costUsd)}</span>
            <span className="ml-2 text-label-2">
              {formatTokens(week.tokens)} tokens · {week.requests.toLocaleString("en-US")} {t("requests", "次请求")}
            </span>
          </p>
          <div className="mt-1.5">
            {week.topModels.map((m) => (
              <div key={m.modelId} className="flex justify-between gap-3 py-0.5 text-[12px]">
                <span className="truncate">{m.modelId}</span>
                <span className="shrink-0 tabular-nums text-label-2">{formatUsd(m.costUsd)}</span>
              </div>
            ))}
          </div>
        </section>
      )}

      <div className="flex flex-wrap gap-2">
        <button
          onClick={async () => {
            setRefreshing(true);
            try {
              await api.refresh();
            } catch (e) {
              onNotice(String(e));
            } finally {
              setRefreshing(false);
            }
          }}
          disabled={refreshing}
          className="tb-press inline-flex items-center gap-1.5 rounded-lg bg-fill-2 px-3 py-1.5 text-[12px] font-medium disabled:opacity-50"
        >
          <RefreshIcon size={13} className={refreshing ? "tb-spin" : ""} />
          {t("Refresh", "刷新")}
        </button>
        {meta?.usageUrl && (
          <button
            onClick={() => (browser ? api.openInBrowser(meta.usageUrl, browser) : api.openUrl(meta.usageUrl)).catch((e) => onNotice(String(e)))}
            className="tb-press inline-flex items-center gap-1.5 rounded-lg bg-fill px-3 py-1.5 text-[12px]"
          >
            {t("Open usage page", "打开官方用量页")}
            <ExternalIcon size={12} className="text-label-2" />
          </button>
        )}
      </div>
      {session && (
        <p className="text-[11px] leading-snug text-label-2">
          {t("The website may use a different account or workspace.", "官网可能登录了不同的账号或工作区。")}
          <button onClick={() => api.openWindow("settings").catch((e) => onNotice(String(e)))} className="ml-1 text-accent hover:underline">
            {t("Settings → Providers → Cursor", "设置 → 服务商 → Cursor")}
          </button>
        </p>
      )}
      {entry.status !== "ok" && <FixButtons fixes={meta?.fixes ?? []} onNotice={onNotice} />}
    </div>
  );
}
