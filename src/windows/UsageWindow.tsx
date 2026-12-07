import { useEffect, useMemo, useState } from "react";
import { api, type UiState, type UsageReport } from "../lib/api";
import { useLang, useT } from "../lib/i18n";
import { factTokens, formatTokens, formatUsd, groupBy, localDate, subscriptionRoi, summarize, toCsv, usageSeries } from "../lib/summary";
import { providerColor, providerOrder, providerShortName } from "../lib/providers";
import { UsageChart } from "../components/UsageChart";
import { Segmented } from "../components/UsagePanel";
import { Button } from "../components/Form";
import { DownloadIcon, RefreshIcon } from "../components/Icons";
import { Toast, useToast } from "../App";

const RANGES = ["7", "30", "90", "365"] as const;
type RangeDays = (typeof RANGES)[number];
type Tab = "models" | "projects" | "sessions" | "blocks" | "tools";

function Stat({ label, value, sub }: { label: string; value: string; sub?: string }) {
  return (
    <div className="min-w-0 rounded-xl bg-fill px-4 py-3">
      <p className="text-[11px] text-label-2">{label}</p>
      <p className="mt-0.5 truncate font-rounded text-[22px] font-semibold tabular-nums">{value}</p>
      {sub && <p className="truncate text-[11px] text-label-3">{sub}</p>}
    </div>
  );
}

/** Calendar heatmap: one column per week, one cell per local day, darker = more spend. */
function Heatmap({ report, days, now }: { report: UsageReport; days: number; now: Date }) {
  const t = useT();
  const locale = useLang() === "zh" ? "zh-CN" : "en-US";
  const byDate = new Map<string, { cost: number; tokens: number }>();
  for (const d of report.days) {
    const cur = byDate.get(d.date) ?? { cost: 0, tokens: 0 };
    cur.cost += d.costUsd;
    cur.tokens += factTokens(d);
    byDate.set(d.date, cur);
  }
  const today = Date.parse(`${localDate(now.getTime(), report.tzOffsetMinutes)}T00:00:00Z`);
  const first = today - (days - 1) * 86_400_000;
  const start = first - new Date(first).getUTCDay() * 86_400_000; // back to Sunday
  const cells: Array<{ date: string; cost: number; tokens: number; inRange: boolean }> = [];
  for (let ms = start; ms <= today; ms += 86_400_000) {
    const date = new Date(ms).toISOString().slice(0, 10);
    const v = byDate.get(date) ?? { cost: 0, tokens: 0 };
    cells.push({ date, ...v, inRange: ms >= first });
  }
  const costs = cells.filter((c) => c.cost > 0).map((c) => c.cost).sort((a, b) => a - b);
  const q = (p: number) => costs[Math.min(costs.length - 1, Math.floor(p * costs.length))] ?? 0;
  const cuts = [q(0.25), q(0.5), q(0.75), q(0.92)];
  const level = (c: number) => (c <= 0 ? 0 : 1 + cuts.filter((x) => c > x).length);
  const weeks = Math.ceil(cells.length / 7);
  return (
    <figure>
      <div className="overflow-x-auto">
        <div className="grid w-max grid-flow-col gap-[3px]" style={{ gridTemplateRows: "repeat(7, 11px)", gridTemplateColumns: `repeat(${weeks}, 11px)` }}>
          {cells.map((c) => (
            <div
              key={c.date}
              title={`${new Date(`${c.date}T00:00:00Z`).toLocaleDateString(locale, { month: "short", day: "numeric", year: "numeric", timeZone: "UTC" })}: ${formatUsd(c.cost)} · ${formatTokens(c.tokens)} tokens`}
              className="size-[11px] rounded-[3px]"
              style={{ background: c.inRange ? `var(--heat-${level(c.cost)})` : "transparent" }}
            />
          ))}
        </div>
      </div>
      <figcaption className="mt-2 flex items-center gap-1.5 text-[10.5px] text-label-3">
        {t("Less", "少")}
        {[0, 1, 2, 3, 4, 5].map((l) => (
          <span key={l} className="size-[10px] rounded-[2px]" style={{ background: `var(--heat-${l})` }} />
        ))}
        {t("More", "多")}
      </figcaption>
    </figure>
  );
}

function Table({ head, rows, empty }: { head: string[]; rows: Array<Array<string | { text: string; className?: string; swatch?: string }>>; empty: string }) {
  if (rows.length === 0) return <p className="py-8 text-center text-[12px] text-label-3">{empty}</p>;
  return (
    <div className="overflow-x-auto">
      <table className="w-full border-collapse text-[12px]">
        <thead>
          <tr className="text-left text-[11px] text-label-3">
            {head.map((h, i) => (
              <th key={h} className={`border-b border-sep px-2 py-1.5 font-medium ${i > 0 ? "text-right" : ""}`}>
                {h}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((r, i) => (
            <tr key={i} className="hover:bg-fill">
              {r.map((c, j) => {
                const cell = typeof c === "string" ? { text: c } : c;
                return (
                  <td key={j} className={`border-b border-sep px-2 py-1.5 ${j > 0 ? "text-right tabular-nums" : "max-w-[280px] truncate"} ${cell.className ?? ""}`}>
                    {cell.swatch && <span className="mr-1.5 inline-block size-2 rounded-[2px] align-middle" style={{ background: cell.swatch }} />}
                    {cell.text}
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function UsageWindow({ state }: { state: UiState | null }) {
  const t = useT();
  const locale = useLang() === "zh" ? "zh-CN" : "en-US";
  const [range, setRange] = useState<RangeDays>("30");
  const [tab, setTab] = useState<Tab>("models");
  const [report, setReport] = useState<UsageReport | null>(null);
  const [loading, setLoading] = useState(false);
  const { toast, notify } = useToast();
  const days = Number(range);
  const now = useMemo(() => new Date(), [report]); // eslint-disable-line react-hooks/exhaustive-deps

  const load = () => {
    setLoading(true);
    api
      .usageReport(days)
      .then(setReport)
      .catch((e) => notify(String(e)))
      .finally(() => setLoading(false));
  };
  useEffect(load, [days, state?.lastRefreshAt]); // eslint-disable-line react-hooks/exhaustive-deps

  const s = useMemo(() => (report ? summarize(report, days, now) : null), [report, days, now]);
  const slots = useMemo(() => (report ? usageSeries(report, days, now) : []), [report, days, now]);
  const tools = s ? s.byProvider.map((p) => p.providerId).sort((a, b) => providerOrder(a) - providerOrder(b)) : [];
  const roi = s && state ? subscriptionRoi(state.providers, s, days) : null;
  const dt = (iso: string) => new Date(iso).toLocaleString(locale, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
  const share = (v: number) => (s && s.costUsd > 0 ? `${Math.round((v / s.costUsd) * 100)}%` : "–");

  const tables: Record<Tab, { head: string[]; rows: Array<Array<string | { text: string; swatch?: string; className?: string }>>; csv: () => Array<Record<string, string | number | null>> }> = {
    models: {
      head: [t("Model", "模型"), t("Requests", "请求"), "Tokens", t("API value", "API 价值"), t("Share", "占比")],
      rows: report ? groupBy(report.days, "model").map((m) => [m.key, m.requests.toLocaleString("en-US"), formatTokens(m.tokens), m.unpriced === m.requests ? t("no price", "无价格") : formatUsd(m.costUsd), share(m.costUsd)]) : [],
      csv: () => (report ? groupBy(report.days, "model").map((m) => ({ model: m.key, requests: m.requests, tokens: m.tokens, cost_usd: Number(m.costUsd.toFixed(6)) })) : []),
    },
    projects: {
      head: [t("Project", "项目"), t("Tools", "工具"), t("Requests", "请求"), "Tokens", t("API value", "API 价值"), t("Last active", "最近活动")],
      rows: (report?.projects ?? []).map((p) => [
        { text: p.label },
        p.providers.map(providerShortName).join(", "),
        p.requests.toLocaleString("en-US"),
        formatTokens(factTokens(p)),
        formatUsd(p.costUsd),
        dt(p.lastAt),
      ]),
      csv: () => (report?.projects ?? []).map((p) => ({ project: p.label, path: p.key, tools: p.providers.join(" "), requests: p.requests, tokens: factTokens(p), cost_usd: Number(p.costUsd.toFixed(6)), last_active: p.lastAt })),
    },
    sessions: {
      head: [t("Session", "会话"), t("Tool", "工具"), t("Model", "模型"), t("Started", "开始"), t("Requests", "请求"), t("API value", "API 价值")],
      rows: (report?.sessions ?? []).map((x) => [
        { text: x.project ?? x.session.slice(0, 12) },
        { text: providerShortName(x.provider), swatch: providerColor(x.provider) },
        x.topModel,
        dt(x.firstAt),
        x.requests.toLocaleString("en-US"),
        formatUsd(x.costUsd),
      ]),
      csv: () => (report?.sessions ?? []).map((x) => ({ session: x.session, tool: x.provider, project: x.project, model: x.topModel, started: x.firstAt, last: x.lastAt, requests: x.requests, tokens: factTokens(x), cost_usd: Number(x.costUsd.toFixed(6)) })),
    },
    blocks: {
      head: [t("5-hour block", "5 小时块"), t("Tool", "工具"), t("Requests", "请求"), "Tokens", t("API value", "API 价值")],
      rows: (report?.blocks ?? []).map((b) => [
        { text: `${dt(b.start)} – ${new Date(b.end).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" })}${b.active ? t(" · active", " · 进行中") : ""}`, className: b.active ? "font-medium" : "" },
        { text: providerShortName(b.provider), swatch: providerColor(b.provider) },
        b.requests.toLocaleString("en-US"),
        formatTokens(factTokens(b)),
        formatUsd(b.costUsd),
      ]),
      csv: () => (report?.blocks ?? []).map((b) => ({ start: b.start, end: b.end, tool: b.provider, active: b.active ? "yes" : "no", requests: b.requests, tokens: factTokens(b), cost_usd: Number(b.costUsd.toFixed(6)) })),
    },
    tools: {
      head: [t("Tool", "工具"), t("Requests", "请求"), "Tokens", t("API value", "API 价值"), t("Share", "占比")],
      rows: report ? groupBy(report.days, "provider").map((p) => [{ text: providerShortName(p.key), swatch: providerColor(p.key) }, p.requests.toLocaleString("en-US"), formatTokens(p.tokens), formatUsd(p.costUsd), share(p.costUsd)]) : [],
      csv: () => (report ? groupBy(report.days, "provider").map((p) => ({ tool: p.key, requests: p.requests, tokens: p.tokens, cost_usd: Number(p.costUsd.toFixed(6)) })) : []),
    },
  };

  const exportCsv = async () => {
    const rows = tables[tab].csv();
    if (rows.length === 0) return notify(t("Nothing to export", "没有可导出的数据"));
    try {
      const path = await api.saveExport(`tokenbar-${tab}-${days}d.csv`, toCsv(rows));
      notify(t(`Saved ${path}`, `已保存 ${path}`));
    } catch (e) {
      notify(String(e));
    }
  };
  const exportJson = async () => {
    if (!report) return;
    try {
      const path = await api.saveExport(`tokenbar-usage-${days}d.json`, JSON.stringify(report, null, 2));
      notify(t(`Saved ${path}`, `已保存 ${path}`));
    } catch (e) {
      notify(String(e));
    }
  };

  const tabLabels: Record<Tab, string> = {
    models: t("Models", "模型"),
    projects: t("Projects", "项目"),
    sessions: t("Sessions", "会话"),
    blocks: t("5-hour blocks", "5 小时块"),
    tools: t("Tools", "工具"),
  };

  return (
    <div className="relative flex h-full flex-col">
      <header className="flex shrink-0 flex-wrap items-center gap-3 border-b border-sep px-6 py-3">
        <h1 className="text-[15px] font-semibold">{t("Usage & Spend", "用量与花费")}</h1>
        <span className="text-[11px] text-label-3">{t("Local time, API-equivalent prices", "本地时间，按 API 价格折算")}</span>
        <div className="ml-auto flex items-center gap-2">
          <Segmented values={[...RANGES]} value={range} onChange={setRange} label={t("Range", "范围")} render={(v) => t(`${v} days`, `${v} 天`)} />
          <Button tone="quiet" onClick={load} title={t("Reload", "重新加载")}>
            <RefreshIcon size={13} className={loading ? "tb-spin" : ""} />
          </Button>
          <Button onClick={exportCsv}>
            <DownloadIcon size={13} />
            CSV
          </Button>
          <Button onClick={exportJson}>
            <DownloadIcon size={13} />
            JSON
          </Button>
        </div>
      </header>

      <main className={`tb-scroll min-h-0 flex-1 px-6 py-5 transition-opacity ${loading ? "opacity-60" : ""}`}>
        {!report || !s ? (
          <p className="text-[12px] text-label-2">{t("Loading…", "加载中…")}</p>
        ) : s.requests === 0 ? (
          <p className="py-16 text-center text-[13px] text-label-2">{t("No local agent activity in this range yet.", "这个时间范围内还没有本地 Agent 使用记录。")}</p>
        ) : (
          <div className="mx-auto max-w-[1100px] space-y-6">
            <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
              <Stat label={t("API value", "API 价值")} value={formatUsd(s.costUsd)} sub={roi && roi.feeUsd > 0 ? t(`${(roi.valueUsd / roi.feeUsd).toFixed(1)}× your subscription fees`, `订阅费的 ${(roi.valueUsd / roi.feeUsd).toFixed(1)} 倍`) : undefined} />
              <Stat label="Tokens" value={formatTokens(s.tokens)} sub={t(`${formatTokens(s.output + s.reasoning)} output`, `输出 ${formatTokens(s.output + s.reasoning)}`)} />
              <Stat label={t("Requests", "请求")} value={s.requests.toLocaleString("en-US")} sub={t(`${formatUsd(s.costUsd / days)} per day`, `日均 ${formatUsd(s.costUsd / days)}`)} />
              <Stat label={t("From cache", "缓存命中")} value={`${Math.round((s.cacheRead / Math.max(1, s.tokens)) * 100)}%`} sub={t(`${formatTokens(s.cacheRead)} cached reads`, `缓存读取 ${formatTokens(s.cacheRead)}`)} />
            </div>

            <section>
              <h2 className="mb-1 text-[12px] font-semibold">{t("Daily API value", "每日 API 价值")}</h2>
              <UsageChart key={range} slots={slots} providers={tools} height={140} />
              {tools.length > 1 && (
                <ul className="mt-2.5 flex flex-wrap gap-x-4 gap-y-1 text-[11.5px]">
                  {s.byProvider.map((p) => (
                    <li key={p.providerId} className="flex items-center gap-1.5">
                      <span className="size-2 rounded-[2px]" style={{ background: providerColor(p.providerId) }} />
                      <span>{providerShortName(p.providerId)}</span>
                      <span className="tabular-nums text-label-2">{formatUsd(p.costUsd)}</span>
                    </li>
                  ))}
                </ul>
              )}
            </section>

            {days >= 30 && (
              <section>
                <h2 className="mb-2 text-[12px] font-semibold">{t("Activity calendar", "活跃日历")}</h2>
                <Heatmap report={report} days={days} now={now} />
              </section>
            )}

            <section>
              <div className="mb-2 flex flex-wrap items-center gap-2">
                <Segmented values={["models", "projects", "sessions", "blocks", "tools"] as Tab[]} value={tab} onChange={setTab} label={t("Breakdown", "维度")} render={(v) => tabLabels[v]} />
                {tab === "sessions" && <span className="text-[11px] text-label-3">{t("Latest 200", "最近 200 个")}</span>}
              </div>
              <Table head={tables[tab].head} rows={tables[tab].rows} empty={t("Nothing recorded for this view.", "这个维度没有记录。")} />
              {s.unpricedRequests > 0 && (
                <p className="mt-2 text-[11px] text-label-3">
                  {t(
                    `${s.unpricedRequests.toLocaleString("en-US")} requests used models without a public price; they count as $0. Add a price in Settings → Model prices.`,
                    `有 ${s.unpricedRequests.toLocaleString("en-US")} 次请求的模型没有公开价格，按 $0 计。可在「设置 → 模型价格」里补充。`,
                  )}
                </p>
              )}
            </section>
          </div>
        )}
      </main>
      <Toast toast={toast} />
    </div>
  );
}
