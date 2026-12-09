import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { api, entryId, isTauri, type FlyoutPayload, type UiState } from "../lib/api";
import { useCatalog, useNow } from "../lib/hooks";
import { useT } from "../lib/i18n";
import type { Range } from "../lib/summary";
import { ProviderDetail } from "../components/ProviderDetail";
import { UsagePanel } from "../components/UsagePanel";
import { Toast, useToast } from "../App";

function CleanupEntry({ side }: { side: string }) {
  const t = useT();
  const timer = useRef<number | undefined>(undefined);
  const show = (element: HTMLButtonElement) => {
    window.clearTimeout(timer.current);
    api.cleanupPanelShow(element.getBoundingClientRect().top).catch(() => {});
  };
  useEffect(() => () => window.clearTimeout(timer.current), []);
  return (
    <button
      type="button"
      className="mt-3 flex w-full items-center justify-between rounded-xl bg-fill px-3 py-2 text-left text-[11.5px] text-label-2 hover:bg-fill-2"
      onPointerEnter={(event) => {
        const element = event.currentTarget;
        timer.current = window.setTimeout(() => show(element), 180);
      }}
      onPointerLeave={() => window.clearTimeout(timer.current)}
      onClick={(event) => show(event.currentTarget)}
    >
      <span>{t("Leftover processes · Reap", "遗留进程 · Reap")}</span>
      <span aria-hidden="true">{side === "left" ? "‹" : "›"}</span>
    </button>
  );
}

/**
 * The side panel beside the popover. It renders whatever the popover points
 * at, then reports its height; the app shows the window only after that, so
 * it never flashes the previous section.
 */
export function Flyout({ state }: { state: UiState | null }) {
  const t = useT();
  const [payload, setPayload] = useState<FlyoutPayload | null>(null);
  const [side, setSide] = useState("left");
  const [range, setRange] = useState<Range>("24h");
  const [openKey, setOpenKey] = useState(0);
  const inner = useRef<HTMLDivElement>(null);
  const { toast, notify } = useToast();
  const now = useNow(30_000);
  const catalog = useCatalog();

  useEffect(() => {
    if (!isTauri()) return;
    api.flyoutCurrent().then(setPayload).catch(() => {});
    const unlisten = api.onFlyout((p) => {
      setPayload(p);
      if (p.target) setOpenKey((k) => k + 1);
      else setRange("24h");
    });
    return () => {
      unlisten.then((f) => f()).catch(() => {});
    };
  }, []);

  const report = () => {
    const h = inner.current?.offsetHeight ?? 0;
    if (!isTauri() || !payload?.target || h === 0) return;
    api
      .flyoutResize(h)
      .then((s) => s && setSide(s))
      .catch(() => {});
  };
  // Every new target reports right away (the height may be unchanged, so the
  // observer alone wouldn't fire); later changes come from the observer.
  useLayoutEffect(report, [payload]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (!inner.current) return;
    const ro = new ResizeObserver(report);
    ro.observe(inner.current);
    return () => ro.disconnect();
  });

  const target = payload?.target ?? null;
  const entry = target?.kind === "provider" ? state?.providers.find((e) => entryId(e) === target.id) : undefined;
  useEffect(() => {
    if (state && target?.kind === "provider" && !entry) api.flyoutHide().catch(() => {});
  }, [state, target, entry]);

  let body = null;
  if (state && target?.kind === "usage") {
    body = (
      <>
        <h2 className="pt-3 text-[15px] font-semibold">{t("Local usage", "本地用量")}</h2>
        <p className="mt-0.5 text-[11px] text-label-2">{t("What your local agents would cost at API prices", "本地 Agent 按 API 价格折算的花费")}</p>
        <UsagePanel report={state.report} providers={state.providers} range={range} onRange={setRange} now={now} openKey={openKey} order={0} />
      </>
    );
  } else if (state && entry) {
    body = <ProviderDetail entry={entry} brand={state.brands[entry.key]} insights={state.insights} report={state.report} catalog={catalog} now={now} onNotice={notify} />;
  }

  return (
    <div data-open="true" data-side={side} className="relative h-full overflow-y-auto [scrollbar-width:none]">
      <div ref={inner} className="px-4 pb-3">
        {body && (
          <div key={target ? `${target.kind}:${target.id}` : ""} className="tb-fly">
            {isTauri() && <CleanupEntry side={side} />}
            {body}
          </div>
        )}
      </div>
      <Toast toast={toast} />
    </div>
  );
}
