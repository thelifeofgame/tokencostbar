import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, isTauri, type Prefs, type UiState } from "../lib/api";
import { useCatalog } from "../lib/hooks";
import { useT } from "../lib/i18n";
import { useStatusText } from "../lib/status";
import { Button, Group, Row, Select, Toggle } from "../components/Form";
import { FixButtons } from "../components/QuotaList";
import { Toast, useToast } from "../App";

export function Onboarding({ state, setState }: { state: UiState | null; setState: (s: UiState) => void }) {
  const t = useT();
  const st = useStatusText();
  const [step, setStep] = useState(0);
  const [autostart, setAutostart] = useState<boolean | null>(null);
  const { toast, notify } = useToast();
  const catalog = useCatalog();
  useEffect(() => {
    api.getAutostart().then(setAutostart).catch(() => setAutostart(null));
  }, []);
  if (!state) return null;

  const update = async (fn: (p: Prefs) => void) => {
    const next = structuredClone(state.prefs);
    fn(next);
    try {
      setState(await api.setPrefs(next));
      return true;
    } catch (e) {
      notify(String(e));
      return false;
    }
  };
  const finish = async () => {
    const saved = await update((p) => void (p.onboarded = true));
    if (saved && isTauri()) {
      try {
        await getCurrentWindow().close();
      } catch (e) {
        notify(String(e));
      }
    }
  };

  const found = state.providers;
  const connected = found.filter((e) => e.status === "ok" || e.windows.length > 0);
  const signIn = found.filter((e) => e.status === "auth_required" && e.windows.length === 0);
  const missing = (catalog?.providers ?? []).filter((m) => m.category === "subscription" && !found.some((e) => e.key === m.key));

  const steps = [
    <div key="0" className="space-y-4">
      <h1 className="text-[22px] font-semibold tracking-tight">{t("Every AI coding limit, in your menu bar", "所有 AI 编程额度，都在菜单栏")}</h1>
      <p className="text-[13px] leading-relaxed text-label-2">
        {t(
          "TokenBar shows how much of each subscription you have left, warns you before you run out, and keeps a history of what your local agents cost at API prices.",
          "TokenBar 会显示每个订阅还剩多少额度，在用完前提醒你，并按 API 价格记录本地 Agent 的花费历史。",
        )}
      </p>
      <ul className="space-y-2 text-[12.5px]">
        {[
          t("Reuses the sign-ins your tools already have. No new accounts.", "直接复用各工具已有的登录，不需要新账号。"),
          t("Reads token counts from local logs. Prompts and code never leave your machine.", "只从本地日志读 token 数，提示词和代码不会离开你的电脑。"),
          t("Keys you add live in the system keychain.", "你添加的 key 保存在系统钥匙串里。"),
        ].map((x) => (
          <li key={x} className="flex gap-2">
            <span className="mt-1.5 size-1.5 shrink-0 rounded-full bg-accent" />
            {x}
          </li>
        ))}
      </ul>
    </div>,

    <div key="1" className="space-y-4">
      <h1 className="text-[18px] font-semibold">{t("What TokenBar found", "TokenBar 发现了这些工具")}</h1>
      {state.refreshing && <p className="text-[12px] text-label-2">{t("Still checking…", "还在检查…")}</p>}
      <Group title={t("Connected", "已连接")}>
        {connected.length === 0 ? (
          <Row label={<span className="text-label-3">{t("Nothing connected yet", "还没有连接")}</span>} />
        ) : (
          connected.map((e) => (
            <Row key={e.key + (e.account ?? "")} label={e.displayName + (e.account ? ` (${e.account})` : "")}>
              {e.planName}
            </Row>
          ))
        )}
      </Group>
      {signIn.length > 0 && (
        <Group title={t("Needs sign-in", "需要登录")}>
          {signIn.map((e) => (
            <div key={e.key} className="px-3 py-2 text-[12.5px]">
              {e.displayName}
              <p className="text-[11px] text-label-3">{e.statusMessage && st(e.statusMessage)}</p>
              <FixButtons fixes={catalog?.providers.find((m) => m.key === e.key)?.fixes ?? []} onNotice={notify} />
            </div>
          ))}
        </Group>
      )}
      {missing.length > 0 && (
        <p className="text-[11.5px] leading-relaxed text-label-3">
          {t("Also supported: ", "还支持：")}
          {missing.map((m) => m.name).join(", ")}
          {t(". Sign in to any of them and they appear automatically; API-key and browser-session providers are set up in Settings.", "。登录后会自动出现；需要 API key 或浏览器登录的服务商在设置里配置。")}
        </p>
      )}
    </div>,

    <div key="2" className="space-y-4">
      <h1 className="text-[18px] font-semibold">{t("A few preferences", "几个偏好设置")}</h1>
      <Group>
        <Row label={t("Language", "语言")}>
          <Select
            label={t("Language", "语言")}
            value={state.prefs.language}
            options={[
              { value: "system", label: t("Follow system", "跟随系统") },
              { value: "zh-CN", label: "简体中文" },
              { value: "en", label: "English" },
            ]}
            onChange={(v) => update((p) => void (p.language = v))}
          />
        </Row>
        <Row label={t("Menu bar shows", "菜单栏显示")} hint={t("More choices in Settings › Menu bar", "更多组合可在 设置 › 菜单栏 里调整")}>
          <Select
            label={t("Menu bar shows", "菜单栏显示")}
            value={`${state.prefs.tray.icon}${state.prefs.tray.percent ? "+percent" : ""}`}
            options={[
              { value: "meter+percent", label: t("Meter and percent", "仪表和百分比") },
              { value: "meter", label: t("A meter", "仪表") },
              { value: "ring+percent", label: t("Ring and percent", "环形和百分比") },
              { value: "none+percent", label: t("Percent", "百分比") },
            ]}
            onChange={(v) =>
              update((p) => {
                const [icon, percent] = v.split("+");
                p.tray.icon = icon as Prefs["tray"]["icon"];
                p.tray.percent = percent === "percent";
              })
            }
          />
        </Row>
        <Row label={t("Warn me at 20% and 5% left", "剩余 20% 和 5% 时提醒我")}>
          <Toggle label={t("Notifications", "通知")} checked={state.prefs.notifications.enabled} onChange={(v) => update((p) => void (p.notifications.enabled = v))} />
        </Row>
        <Row label={t("Launch at login", "开机自动启动")}>
          {autostart != null && (
            <Toggle
              label={t("Launch at login", "开机自动启动")}
              checked={autostart}
              onChange={async (v) => {
                try {
                  setAutostart(await api.setAutostart(v));
                } catch (e) {
                  notify(String(e));
                }
              }}
            />
          )}
        </Row>
      </Group>
      <p className="text-[11.5px] text-label-3">
        {t("Open TokenBar any time with", "随时可用快捷键打开 TokenBar：")}{" "}
        <kbd className="rounded bg-fill-2 px-1.5 py-0.5 font-mono text-[11px] text-label">{state.prefs.hotkey ?? "—"}</kbd>
      </p>
    </div>,
  ];

  return (
    <div className="relative flex h-full flex-col px-8 pb-6 pt-8">
      <div className="mb-6 flex gap-1.5" aria-hidden>
        {steps.map((_, i) => (
          <span key={i} className={`h-1 flex-1 rounded-full transition-colors duration-300 ${i <= step ? "bg-accent" : "bg-fill-2"}`} />
        ))}
      </div>
      <main className="tb-scroll min-h-0 flex-1">
        <div key={step} className="animate-[tb-rise_320ms_var(--ease-out)]">
          {steps[step]}
        </div>
      </main>
      <footer className="flex shrink-0 items-center justify-between pt-4">
        <Button tone="quiet" onClick={() => (step === 0 ? finish() : setStep(step - 1))}>
          {step === 0 ? t("Skip", "跳过") : t("Back", "上一步")}
        </Button>
        <Button tone="primary" onClick={() => (step === steps.length - 1 ? finish() : setStep(step + 1))}>
          {step === steps.length - 1 ? t("Done", "完成") : t("Continue", "继续")}
        </Button>
      </footer>
      <Toast toast={toast} />
    </div>
  );
}
