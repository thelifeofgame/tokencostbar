import { useEffect, useState, type CSSProperties, type MouseEvent, type PointerEvent, type ReactNode } from "react";
import type { QuotaWindow } from "../types/tokenbar-schema";
import { api, entryId, type Brand, type Catalog, type Fix, type FlyoutTarget, type Forecast, type Incident, type ProviderEntry, type ProviderMeta, type UsageReport } from "../lib/api";
import { accountLabel } from "../lib/hooks";
import { useStatusText } from "../lib/status";
import { useT, type T } from "../lib/i18n";
import {
  evenPaceRemaining,
  forecastText,
  formatAgo,
  formatCountdown,
  formatUsd,
  paceLabel,
  planBadge,
  providerDailyCost,
} from "../lib/summary";
import { useTween } from "../lib/motion";
import { AlertIcon, BoltIcon, ChevronIcon, CopyIcon, ExternalIcon, PersonIcon } from "./Icons";

export function sourceLabel(e: ProviderEntry, t: T): string {
  if (e.grokSource) {
    if (e.grokSource === "cli") return "Grok CLI";
    const browser = e.grokSource.charAt(0).toUpperCase() + e.grokSource.slice(1);
    return t(`Grok in ${browser}`, `${browser} 中的 Grok 登录`);
  }
  if (e.cursorSession) {
    const { source } = e.cursorSession;
    if (source === "desktop") return t("Cursor desktop app", "Cursor 桌面端");
    if (source === "saved") return t("Saved Cursor cookie", "已保存的 Cursor Cookie");
    const browser = source.charAt(0).toUpperCase() + source.slice(1);
    return t(`Cursor in ${browser}`, `${browser} 中的 Cursor 登录`);
  }
  switch (e.dataMode) {
    case "live_oauth":
      return t("Live, from your sign-in", "实时，来自你的登录");
    case "live_cli":
      return t("Live, from the tool's CLI", "实时，来自工具 CLI");
    case "live_cookie":
      return t("Live, from the app or browser session", "实时，来自应用或浏览器会话");
    case "live_api_key":
      return t("Live, from your API key", "实时，来自 API key");
    case "local_logs_only":
      return t("Estimated from local logs", "根据本地日志估算");
    default:
      return t("Entered manually", "手动填写");
  }
}

function statusTag(e: ProviderEntry, t: T): string | null {
  switch (e.status) {
    case "stale":
      return t("Stale", "已过期");
    case "rate_limited":
      return t("Rate-limited", "被限流");
    case "error":
      return t("Error", "出错");
    default:
      return e.dataMode === "local_logs_only" && e.windows.length > 0 ? t("From logs", "日志估算") : null;
  }
}

const DETAIL_ZH: Record<string, string> = {
  Balance: "余额",
  Today: "今天",
  "Last 7 days": "近 7 天",
  "Days left at this pace": "按当前速度还能用",
  "All time": "累计",
  Rate: "速率",
  Credits: "点数",
  "Credits left": "剩余点数",
  Remaining: "剩余",
  "Spend this month": "本月花费",
  Used: "已用",
  "Top-up credits": "充值点数",
  "Token spend": "Token 花费",
  "Spend limit": "花费上限",
  "Read from": "数据来源",
  "Extra usage balance": "额外用量余额",
  "Data through": "数据截至",
  Billing: "计费",
  "Add-on credits": "附加点数",
  "Monthly included usage": "每月包含用量",
  "Weekly included usage": "会员周额度",
  "Monthly member usage": "本人月度额度",
  "Monthly team usage": "团队共享月度额度",
};

/** Detail labels come from the backend in English. */
export const detailLabel = (label: string, t: T) => t(label, DETAIL_ZH[label] ?? label);

/** Color only shows up when something needs attention. */
export function meterColor(remaining: number) {
  if (remaining <= 10) return "var(--crit)";
  if (remaining <= 25) return "var(--warn)";
  return "var(--meter)";
}

export function amount(w: QuotaWindow, t: T): string | null {
  if (w.usedValue == null || w.limitValue == null) return null;
  if (w.unit === "usd") return t(`${formatUsd(w.usedValue)} of ${formatUsd(w.limitValue)}`, `已用 ${formatUsd(w.usedValue)} / ${formatUsd(w.limitValue)}`);
  const n = (v: number) => (Number.isInteger(v) ? String(v) : v.toFixed(1));
  const unit =
    w.unit === "requests" ? t(" requests", " 次") : w.unit === "credits" ? t(" credits", " 点") : w.unit === "tokens" ? " tokens" : "";
  return t(`${n(w.usedValue)} of ${n(w.limitValue)}${unit}`, `已用 ${n(w.usedValue)} / ${n(w.limitValue)}${unit}`);
}

/** Renders `code` spans from backend status messages. */
export function richText(text: string): ReactNode[] {
  return text.split("`").map((part, i) =>
    i % 2 === 1 ? (
      <code key={i} className="rounded bg-fill-2 px-1 py-px font-mono text-[10.5px] text-label">
        {part}
      </code>
    ) : (
      part
    ),
  );
}

export type BrowserChoice = { id: string; name: string };

/**
 * Signing in through a browser: open the provider's page in the browser
 * TokenBar reads the session from (another browser's login wouldn't count),
 * then check again once the user comes back to this window.
 */
export function useBrowserSignIn(meta: ProviderMeta | undefined, browser: BrowserChoice | null, onNotice: (msg: string) => void) {
  const [waiting, setWaiting] = useState(false);
  useEffect(() => {
    if (!waiting) return;
    const back = () => {
      setWaiting(false);
      api.refresh().catch(() => {});
    };
    window.addEventListener("focus", back, { once: true });
    return () => window.removeEventListener("focus", back);
  }, [waiting]);
  const url = meta && meta.cookieDomains.length > 0 ? meta.usageUrl : "";
  const can = !!(url && browser);
  const start = () => {
    if (!can) return;
    api
      .openInBrowser(url, browser!.id)
      .then(() => setWaiting(true))
      .catch((e) => onNotice(String(e)));
  };
  return { can, start, waiting };
}

/** Every way to sign a provider back in: its browser session, and its own command or page. */
export function SignInActions({
  meta,
  browser,
  signIn,
  onNotice,
}: {
  meta: ProviderMeta | undefined;
  browser: BrowserChoice | null;
  signIn: ReturnType<typeof useBrowserSignIn>;
  onNotice: (msg: string) => void;
}) {
  const t = useT();
  if (!meta) return null;
  // The browser button already opens the provider's page.
  const fixes = signIn.can ? meta.fixes.filter((f) => f.kind === "command") : meta.fixes;
  return (
    <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
      {signIn.can && (
        <button
          onClick={signIn.start}
          className="tb-press inline-flex items-center gap-1 rounded-md bg-accent px-2 py-0.5 text-[11px] font-medium text-white"
        >
          {t(`Sign in with ${browser!.name}`, `在 ${browser!.name} 中登录`)}
          <ExternalIcon size={11} />
        </button>
      )}
      <FixButtons fixes={fixes} onNotice={onNotice} className="contents" />
      {signIn.can && (
        <button onClick={() => api.refresh().catch((e) => onNotice(String(e)))} className="tb-press rounded-md px-2 py-0.5 text-[11px] text-accent hover:underline">
          {t("Check again", "重新检查")}
        </button>
      )}
      {signIn.waiting && (
        <span className="w-full text-[11px] text-label-3">
          {t("Come back here once you're signed in; TokenBar checks again.", "登录好后回到这里，TokenBar 会自动重新检查。")}
        </span>
      )}
    </div>
  );
}

function SignInItemActions({ meta, browser, onNotice }: { meta: ProviderMeta | undefined; browser: BrowserChoice | null; onNotice: (msg: string) => void }) {
  const signIn = useBrowserSignIn(meta, browser, onNotice);
  return <SignInActions meta={meta} browser={browser} signIn={signIn} onNotice={onNotice} />;
}

/** One-click fixes: copy a command and open a terminal, or open a page. */
export function FixButtons({ fixes, onNotice, className = "mt-1.5 flex flex-wrap gap-1.5" }: { fixes: Fix[]; onNotice: (msg: string) => void; className?: string }) {
  const t = useT();
  if (fixes.length === 0) return null;
  return (
    <div className={className}>
      {fixes.map((f) =>
        f.kind === "command" ? (
          <button
            key={f.value}
            onClick={async () => {
              try {
                await navigator.clipboard.writeText(f.value);
                await api.openTerminal();
                onNotice(t(`Copied “${f.value}”. Paste it into the terminal.`, `已复制「${f.value}」，粘贴到终端里运行`));
              } catch (e) {
                onNotice(String(e));
              }
            }}
            className="tb-press inline-flex items-center gap-1 rounded-md bg-fill-2 px-2 py-0.5 text-[11px] font-medium hover:bg-[color-mix(in_srgb,var(--label)_14%,transparent)]"
          >
            <CopyIcon size={11} />
            <code className="font-mono">{f.value}</code>
          </button>
        ) : (
          <button
            key={f.value}
            onClick={() => api.openUrl(f.value).catch((e) => onNotice(String(e)))}
            className="tb-press inline-flex items-center gap-1 rounded-md bg-fill-2 px-2 py-0.5 text-[11px] font-medium hover:bg-[color-mix(in_srgb,var(--label)_14%,transparent)]"
          >
            {t("Open sign-in page", "打开登录页面")}
            <ExternalIcon size={11} />
          </button>
        ),
      )}
    </div>
  );
}

/** The window with the least left (what the ring and the menu bar show). */
export function tightestWindow(e: ProviderEntry): QuotaWindow | null {
  return e.windows.reduce<QuotaWindow | null>((a, w) => (a == null || w.remainingPercent < a.remainingPercent ? w : a), null);
}

/** Remaining % of the shortest and the longest window (the two mini meters). */
function meterPair(e: ProviderEntry): [number, number | null] | null {
  if (e.windows.length === 0) return null;
  const span = (w: QuotaWindow) => w.durationSeconds ?? Number.MAX_SAFE_INTEGER;
  const ws = [...e.windows].sort((a, b) => span(a) - span(b));
  const first = ws[0];
  const last = ws[ws.length - 1];
  return span(first) === span(last) ? [Math.min(...ws.map((w) => w.remainingPercent)), null] : [first.remainingPercent, last.remainingPercent];
}

export function Ring({ value, openKey, size = 58, stroke = 6 }: { value: number; openKey: number; size?: number; stroke?: number }) {
  const t = useT();
  const v = Math.max(0, Math.min(100, value));
  const shown = useTween(v, openKey, 900);
  const r = (size - stroke) / 2;
  const c = 2 * Math.PI * r;
  const color = meterColor(v);
  return (
    <div className="relative shrink-0" style={{ width: size, height: size }} role="meter" aria-valuenow={Math.round(v)} aria-valuemin={0} aria-valuemax={100}>
      <svg viewBox={`0 0 ${size} ${size}`} className="-rotate-90" width={size} height={size} aria-hidden>
        <circle cx={size / 2} cy={size / 2} r={r} fill="none" stroke={`color-mix(in srgb, ${color} 18%, transparent)`} strokeWidth={stroke} />
        {shown > 0.5 && (
          <circle
            cx={size / 2}
            cy={size / 2}
            r={r}
            fill="none"
            stroke={color}
            strokeWidth={stroke}
            strokeLinecap="round"
            strokeDasharray={c}
            strokeDashoffset={c * (1 - shown / 100)}
          />
        )}
      </svg>
      <span className="absolute inset-0 flex flex-col items-center justify-center leading-none">
        <span className="font-rounded text-[16px] font-semibold tabular-nums">
          {Math.round(shown)}
          <span className="text-[10px] font-medium text-label-2">%</span>
        </span>
        <span className="mt-0.5 text-[9.5px] text-label-3">{t("left", "剩余")}</span>
      </span>
    </div>
  );
}

/** Seven thin day columns; a single series, named by the caption beside it. */
export function MiniBars({ values, label, height = 22 }: { values: number[]; label: string; height?: number }) {
  const max = Math.max(0, ...values);
  return (
    <div role="img" aria-label={label} className="flex shrink-0 items-end gap-[3px]" style={{ height }}>
      {values.map((v, i) => (
        <span
          key={i}
          className="tb-col w-[5px] rounded-t-[2px] rounded-b-[1px]"
          style={{
            height: max > 0 && v > 0 ? Math.max(3, (v / max) * height) : 2,
            background: v > 0 ? "var(--meter)" : "var(--fill-2)",
            opacity: i === values.length - 1 ? 1 : 0.72,
            "--i": i,
          } as CSSProperties}
        />
      ))}
    </div>
  );
}

export function WindowRow({
  w,
  forecast,
  now,
  index,
  openKey,
}: {
  w: QuotaWindow;
  forecast: Forecast | undefined;
  now: Date;
  index: number;
  openKey: number;
}) {
  const t = useT();
  const remaining = Math.max(0, Math.min(100, w.remainingPercent));
  const shown = useTween(remaining, openKey, 900);
  const even = evenPaceRemaining(w, now);
  const pace = paceLabel(w.paceRatio, t);
  const countdown = formatCountdown(w.resetsAt, now, t);
  const detail = amount(w, t);
  const color = meterColor(remaining);
  const verdict = forecastText(forecast, w, now, t);
  const warn = forecast?.verdict === "runsOut";

  return (
    <div className="mt-2.5" style={{ "--i": index } as CSSProperties}>
      <div className="flex items-baseline gap-2">
        <span className="truncate text-[12px] text-label">{detailLabel(w.label, t)}</span>
        {pace?.fast && (
          <span
            className="ml-auto inline-flex shrink-0 items-center gap-0.5 rounded-full bg-fill-2 px-1.5 py-px text-[10.5px] font-medium text-label"
            title={t("Used faster than an even burn across the window", "比整个周期匀速使用更快")}
          >
            <BoltIcon size={10} style={{ color: "var(--warn)" }} />
            {pace.text}
          </span>
        )}
        <span className={`${pace?.fast ? "" : "ml-auto"} font-rounded text-[15px] font-semibold tabular-nums leading-none`}>
          {Math.round(shown)}
          <span className="text-[11px] font-medium text-label-2">%</span>
        </span>
      </div>

      <div
        className="relative mt-1.5"
        title={even == null ? undefined : t(`An even pace would leave ${Math.round(even)}% now`, `匀速使用的话，现在应剩 ${Math.round(even)}%`)}
        aria-label={t(`${w.label}: ${Math.round(remaining)}% left`, `${w.label}：剩余 ${Math.round(remaining)}%`)}
        role="meter"
        aria-valuenow={Math.round(remaining)}
        aria-valuemin={0}
        aria-valuemax={100}
      >
        <div className="tb-meter-track h-1.5 rounded-full" style={{ background: `color-mix(in srgb, ${color} 18%, transparent)` }}>
          <div className="tb-meter-fill h-full rounded-full" style={{ width: `${remaining}%`, background: color }} />
        </div>
        {even != null && (
          <span className="tb-pace-notch absolute -top-[3px] h-3 w-[2px] -translate-x-1/2 rounded-full bg-label-2" style={{ left: `${even}%` }} />
        )}
      </div>

      <div className="mt-1 flex gap-2 text-[11px] text-label-3">
        {countdown && <span className="shrink-0">{countdown}</span>}
        <span className="ml-auto truncate tabular-nums">{detail ?? (pace && !pace.fast ? pace.text : "")}</span>
      </div>
      {verdict && (
        <p className={`mt-0.5 text-[11px] leading-snug ${warn ? "text-label" : "text-label-3"}`}>
          {warn && <BoltIcon size={10} className="-mt-px mr-1 inline" style={{ color: "var(--warn)" }} />}
          {verdict}
        </p>
      )}
    </div>
  );
}

/** Hover opens the side flyout, click pins it. */
export interface FlyHandlers {
  activeId: string | null;
  enter: (target: FlyoutTarget, el: HTMLElement) => void;
  leave: () => void;
  toggle: (target: FlyoutTarget, el: HTMLElement) => void;
}

export function flyRowProps(fly: FlyHandlers, target: FlyoutTarget) {
  const key = target.kind === "usage" ? "usage" : target.id;
  return {
    "data-active": fly.activeId === key,
    "aria-expanded": fly.activeId === key,
    onPointerEnter: (ev: PointerEvent<HTMLElement>) => fly.enter(target, ev.currentTarget),
    onPointerLeave: () => fly.leave(),
    onClick: (ev: MouseEvent<HTMLElement>) => fly.toggle(target, ev.currentTarget),
  };
}

const ROW = "tb-row tb-stagger -mx-2 rounded-xl px-2 transition-colors";

/** The provider's identity color. The hairline keeps white and black dots visible on any background. */
export function BrandDot({ brand, className = "" }: { brand: Brand | null | undefined; className?: string }) {
  if (!brand) return <span aria-hidden className={`size-2 shrink-0 rounded-full border-[1.5px] border-label-2 ${className}`} />;
  return (
    <span
      aria-hidden
      className={`size-2 shrink-0 rounded-full bg-[var(--brand-l)] ring-1 ring-black/15 dark:bg-[var(--brand-d)] dark:ring-white/25 ${className}`}
      style={{ "--brand-l": brand.light, "--brand-d": brand.dark } as CSSProperties}
    />
  );
}

interface BlockProps {
  e: ProviderEntry;
  brand: Brand | null;
  index: number;
  insights: Forecast[];
  incident: Incident | undefined;
  report: UsageReport;
  now: Date;
  order: number;
  firstWindow: number;
  openKey: number;
  privacy: boolean;
  focused: boolean;
  fly: FlyHandlers;
}

function NameLine({ e, brand, index, privacy, incident, now, chevron = true }: Pick<BlockProps, "e" | "brand" | "index" | "privacy" | "incident" | "now"> & { chevron?: boolean }) {
  const t = useT();
  const badge = planBadge(e.displayName, e.planName);
  const tag = statusTag(e, t);
  const account = accountLabel(e.account, index, privacy);
  return (
    <div className="flex min-w-0 items-center gap-1.5">
      <BrandDot brand={brand} />
      <h2 className="truncate text-[13px] font-semibold">{e.displayName}</h2>
      {account && <span className="shrink-0 text-[11px] text-label-2">{account}</span>}
      {badge && <span className="shrink-0 rounded-full bg-fill-2 px-1.5 py-px text-[10.5px] font-medium text-label-2">{badge}</span>}
      {e.resetCredits && e.resetCredits.available > 0 && (
        <span
          className="shrink-0 rounded-full bg-fill-2 px-1.5 py-px text-[10.5px] font-medium tabular-nums text-label-2"
          title={t(`${e.resetCredits.available} usage resets available`, `可用 ${e.resetCredits.available} 次用量重置`)}
        >
          ↺ {e.resetCredits.available}
        </span>
      )}
      <span className="ml-auto flex shrink-0 items-center gap-1.5">
        {incident && (
          <span className="inline-flex items-center gap-1 text-[11px] text-label-2" title={incident.title}>
            <AlertIcon size={11} style={{ color: incident.impact === "minor" ? "var(--warn)" : "var(--crit)" }} />
            {t("Incident", "故障")}
          </span>
        )}
        {tag && (
          <span className="inline-flex items-center gap-1 text-[11px] text-label-2" title={sourceLabel(e, t)}>
            <span
              className="size-1.5 rounded-full"
              style={{ background: e.status === "error" ? "var(--crit)" : e.status === "ok" ? "var(--label-3)" : "var(--warn)" }}
            />
            {tag}
            {e.status === "stale" && ` · ${formatAgo(e.updatedAt, now, t)}`}
          </span>
        )}
        {chevron && <ChevronIcon size={11} className="tb-row-chevron text-label-3" />}
      </span>
    </div>
  );
}

/** 1–2 providers: a full card with a ring, every window and a 7-day trend. */
function HeroCard(p: BlockProps) {
  const { e, insights, report, now, order, firstWindow, openKey, focused, fly } = p;
  const t = useT();
  const st = useStatusText();
  const id = entryId(e);
  const tight = tightestWindow(e);
  const balance = e.balanceUsd;
  const gateway = e.dailySpend && e.dailySpend.length > 0;
  const trend = gateway ? e.dailySpend!.slice(-7).map((d) => d.costUsd) : providerDailyCost(report, e.key, 7, now);
  const trendTotal = trend.reduce((a, b) => a + b, 0);
  const today = trend[trend.length - 1] ?? 0;

  return (
    <section
      className={`${ROW} py-3 ${focused ? "bg-fill" : ""}`}
      style={{ "--i": order } as CSSProperties}
      data-entry={id}
      {...flyRowProps(fly, { kind: "provider", id })}
    >
      <div className="flex items-center gap-3.5">
        {tight && <Ring value={tight.remainingPercent} openKey={openKey} />}
        <div className="min-w-0 flex-1">
          <NameLine {...p} />
          {balance != null ? (
            <p className="mt-1 flex items-baseline gap-1.5">
              <span className="font-rounded text-[26px] font-semibold leading-none tracking-tight tabular-nums">{formatUsd(balance)}</span>
              <span className="text-[11px] text-label-2">{t("balance", "余额")}</span>
            </p>
          ) : tight ? (
            <p className="mt-1 truncate text-[11px] text-label-2">
              {[detailLabel(tight.label, t), formatCountdown(tight.resetsAt, now, t)].filter(Boolean).join(" · ")}
            </p>
          ) : (
            <p className="mt-1 truncate text-[11px] text-label-2">{sourceLabel(e, t)}</p>
          )}
        </div>
      </div>

      {e.windows.map((w, i) => (
        <WindowRow
          key={`${w.windowId}-${w.label}`}
          w={w}
          forecast={insights.find((f) => f.entryId === id && f.label === w.label)}
          now={now}
          index={firstWindow + i}
          openKey={openKey}
        />
      ))}

      {e.windows.length === 0 && balance == null && e.details.length > 0 && (
        <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 text-[11px]">
          {e.details.slice(0, 4).map((d) => (
            <div key={d.label} className="contents">
              <dt className="text-label-2">{detailLabel(d.label, t)}</dt>
              <dd className="truncate text-right tabular-nums">{d.value}</dd>
            </div>
          ))}
        </dl>
      )}

      {e.windows.length === 0 && e.status === "ok" && e.details.length === 0 && balance == null && (
        <p className="mt-1 text-[11px] text-label-3">{t("No quota reported for this plan.", "这个套餐没有返回额度数据。")}</p>
      )}

      {trendTotal > 0 && (
        <div className="mt-3 flex items-end gap-3 border-t border-sep pt-2.5">
          <div className="min-w-0 flex-1">
            <p className="text-[11px] text-label-2">
              {gateway ? t("Spend, last 7 days", "近 7 天花费") : t("Local usage at API prices, 7 days", "本地用量（API 价），近 7 天")}
            </p>
            <p className="mt-0.5 text-[12px] tabular-nums">
              <span className="font-semibold">{formatUsd(trendTotal)}</span>
              <span className="text-label-3">
                {" · "}
                {t("today", "今天")} {formatUsd(today)}
              </span>
            </p>
          </div>
          <MiniBars values={trend} label={t("Daily cost, last 7 days", "近 7 天每日花费")} />
        </div>
      )}

      {e.status !== "ok" && e.statusMessage && <p className="mt-1.5 text-[11px] leading-snug text-label-2">{richText(st(e.statusMessage))}</p>}
    </section>
  );
}

/** 3+ providers: one line each; everything else lives in the flyout. */
function CompactRow(p: BlockProps) {
  const { e, now, order, openKey, focused, fly } = p;
  const t = useT();
  const st = useStatusText();
  const id = entryId(e);
  const tight = tightestWindow(e);
  const pair = meterPair(e);
  const shown = useTween(tight?.remainingPercent ?? 0, openKey, 900);
  const sub = tight
    ? formatCountdown(tight.resetsAt, now, t) ?? detailLabel(tight.label, t)
    : e.status !== "ok" && e.statusMessage
      ? st(e.statusMessage).replace(/`/g, "")
      : sourceLabel(e, t);

  return (
    <section
      className={`${ROW} flex items-center gap-3 py-2 ${focused ? "bg-fill" : ""}`}
      style={{ "--i": order } as CSSProperties}
      data-entry={id}
      {...flyRowProps(fly, { kind: "provider", id })}
    >
      <div className="min-w-0 flex-1">
        <NameLine {...p} chevron={false} />
        <p className="mt-0.5 truncate text-[11px] text-label-3">{sub}</p>
      </div>
      {pair && tight ? (
        <>
          <div className="flex w-[52px] shrink-0 flex-col gap-[3px]" aria-hidden>
            {pair.map((v, i) =>
              v == null ? null : (
                <div key={i} className="tb-meter-track h-[3px] rounded-full" style={{ background: `color-mix(in srgb, ${meterColor(v)} 18%, transparent)` }}>
                  <div className="tb-meter-fill h-full rounded-full" style={{ width: `${Math.max(0, Math.min(100, v))}%`, background: meterColor(v), "--i": order } as CSSProperties} />
                </div>
              ),
            )}
          </div>
          <span
            className="w-[42px] shrink-0 text-right font-rounded text-[15px] font-semibold tabular-nums leading-none"
            aria-label={t(`${tight.label}: ${Math.round(tight.remainingPercent)}% left`, `${tight.label}：剩余 ${Math.round(tight.remainingPercent)}%`)}
          >
            {Math.round(shown)}
            <span className="text-[10.5px] font-medium text-label-2">%</span>
          </span>
        </>
      ) : e.balanceUsd != null ? (
        <span className="shrink-0 text-right leading-none">
          <span className="block font-rounded text-[15px] font-semibold tabular-nums">{formatUsd(e.balanceUsd)}</span>
          <span className="text-[10px] text-label-3">{t("balance", "余额")}</span>
        </span>
      ) : e.details[0] ? (
        <span className="max-w-[120px] shrink-0 truncate text-right text-[12px] tabular-nums text-label-2">{e.details[0].value}</span>
      ) : null}
      <ChevronIcon size={11} className="tb-row-chevron -ml-1.5 shrink-0 text-label-3" />
    </section>
  );
}

function SignInGroup({
  entries,
  brands,
  cookieBrowsers,
  catalog,
  order,
  onNotice,
}: {
  entries: ProviderEntry[];
  brands: Record<string, Brand>;
  cookieBrowsers: Record<string, string | null>;
  catalog: Catalog | null;
  order: number;
  onNotice: (m: string) => void;
}) {
  const t = useT();
  const st = useStatusText();
  const [open, setOpen] = useState(false);
  // A browser session only ever stands for the main account.
  const browserOf = (e: ProviderEntry): BrowserChoice | null => {
    const id = e.account ? null : cookieBrowsers[e.key];
    return id ? (catalog?.browsers.find((b) => b.id === id) ?? { id, name: id }) : null;
  };
  const names = entries.map((p) => p.displayName + (p.account ? ` (${p.account})` : ""));
  return (
    <section className="tb-stagger my-2 rounded-xl bg-fill" style={{ "--i": order } as CSSProperties}>
      <button
        onClick={() => setOpen(!open)}
        aria-expanded={open}
        className="flex w-full items-center gap-2 rounded-xl px-3 py-2 text-left transition-colors hover:bg-fill"
      >
        <PersonIcon size={14} className="shrink-0 text-label-2" />
        <span className="min-w-0 flex-1 truncate text-[12px] text-label">
          {names.length <= 2
            ? t(`${names.join(" and ")} ${names.length === 1 ? "needs" : "need"} sign-in`, `${names.join("、")}需要登录`)
            : t(`${names.length} tools need sign-in`, `${names.length} 个工具需要登录`)}
          {names.length > 2 && <span className="ml-1.5 text-label-3">{names.join(", ")}</span>}
        </span>
        <ChevronIcon size={12} className="shrink-0 text-label-3 transition-transform duration-300" style={{ transform: open ? "rotate(90deg)" : "none" }} />
      </button>
      <div className="tb-collapse" data-expanded={open}>
        <div>
          <ul className="space-y-2.5 px-3 pb-3 pt-0.5">
            {entries.map((p) => {
              const badge = planBadge(p.displayName, p.planName);
              const meta = catalog?.providers.find((m) => m.key === p.key);
              return (
                <li key={entryId(p)} className="border-t border-sep pt-2.5 first:border-t-0 first:pt-0">
                  <p className="flex items-center gap-1.5 text-[12px] font-medium">
                    <BrandDot brand={brands[p.key]} />
                    {p.displayName}
                    {badge && <span className="font-normal text-label-2"> {badge}</span>}
                  </p>
                  {p.statusMessage && <p className="mt-0.5 text-[11px] leading-snug text-label-2">{richText(st(p.statusMessage))}</p>}
                  {p.dataMode === "local_logs_only" && (
                    <p className="mt-0.5 text-[11px] text-label-3">{t("Token usage from local logs is still counted below.", "本地日志里的用量仍会统计在下方。")}</p>
                  )}
                  <SignInItemActions meta={meta} browser={browserOf(p)} onNotice={onNotice} />
                  {meta && meta.cookieDomains.length > 0 && !browserOf(p) && (
                    <button onClick={() => api.openWindow("settings")} className="mt-1 text-[11px] text-accent hover:underline">
                      {t("Or use your browser session…", "或使用浏览器里的登录…")}
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        </div>
      </div>
    </section>
  );
}

/** Providers that need sign-in and show nothing else go into one group. */
export const needsSignIn = (p: ProviderEntry) => p.status === "auth_required" && p.windows.length === 0 && p.balanceUsd == null;

/** Up to two providers get hero cards; more switch to one compact line each. */
export const HERO_MAX = 2;

export function QuotaList({
  entries,
  insights,
  incidents,
  brands,
  cookieBrowsers,
  catalog,
  report,
  now,
  openKey,
  privacy,
  focusId,
  fly,
  onNotice,
}: {
  entries: ProviderEntry[];
  insights: Forecast[];
  incidents: Incident[];
  brands: Record<string, Brand>;
  /** The browser each provider's session is read from, if any. */
  cookieBrowsers: Record<string, string | null>;
  catalog: Catalog | null;
  report: UsageReport;
  now: Date;
  openKey: number;
  privacy: boolean;
  focusId: string | null;
  fly: FlyHandlers;
  onNotice: (m: string) => void;
}) {
  const t = useT();
  const signIn = entries.filter(needsSignIn);
  const shown = entries.filter((p) => !signIn.includes(p));
  const Block = shown.length > HERO_MAX ? CompactRow : HeroCard;

  if (entries.length === 0) {
    return (
      <div className="tb-stagger py-6 text-center text-[12px] leading-relaxed text-label-2">
        <p>{t("No AI tools found yet.", "还没有发现 AI 工具。")}</p>
        <p className="mt-1">
          {t(
            "Sign in to Claude Code, Codex, Cursor, Copilot, Gemini CLI or another supported tool and it shows up here.",
            "登录 Claude Code、Codex、Cursor、Copilot、Gemini CLI 等工具后会自动出现在这里。",
          )}
        </p>
        <button onClick={() => api.openWindow("onboarding")} className="mt-3 text-[12px] font-medium text-accent hover:underline">
          {t("See what TokenBar can track", "查看 TokenBar 能接入哪些工具")}
        </button>
      </div>
    );
  }

  let windowIndex = 0;
  const accountIndex = new Map<string, number>();
  return (
    <div className={Block === HeroCard ? "space-y-1 pt-1" : "pt-1"}>
      {shown.map((p, i) => {
        const first = windowIndex;
        windowIndex += p.windows.length;
        const n = accountIndex.get(p.key) ?? 0;
        accountIndex.set(p.key, n + (p.account ? 1 : 0));
        return (
          <Block
            key={entryId(p)}
            e={p}
            brand={brands[p.key] ?? null}
            index={n}
            insights={insights}
            incident={incidents.find((x) => x.providers.includes(p.key))}
            report={report}
            now={now}
            order={i}
            firstWindow={first}
            openKey={openKey}
            privacy={privacy}
            focused={focusId === entryId(p)}
            fly={fly}
          />
        );
      })}
      {signIn.length > 0 && <SignInGroup entries={signIn} brands={brands} cookieBrowsers={cookieBrowsers} catalog={catalog} order={shown.length} onNotice={onNotice} />}
    </div>
  );
}
