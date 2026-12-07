import { useState, type CSSProperties } from "react";
import type { SeriesSlot } from "../lib/summary";
import { useLang, useT } from "../lib/i18n";
import { formatTokens, formatUsd } from "../lib/summary";
import { providerColor, providerShortName } from "../lib/providers";

const PLOT_H = 64;
const SEG_GAP = 2;

function slotLabel(s: SeriesSlot, locale: string) {
  const d = new Date(s.start);
  if (s.hourly) {
    return d.toLocaleString(locale, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
  }
  // Day slots carry the local date at 00:00 UTC.
  return d.toLocaleDateString(locale, { weekday: "short", month: "short", day: "numeric", timeZone: "UTC" });
}

function shortDate(s: SeriesSlot, locale: string) {
  return new Date(s.start).toLocaleDateString(locale, { month: "short", day: "numeric", timeZone: "UTC" });
}

/** Stacked columns of API-equivalent cost per hour or day, one hue per provider. */
export function UsageChart({ slots, providers, height = PLOT_H }: { slots: SeriesSlot[]; providers: string[]; height?: number }) {
  const t = useT();
  const locale = useLang() === "zh" ? "zh-CN" : "en-US";
  const hourly = slots[0]?.hourly ?? false;
  const [hover, setHover] = useState<number | null>(null);
  const max = Math.max(...slots.map((s) => s.costUsd));
  const peak = slots.findIndex((s) => s.costUsd === max);
  const scale = max > 0 ? (height - SEG_GAP * (providers.length - 1)) / max : 0;
  const n = slots.length;

  const anchor = (i: number) => {
    const pct = ((i + 0.5) / n) * 100;
    if (pct < 22) return { left: 0, transform: "none" };
    if (pct > 78) return { right: 0, transform: "none" };
    return { left: `${pct}%`, transform: "translateX(-50%)" };
  };

  const active = hover == null ? null : slots[hover];

  return (
    <div className="tb-chart relative mt-3" onPointerLeave={() => setHover(null)}>
      <div className="relative h-4 text-[10.5px] text-label-3">
        {max > 0 && hover == null && (
          <span className="absolute bottom-0.5 whitespace-nowrap tabular-nums" style={anchor(peak)}>
            {formatUsd(max)}
          </span>
        )}
      </div>

      <div className="flex items-end" style={{ height, gap: slots.length > 90 ? 0 : slots.length > 40 ? 1 : 2 }} role="list" aria-label={t("API value over time", "API 价值走势")}>
        {slots.map((s, i) => {
          const segs = providers
            .map((id) => ({ id, h: (s.costByProvider[id] ?? 0) * scale }))
            .filter((seg) => seg.h >= 1);
          return (
            <button
              key={s.start}
              role="listitem"
              className="flex h-full flex-1 items-end justify-center outline-offset-0"
              onPointerEnter={() => setHover(i)}
              onFocus={() => setHover(i)}
              onBlur={() => setHover(null)}
              aria-label={`${slotLabel(s, locale)}: ${formatUsd(s.costUsd)}, ${formatTokens(s.tokens)} tokens`}
            >
              <span
                className="tb-col flex w-full max-w-6 flex-col-reverse gap-[2px]"
                style={{ "--i": i, opacity: hover == null || hover === i ? 1 : 0.38 } as CSSProperties}
              >
                {segs.map((seg, j) => (
                  <span
                    key={seg.id}
                    className="tb-seg block w-full"
                    style={{
                      height: seg.h,
                      background: providerColor(seg.id),
                      borderRadius: j === segs.length - 1 ? `${Math.min(4, seg.h / 2)}px ${Math.min(4, seg.h / 2)}px 0 0` : 0,
                    }}
                  />
                ))}
              </span>
            </button>
          );
        })}
      </div>
      <div className="h-px bg-sep" />

      <div className="mt-1 flex justify-between text-[10.5px] text-label-3">
        <span>{hourly ? t("24h ago", "24 小时前") : shortDate(slots[0], locale)}</span>
        <span>{hourly ? t("Now", "现在") : t("Today", "今天")}</span>
      </div>

      {active && hover != null && (
        <div
          className="tb-tooltip pointer-events-none absolute top-0 z-10 w-max -translate-y-full whitespace-nowrap rounded-lg bg-white/95 px-2.5 py-2 shadow-lg ring-1 ring-black/5 backdrop-blur dark:bg-neutral-800/95 dark:ring-white/10"
          style={{ ...anchor(hover), marginTop: 12 }}
        >
          <p className="text-[10.5px] text-label-2">{slotLabel(active, locale)}</p>
          <p className="font-rounded text-[14px] font-semibold">
            {formatUsd(active.costUsd)}
            <span className="ml-1.5 text-[11px] font-normal text-label-2">{formatTokens(active.tokens)} tokens</span>
          </p>
          {providers.length > 1 &&
            providers
              .filter((id) => (active.costByProvider[id] ?? 0) > 0)
              .map((id) => (
                <p key={id} className="mt-0.5 flex items-center gap-1.5 text-[11px]">
                  <span className="h-0.5 w-2.5 rounded-full" style={{ background: providerColor(id) }} />
                  <span className="font-medium tabular-nums">{formatUsd(active.costByProvider[id])}</span>
                  <span className="text-label-2">{providerShortName(id)}</span>
                </p>
              ))}
        </div>
      )}
    </div>
  );
}
