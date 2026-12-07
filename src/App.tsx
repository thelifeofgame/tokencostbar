import { useEffect, useRef, useState, type CSSProperties, type ReactNode, type RefObject } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, entryId, isTauri, type FlyoutTarget, type UiState } from "./lib/api";
import { useCatalog, useNow } from "./lib/hooks";
import { useT } from "./lib/i18n";
import { formatAgo } from "./lib/summary";
import { needsSignIn, QuotaList, type FlyHandlers } from "./components/QuotaList";
import { UsageSummaryRow } from "./components/UsagePanel";
import { ChartIcon, CheckIcon, DownloadIcon, ExternalIcon, GearIcon, RefreshIcon } from "./components/Icons";

/** `open` flips with window focus so the CSS opening sequence replays on every show. */
function usePopoverOpen(onShow: () => void) {
  const [open, setOpen] = useState(() => !isTauri());
  const [openKey, setOpenKey] = useState(0);
  useEffect(() => {
    if (!isTauri()) return;
    const show = () => {
      setOpen(true);
      setOpenKey((k) => k + 1);
      onShow();
    };
    const unlisten = getCurrentWindow().onFocusChanged(({ payload: focused }) => (focused ? show() : setOpen(false)));
    // Safety net: never leave a visible window blank if a focus event goes missing.
    const onVisible = () => document.visibilityState === "visible" && setOpen(true);
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      unlisten.then((f) => f());
      document.removeEventListener("visibilitychange", onVisible);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return { open, openKey, reveal: () => setOpen(true) };
}

export function useToast() {
  const [toast, setToast] = useState<{ id: number; text: string; leaving: boolean } | null>(null);
  useEffect(() => {
    if (!toast) return;
    const id = toast.leaving
      ? setTimeout(() => setToast(null), 240)
      : setTimeout(() => setToast((t) => t && { ...t, leaving: true }), 4000);
    return () => clearTimeout(id);
  }, [toast]);
  return { toast, notify: (text: string) => setToast({ id: Date.now(), text, leaving: false }) };
}

export function Toast({ toast }: { toast: { id: number; text: string; leaving: boolean } | null }) {
  if (!toast) return null;
  return (
    <div className="pointer-events-none absolute inset-x-4 bottom-3 z-20 flex justify-center">
      <p
        key={toast.id}
        data-leaving={toast.leaving}
        role="status"
        className="tb-toast max-w-full truncate rounded-full bg-neutral-900/90 px-3.5 py-1.5 text-[11.5px] text-white shadow-lg backdrop-blur dark:bg-white/90 dark:text-neutral-900"
        title={toast.text}
      >
        {toast.text}
      </p>
    </div>
  );
}

const flyKey = (target: FlyoutTarget) => (target.kind === "usage" ? "usage" : target.id);

/**
 * Submenu-style side flyout: hover a row to open it (switching rows is
 * instant once one is open), click to pin, and the app hides it once the
 * pointer has left both the row and the flyout.
 */
function useFlyout(open: boolean): FlyHandlers & { show: (t: FlyoutTarget, el: HTMLElement, pinned: boolean) => void; close: () => void; pinned: boolean } {
  const [active, setActive] = useState<{ key: string; pinned: boolean } | null>(null);
  const activeRef = useRef(active);
  activeRef.current = active;
  const timer = useRef<number | undefined>(undefined);

  const show = (target: FlyoutTarget, el: HTMLElement, pinned: boolean) => {
    window.clearTimeout(timer.current);
    setActive({ key: flyKey(target), pinned });
    api.flyoutShow(target, el.getBoundingClientRect().top, pinned).catch(() => {});
  };
  const close = () => {
    window.clearTimeout(timer.current);
    if (activeRef.current) api.flyoutHide().catch(() => {});
    setActive(null);
  };

  useEffect(() => {
    if (!isTauri()) return;
    const unlisten = api.onFlyout((p) => {
      if (!p.target) setActive(null);
    });
    return () => {
      unlisten.then((f) => f()).catch(() => {});
    };
  }, []);
  useEffect(() => {
    if (!open) {
      window.clearTimeout(timer.current);
      setActive(null);
    }
  }, [open]);

  return {
    activeId: active?.key ?? null,
    pinned: active?.pinned ?? false,
    show,
    close,
    enter: (target, el) => {
      if (!isTauri()) return;
      window.clearTimeout(timer.current);
      const cur = activeRef.current;
      if (cur?.pinned && cur.key === flyKey(target)) return;
      timer.current = window.setTimeout(() => show(target, el, false), cur ? 40 : 150);
    },
    leave: () => {
      window.clearTimeout(timer.current);
      if (activeRef.current && !activeRef.current.pinned) api.flyoutLeave().catch(() => {});
    },
    toggle: (target, el) => {
      if (!isTauri()) return;
      const cur = activeRef.current;
      if (cur?.pinned && cur.key === flyKey(target)) close();
      else show(target, el, true);
    },
  };
}

/** The popover window follows its content's height (bounded in Rust). */
function useAutoHeight(parts: RefObject<HTMLElement | null>[]) {
  useEffect(() => {
    if (!isTauri()) return;
    let raf = 0;
    let last = 0;
    const measure = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => {
        const h = Math.ceil(parts.reduce((sum, r) => sum + (r.current?.offsetHeight ?? 0), 0));
        if (h > 0 && Math.abs(h - last) >= 1) {
          last = h;
          api.popoverResize(h).catch(() => {});
        }
      });
    };
    const ro = new ResizeObserver(measure);
    parts.forEach((r) => r.current && ro.observe(r.current));
    measure();
    return () => {
      ro.disconnect();
      cancelAnimationFrame(raf);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
}

function IconButton({ label, onClick, disabled, children }: { label: string; onClick: () => void; disabled?: boolean; children: ReactNode }) {
  return (
    <button
      onClick={onClick}
      disabled={disabled}
      title={label}
      aria-label={label}
      className="tb-press grid size-7 place-items-center rounded-full text-label-2 hover:bg-fill-2 hover:text-label disabled:hover:bg-transparent"
    >
      {children}
    </button>
  );
}

function Skeleton() {
  return (
    <div className="space-y-4 py-3" aria-label="Loading">
      {[0, 1, 2].map((i) => (
        <div key={i} className="animate-pulse space-y-2">
          <div className="h-3 w-28 rounded bg-fill-2" />
          <div className="h-1.5 rounded-full bg-fill-2" />
        </div>
      ))}
    </div>
  );
}

export default function App({ state, setState }: { state: UiState | null; setState: (s: UiState) => void }) {
  const t = useT();
  const [focusId, setFocusId] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [refreshed, setRefreshed] = useState(false);
  const { toast, notify } = useToast();
  const { open, openKey, reveal } = usePopoverOpen(() => setFocusId(null));
  const fly = useFlyout(open);
  const now = useNow(30_000);
  const catalog = useCatalog();
  const headerRef = useRef<HTMLElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const footerRef = useRef<HTMLElement>(null);
  useAutoHeight([headerRef, contentRef, footerRef]);

  const entries = state?.providers ?? [];
  const onMac = state ? state.platform === "macos" : true;

  useEffect(() => {
    if (!refreshed) return;
    const id = setTimeout(() => setRefreshed(false), 1400);
    return () => clearTimeout(id);
  }, [refreshed]);

  // A click on a per-provider status item highlights that provider.
  useEffect(() => {
    if (!isTauri()) return;
    const unlisten = api.onFocusProvider((id) => {
      setFocusId(id);
      requestAnimationFrame(() => document.querySelector(`[data-entry="${CSS.escape(id)}"]`)?.scrollIntoView({ block: "nearest" }));
    });
    return () => {
      unlisten.then((f) => f()).catch(() => {});
    };
  }, []);

  const refresh = async () => {
    setRefreshing(true);
    try {
      setState(await api.refresh());
      setRefreshed(true);
    } catch (e) {
      notify(t(`Refresh failed: ${e}`, `刷新失败：${e}`));
    } finally {
      setRefreshing(false);
    }
  };

  const exportJson = async () => {
    try {
      const path = await api.exportSnapshot();
      notify(t(`Saved ${path.split(/[\\/]/).pop()} to Downloads`, `已保存 ${path.split(/[\\/]/).pop()} 到下载文件夹`));
    } catch (e) {
      notify(t(`Couldn't save the snapshot: ${e}`, `保存失败：${e}`));
    }
  };

  // Keyboard: ⌘R refresh, ⌘, settings, ⌘U usage, ↑↓ rows, → or ↩ opens the flyout, ← closes it, Esc closes.
  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      const mod = ev.metaKey || ev.ctrlKey;
      const ids = [...entries.filter((e) => !needsSignIn(e)).map(entryId), "usage"];
      const rowOf = (id: string) => document.querySelector<HTMLElement>(`[data-entry="${CSS.escape(id)}"]`);
      const targetOf = (id: string): FlyoutTarget => (id === "usage" ? { kind: "usage", id: null } : { kind: "provider", id });
      if (mod && ev.key.toLowerCase() === "r") {
        ev.preventDefault();
        if (!refreshing) refresh();
      } else if (mod && ev.key === ",") {
        ev.preventDefault();
        api.openWindow("settings");
      } else if (mod && ev.key.toLowerCase() === "u") {
        ev.preventDefault();
        api.openWindow("usage");
      } else if (!mod && (ev.key === "ArrowDown" || ev.key === "ArrowUp") && state) {
        ev.preventDefault();
        const i = focusId ? ids.indexOf(focusId) : -1;
        const next = ev.key === "ArrowDown" ? ids[(i + 1) % ids.length] : ids[i <= 0 ? ids.length - 1 : i - 1];
        setFocusId(next);
        const row = rowOf(next);
        row?.scrollIntoView({ block: "nearest" });
        // Moving through rows with the flyout open keeps it following.
        if (row && fly.activeId) fly.show(targetOf(next), row, true);
      } else if ((ev.key === "ArrowRight" || ev.key === "Enter") && focusId) {
        const row = rowOf(focusId);
        if (row) fly.show(targetOf(focusId), row, true);
      } else if (ev.key === "ArrowLeft" && fly.activeId) {
        fly.close();
      } else if (ev.key === "Escape") {
        if (fly.activeId) fly.close();
        else if (isTauri()) getCurrentWindow().hide();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  return (
    <div data-open={open} data-refreshing={refreshing || state?.refreshing} onPointerEnter={open ? undefined : reveal} className="tb-pop flex h-full flex-col">
      <header ref={headerRef} className="flex h-12 shrink-0 items-center gap-2 px-4 pt-1">
        <div className="min-w-0 leading-tight">
          <h1 className="text-[13px] font-semibold">TokenBar</h1>
          <p className="text-[11px] text-label-2" aria-live="polite">
            {refreshing || state?.refreshing
              ? t("Refreshing…", "正在刷新…")
              : state
                ? t(`Updated ${formatAgo(state.lastRefreshAt, now, t)}`, `更新于${formatAgo(state.lastRefreshAt, now, t)}`)
                : t("Loading…", "加载中…")}
          </p>
        </div>
        <div className="ml-auto flex items-center gap-0.5">
          <IconButton label={t("Refresh now (⌘R)", "立即刷新（⌘R）")} onClick={refresh} disabled={refreshing}>
            {refreshed ? <CheckIcon size={15} /> : <RefreshIcon size={15} className={refreshing ? "tb-spin" : ""} />}
          </IconButton>
          <IconButton label={t("Usage & Spend (⌘U)", "用量与花费（⌘U）")} onClick={() => api.openWindow("usage")}>
            <ChartIcon size={15} />
          </IconButton>
          <IconButton label={t("Settings (⌘,)", "设置（⌘,）")} onClick={() => api.openWindow("settings")}>
            <GearIcon size={15} />
          </IconButton>
        </div>
      </header>

      <div className="relative min-h-0 flex-1">
        <main className="tb-scroll h-full px-4">
          <div ref={contentRef} className="pb-4">
            {!state ? (
              <Skeleton />
            ) : (
              <>
                {state.incidents.length > 0 && (
                  <div className="tb-stagger mb-1 mt-1 rounded-xl bg-fill px-3 py-2 text-[11.5px]" style={{ "--i": 0 } as CSSProperties}>
                    {state.incidents.slice(0, 2).map((i) => (
                      <button key={i.page + i.title} onClick={() => i.url && api.openUrl(i.url)} className="block w-full truncate text-left hover:underline">
                        <span className="mr-1.5 inline-block size-1.5 rounded-full align-middle" style={{ background: i.impact === "minor" ? "var(--warn)" : "var(--crit)" }} />
                        {i.title}
                      </button>
                    ))}
                  </div>
                )}
                <QuotaList
                  entries={entries}
                  insights={state.insights}
                  incidents={state.incidents}
                  brands={state.brands}
                  cookieBrowsers={Object.fromEntries(Object.entries(state.prefs.providers).map(([k, v]) => [k, v.cookieBrowser]))}
                  catalog={catalog}
                  report={state.report}
                  now={now}
                  openKey={openKey}
                  privacy={state.prefs.privacyMode}
                  focusId={focusId}
                  fly={fly}
                  onNotice={notify}
                />
                <div className="mt-1 h-px bg-sep" />
                <UsageSummaryRow report={state.report} now={now} openKey={openKey} order={entries.length + 1} focused={focusId === "usage"} fly={fly} />
              </>
            )}
          </div>
        </main>
        <Toast toast={toast} />
      </div>

      <footer ref={footerRef} className="shrink-0 border-t border-sep px-4 pb-3 pt-2.5">
        <div className="flex gap-2">
          <button
            onClick={() => api.openDashboard().catch((e) => notify(String(e)))}
            className="tb-press flex h-8 flex-1 items-center justify-center gap-1.5 rounded-lg bg-fill-2 text-[12px] font-medium hover:bg-[color-mix(in_srgb,var(--label)_15%,transparent)]"
          >
            {t("Open dashboard", "打开仪表盘")}
            <ExternalIcon size={13} className="text-label-2" />
          </button>
          <button
            onClick={exportJson}
            title={t("Save tokenbar-snapshot.json to Downloads, for browsers that block the local bridge", "保存 tokenbar-snapshot.json 到下载文件夹（浏览器无法访问本地桥接时用）")}
            className="tb-press flex h-8 items-center gap-1.5 rounded-lg bg-fill px-3 text-[12px] text-label-2 hover:bg-fill-2 hover:text-label"
          >
            <DownloadIcon size={13} />
            {t("Save JSON", "导出 JSON")}
          </button>
        </div>
        <p className="mt-2 flex items-center justify-center gap-1.5 text-[10.5px] text-label-3">
          {state && !state.bridgePort && <span className="size-1.5 rounded-full bg-crit" />}
          {state?.bridgePort
            ? t(`Local bridge on port ${state.bridgePort}. Nothing leaves this ${onMac ? "Mac" : "PC"}.`, `本地桥接端口 ${state.bridgePort}，数据不会离开这台电脑。`)
            : state
              ? t("Local bridge is off: ports 17420–17429 are busy", "本地桥接未启动：端口 17420–17429 都被占用")
              : " "}
        </p>
      </footer>
    </div>
  );
}
