import { useEffect, useRef, useState } from "react";
import { api, type Leftover } from "../lib/api";
import { useT } from "../lib/i18n";

const REAP_URL = "https://github.com/thelifeofgame/reap";

function memory(bytes: number) {
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
  return `${Math.round(bytes / 1024 ** 2)} MB`;
}

export function CleanupPanel() {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [side, setSide] = useState("left");
  const [rows, setRows] = useState<Leftover[] | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [ending, setEnding] = useState(false);
  const [message, setMessage] = useState<"changed" | "failed" | "scan" | "sent" | null>(null);
  const inner = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let mounted = true;
    const unlisten = api.onCleanupPanel(setOpen);
    unlisten.then(() => api.cleanupPanelCurrent())
      .then((value) => { if (mounted) setOpen(value); })
      .catch(() => {});
    return () => {
      mounted = false;
      unlisten.then((f) => f()).catch(() => {});
    };
  }, []);
  useEffect(() => {
    if (!open) {
      setSelected(null);
      setMessage(null);
      setRows(null);
      return;
    }
    let visible = true;
    let scanning = false;
    const scan = async () => {
      if (scanning) return;
      scanning = true;
      try {
        const current = await api.reapLeftovers();
        if (visible) setRows(current);
      } catch {
        if (visible) setMessage("scan");
      } finally {
        scanning = false;
      }
    };
    void scan();
    const timer = window.setInterval(scan, 5000);
    return () => {
      visible = false;
      window.clearInterval(timer);
    };
  }, [open]);
  useEffect(() => {
    const element = inner.current;
    if (!open || !element) return;
    const ro = new ResizeObserver(() => {
      api.cleanupPanelResize(element.offsetHeight).then((s) => s && setSide(s)).catch(() => {});
    });
    ro.observe(element);
    return () => ro.disconnect();
  }, [open]);

  const end = async (id: string) => {
    setEnding(true);
    try {
      await api.reapEnd(id);
      setMessage("sent");
    } catch (err) {
      setMessage(err === "changed" ? "changed" : "failed");
    } finally {
      setSelected(null);
      setEnding(false);
      api.reapLeftovers().then(setRows).catch(() => {});
    }
  };
  const messages = {
    changed: t("This process is no longer a verified leftover.", "此进程已退出或不再符合遗留进程条件。"),
    failed: t("Could not end this process.", "无法结束此进程。"),
    scan: t("Could not scan local processes.", "无法扫描本机进程。"),
    sent: t("Stop requested.", "已请求进程停止。"),
  };

  return (
    <div data-open="true" data-side={side} className="h-full overflow-y-auto [scrollbar-width:none]">
      <div ref={inner} className="space-y-3 p-4">
        <header className="flex items-center justify-between gap-3">
          <h2 className="text-[14px] font-semibold">{t("Leftover processes", "遗留进程")}</h2>
          <button className="rounded-lg px-2 py-1 text-[11px] text-label-2 hover:bg-fill" onClick={() => api.cleanupPanelHide().catch(() => {})}>
            {t("Close", "关闭")}
          </button>
        </header>
        <p className="text-[11px] text-label-2">
          {t("Workers that outlived an agent session TokenBar observed on this computer.", "TokenBar 运行期间观察到的 Agent 会话结束后，仍在本机运行的进程。")}
        </p>
        {message && <p role="status" className="text-[11px] text-label-2">{messages[message]}</p>}
        {rows === null && message !== "scan" && <p className="text-[11px] text-label-2">{t("Scanning…", "扫描中…")}</p>}
        {rows?.length === 0 && <p className="rounded-xl bg-fill px-3 py-2.5 text-[12px]">{t("No verified leftovers", "没有发现可确认的遗留进程")}</p>}
        {rows && rows.length > 0 && (
          <ul className="divide-y divide-sep rounded-xl bg-fill">
            {rows.map((row) => (
              <li key={row.id} className="px-3 py-2.5">
                <div className="flex items-center justify-between gap-2">
                  <div className="min-w-0">
                    <div className="truncate text-[12px] font-medium">{row.name}</div>
                    <div className="text-[10.5px] tabular-nums text-label-2">{row.agent} · PID {row.pid} · {memory(row.memory)}</div>
                  </div>
                  {selected !== row.id && (
                    <button disabled={ending} className="shrink-0 rounded-lg bg-fill-2 px-2 py-1 text-[11px] hover:bg-fill disabled:opacity-50" onClick={() => { setMessage(null); setSelected(row.id); }}>
                      {t("End", "结束")}
                    </button>
                  )}
                </div>
                {selected === row.id && (
                  <div className="mt-2 space-y-2">
                    <p className="text-[11px] text-label-2">{t("The process may be force-closed. Unfinished work may be lost.", "进程可能会被强制结束，未完成的工作可能丢失。")}</p>
                    <div className="flex justify-end gap-2">
                      <button disabled={ending} className="rounded-lg px-2 py-1 text-[11px] hover:bg-fill" onClick={() => setSelected(null)}>{t("Cancel", "取消")}</button>
                      <button disabled={ending} className="rounded-lg bg-fill-2 px-2 py-1 text-[11px] text-crit hover:bg-fill disabled:opacity-50" onClick={() => void end(row.id)}>
                        {t("Confirm end", "确认结束")}
                      </button>
                    </div>
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}
        <button className="text-[11px] text-accent hover:underline" onClick={() => api.openUrl(REAP_URL).catch(() => {})}>
          {t("Reap for more cleanup options ↗", "去 Reap 查看更多清理选项 ↗")}
        </button>
      </div>
    </div>
  );
}
