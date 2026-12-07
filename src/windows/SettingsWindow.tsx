import { useEffect, useState } from "react";
import { api, entryId, type Prefs, type TrayPrefs, type UiState } from "../lib/api";
import { useCatalog } from "../lib/hooks";
import { useT } from "../lib/i18n";
import { formatAgo } from "../lib/summary";
import { Button, Group, parseList, Row, Select, TextField, Toggle } from "../components/Form";
import { AccountsSection, CustomSection, HooksSection, PricesSection, ProvidersSection } from "./SettingsProviders";
import { Toast, useToast } from "../App";

type Section = "general" | "menubar" | "notifications" | "providers" | "accounts" | "custom" | "hooks" | "prices" | "privacy" | "advanced";

export type Update = (fn: (p: Prefs) => void) => Promise<void>;

export function SettingsWindow({ state, setState }: { state: UiState | null; setState: (s: UiState) => void }) {
  const t = useT();
  const [section, setSection] = useState<Section>(() => (location.hash.split("/")[1] as Section) || "general");
  const { toast, notify } = useToast();
  const catalog = useCatalog();

  if (!state) return <div className="p-6 text-[12px] text-label-2">{t("Loading…", "加载中…")}</div>;

  const update: Update = async (fn) => {
    const next: Prefs = structuredClone(state.prefs);
    fn(next);
    try {
      setState(await api.setPrefs(next));
    } catch (e) {
      notify(String(e));
    }
  };

  const nav: Array<[Section, string]> = [
    ["general", t("General", "通用")],
    ["menubar", t("Menu bar", "菜单栏")],
    ["notifications", t("Notifications", "通知")],
    ["providers", t("Providers", "服务商")],
    ["accounts", t("Accounts", "多账号")],
    ["custom", t("Custom providers", "自定义服务商")],
    ["hooks", t("Hooks", "Hooks")],
    ["prices", t("Model prices", "模型价格")],
    ["privacy", t("Privacy & data", "隐私与数据")],
    ["advanced", t("Advanced", "高级")],
  ];

  const props = { state, update, setState, notify, catalog };
  return (
    <div className="relative flex h-full">
      <nav className="tb-scroll w-48 shrink-0 border-r border-sep px-2 py-4" aria-label={t("Settings sections", "设置分区")}>
        {nav.map(([id, label]) => (
          <button
            key={id}
            onClick={() => setSection(id)}
            aria-current={section === id}
            className={`mb-0.5 block w-full rounded-lg px-3 py-1.5 text-left text-[12.5px] transition-colors ${
              section === id ? "bg-fill-2 font-medium text-label" : "text-label-2 hover:bg-fill hover:text-label"
            }`}
          >
            {label}
          </button>
        ))}
      </nav>
      <main className="tb-scroll min-w-0 flex-1 px-6 py-5">
        <div key={section} className="mx-auto max-w-[560px] animate-[tb-rise_260ms_var(--ease-out)] space-y-6">
          {section === "general" && <GeneralSection {...props} />}
          {section === "menubar" && <MenuBarSection {...props} />}
          {section === "notifications" && <NotificationsSection {...props} />}
          {section === "providers" && <ProvidersSection {...props} />}
          {section === "accounts" && <AccountsSection {...props} />}
          {section === "custom" && <CustomSection {...props} />}
          {section === "hooks" && <HooksSection {...props} />}
          {section === "prices" && <PricesSection {...props} />}
          {section === "privacy" && <PrivacySection {...props} />}
          {section === "advanced" && <AdvancedSection {...props} />}
        </div>
      </main>
      <Toast toast={toast} />
    </div>
  );
}

export type SectionProps = {
  state: UiState;
  update: Update;
  setState: (s: UiState) => void;
  notify: (m: string) => void;
  catalog: ReturnType<typeof useCatalog>;
};

function GeneralSection({ state, update, notify }: SectionProps) {
  const t = useT();
  const p = state.prefs;
  const [autostart, setAutostart] = useState<boolean | null>(null);
  useEffect(() => {
    api.getAutostart().then(setAutostart).catch(() => setAutostart(null));
  }, []);
  return (
    <>
      <Group title={t("General", "通用")}>
        <Row label={t("Language", "语言")}>
          <Select
            label={t("Language", "语言")}
            value={p.language}
            options={[
              { value: "system", label: t("Follow system", "跟随系统") },
              { value: "zh-CN", label: "简体中文" },
              { value: "en", label: "English" },
            ]}
            onChange={(v) => update((x) => void (x.language = v))}
          />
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
        <Row
          label={t("Global shortcut", "全局快捷键")}
          hint={t("Opens TokenBar from anywhere. Format: Alt+Super+T, Ctrl+Shift+U. Leave empty to turn off.", "在任何地方打开 TokenBar。格式：Alt+Super+T、Ctrl+Shift+U，留空则关闭。")}
        >
          <TextField
            label={t("Global shortcut", "全局快捷键")}
            value={p.hotkey ?? ""}
            placeholder={t("Off", "关闭")}
            width="w-36"
            mono
            onCommit={(v) => update((x) => void (x.hotkey = v.trim() || null))}
          />
        </Row>
      </Group>

      <Group
        title={t("Refresh", "刷新")}
        footnote={t(
          "Adaptive checks every 2 minutes while an agent is writing logs or the popover was just opened, and every 10 minutes when idle. Providers that fail back off automatically.",
          "自适应：Agent 正在写日志或刚打开弹窗时每 2 分钟刷新一次，空闲时每 10 分钟一次。请求失败的服务商会自动退避。",
        )}
      >
        <Row label={t("Live quota refresh", "实时额度刷新")}>
          <Select
            label={t("Refresh mode", "刷新模式")}
            value={p.refreshMode}
            options={[
              { value: "adaptive", label: t("Adaptive", "自适应") },
              { value: "fixed", label: t("Fixed interval", "固定间隔") },
              { value: "manual", label: t("Manual only", "仅手动") },
            ]}
            onChange={(v) => update((x) => void (x.refreshMode = v))}
          />
          {p.refreshMode === "fixed" && (
            <Select
              label={t("Interval", "间隔")}
              value={String(p.refreshMinutes)}
              options={[1, 2, 5, 15, 30].map((m) => ({ value: String(m), label: t(`${m} min`, `${m} 分钟`) }))}
              onChange={(v) => update((x) => void (x.refreshMinutes = Number(v)))}
            />
          )}
        </Row>
        <Row label={t("Last refresh", "上次刷新")}>{formatAgo(state.lastRefreshAt, new Date(), t)}</Row>
      </Group>
    </>
  );
}

/** What the menu bar would look like with these (unsaved) settings, on a light and a dark bar. */
function TrayPreview({ tray, providers }: { tray: TrayPrefs; providers: UiState["providers"] }) {
  const t = useT();
  const [shots, setShots] = useState<Array<{ images: string[]; template: boolean }> | null>(null);
  useEffect(() => {
    let live = true;
    Promise.all([api.trayPreview(tray, false), api.trayPreview(tray, true)])
      .then((r) => live && setShots(r))
      .catch(() => live && setShots(null));
    return () => {
      live = false;
    };
  }, [tray, providers]);
  if (!shots) return null;
  return (
    <div className="overflow-hidden rounded-xl border border-sep" aria-label={t("Menu bar preview", "菜单栏预览")}>
      {shots.map((shot, dark) => (
        <div
          key={dark}
          className="flex h-[30px] items-center justify-end gap-2.5 px-3"
          style={{ background: dark ? "#2a2a2c" : "#f1f1f1" }}
        >
          <span className="mr-auto text-[10.5px]" style={{ color: dark ? "rgb(255 255 255 / 0.45)" : "rgb(0 0 0 / 0.4)" }}>
            {dark ? t("Dark menu bar", "深色菜单栏") : t("Light menu bar", "浅色菜单栏")}
          </span>
          {shot.images.map((src, i) => (
            <img
              key={i}
              src={src}
              alt=""
              className="h-[18px] w-auto"
              // Template images are tinted by the system: black on light bars, white on dark ones.
              style={shot.template ? { filter: dark ? "invert(1)" : "none", opacity: 0.88 } : undefined}
            />
          ))}
        </div>
      ))}
    </div>
  );
}

function MenuBarSection({ state, update }: SectionProps) {
  const t = useT();
  const p = state.prefs;
  const tray = p.tray;
  const onMac = state.platform === "macos";
  const choices = state.providers.filter((e) => e.windows.length > 0);
  const setTray = (fn: (x: TrayPrefs) => void) => update((x) => fn(x.tray));
  const toggles: Array<[keyof TrayPrefs, string, string]> = [
    ["percent", t("Percent left", "剩余百分比"), t("Of the reference window", "取「参考周期」")],
    ["label", t("Provider initials", "服务商缩写"), t("GPT for ChatGPT, CL for Claude…", "如 ChatGPT 显示 GPT、Claude 显示 CL")],
    ["countdown", t("Time to reset", "重置倒计时"), t("Compact, like 3h or 19m", "简写，如 3h、19m")],
    ["todaySpend", t("Today's spend", "今日花费"), t("Local agents at API prices", "本地 Agent 按 API 价折算")],
    ["balance", t("Balance", "余额"), t("Prepaid balance left on gateways such as Sub2API or OpenRouter", "Sub2API、OpenRouter 等网关的剩余余额")],
  ];

  return (
    <>
      <TrayPreview tray={tray} providers={state.providers} />

      <Group
        title={t("What to show", "显示内容")}
        footnote={
          onMac
            ? t(
                "The meter's top bar is the shortest window (usually 5 hours), the bottom bar the longest. Everything dims when data is stale, and a dot appears during a provider incident.",
                "仪表上面一条是最短的周期（通常是 5 小时），下面一条是最长的周期。数据过期时整体变暗，服务商出故障时右上角出现小圆点。",
              )
            : t(
                "Windows tray icons are square, so they show the first provider's icon (or its percent with no icon). The tooltip lists everything.",
                "Windows 托盘图标是正方形的，只显示第一个服务商的图标（不选图标时显示百分比）。鼠标悬停提示里有完整信息。",
              )
        }
      >
        <Row label={t("Icon", "图标")}>
          <Select
            label={t("Icon", "图标")}
            value={tray.icon}
            options={[
              { value: "meter", label: t("Two-bar meter", "双条仪表") },
              { value: "ring", label: t("Ring", "环形") },
              { value: "none", label: t("None", "不显示") },
            ]}
            onChange={(v) => setTray((x) => void (x.icon = v))}
          />
        </Row>
        <Row
          label={t("Reference window", "参考周期")}
          hint={t("The ring, percent and countdown all describe this window", "圆环、百分比和倒计时都取这个周期")}
        >
          <Select
            label={t("Reference window", "参考周期")}
            value={tray.window}
            options={[
              { value: "tightest", label: t("Least left", "剩余最少的") },
              { value: "short", label: t("Shortest (e.g. 5 hours)", "短周期（如 5 小时）") },
              { value: "long", label: t("Longest (e.g. weekly)", "长周期（如每周）") },
            ]}
            onChange={(v) => setTray((x) => void (x.window = v))}
          />
        </Row>
        {onMac &&
          toggles.map(([key, label, hint]) => (
            <Row key={key} label={label} hint={hint}>
              <Toggle label={label} checked={tray[key] as boolean} onChange={(v) => setTray((x) => void ((x[key] as boolean) = v))} />
            </Row>
          ))}
        {onMac && (
          <Row label={t("Layout", "排版")} hint={t("Two lines fit two providers in the space of one", "两行排版可以在一个位置放下两个服务商")}>
            <Select
              label={t("Layout", "排版")}
              value={tray.layout}
              options={[
                { value: "inline", label: t("One line", "单行") },
                { value: "stacked", label: t("Two lines", "上下两行") },
              ]}
              onChange={(v) => setTray((x) => void (x.layout = v))}
            />
          </Row>
        )}
        <Row
          label={t("Color", "颜色")}
          hint={
            tray.color === "brand"
              ? t("Initials in each provider's color; meters still turn orange at 25% and red at 10%", "缩写用服务商品牌色；仪表仍是低于 25% 变橙、低于 10% 变红")
              : t("Color by level turns meters orange at 25% and red at 10%", "按余量着色：低于 25% 变橙色，低于 10% 变红色")
          }
        >
          <Select
            label={t("Color", "颜色")}
            value={tray.color}
            options={[
              { value: "mono", label: t("Match the menu bar", "跟随菜单栏") },
              { value: "level", label: t("Color by level", "按余量着色") },
              ...(onMac ? [{ value: "brand" as const, label: t("Brand colors", "品牌色") }] : []),
            ]}
            onChange={(v) => setTray((x) => void (x.color = v))}
          />
        </Row>
      </Group>

      <Group
        title={t("Providers", "服务商")}
        footnote={t(
          "Pick up to three, in the order they should appear. With none picked, the menu bar follows whichever provider has the least left.",
          "最多选三个，按选择顺序排列。都不选时，菜单栏自动显示剩余额度最少的服务商。",
        )}
      >
        <Row label={t("Status items", "图标数量")} hint={t("One item for everything, or one per provider", "所有服务商共用一个，或每个服务商一个")}>
          <Select
            label={t("Status items", "图标数量")}
            value={tray.mode}
            options={[
              { value: "merged", label: t("One item", "一个") },
              { value: "perProvider", label: t("One per provider", "每个服务商一个") },
            ]}
            onChange={(v) => setTray((x) => void (x.mode = v))}
          />
        </Row>
        {choices.length === 0 ? (
          <Row label={<span className="text-label-3">{t("No provider reports a quota yet", "还没有服务商返回额度")}</span>} />
        ) : (
          choices.map((e) => {
            const id = entryId(e);
            const pos = tray.providers.indexOf(id);
            const full = tray.providers.length >= 3 && pos < 0;
            const name = e.displayName + (e.account ? ` (${e.account})` : "");
            return (
              <Row
                key={id}
                label={
                  <span className="flex items-center gap-2">
                    <span
                      className={`grid size-4 place-items-center rounded-full text-[10px] font-semibold tabular-nums ${pos >= 0 ? "bg-accent text-white" : "bg-fill-2 text-transparent"}`}
                      aria-hidden
                    >
                      {pos >= 0 ? pos + 1 : ""}
                    </span>
                    {name}
                  </span>
                }
                hint={full ? t("Three already picked", "已选满三个") : undefined}
              >
                <Toggle
                  label={name}
                  checked={pos >= 0}
                  onChange={(v) =>
                    !(v && full) &&
                    setTray((x) => {
                      x.providers = v ? [...x.providers.filter((p) => p !== id), id] : x.providers.filter((p) => p !== id);
                    })
                  }
                />
              </Row>
            );
          })
        )}
      </Group>
    </>
  );
}

function NotificationsSection({ state, update }: SectionProps) {
  const t = useT();
  const n = state.prefs.notifications;
  return (
    <>
      <Group title={t("Notifications", "通知")}>
        <Row label={t("Allow notifications", "允许通知")}>
          <Toggle label={t("Allow notifications", "允许通知")} checked={n.enabled} onChange={(v) => update((x) => void (x.notifications.enabled = v))} />
        </Row>
        <Row
          label={t("Warn when remaining quota falls to", "剩余额度低于以下比例时提醒")}
          hint={t("Percentages, separated by commas. Each fires once per window.", "百分比，用逗号分隔。每个周期每档只提醒一次。")}
        >
          <TextField
            label={t("Thresholds", "阈值")}
            value={n.thresholds.join(", ")}
            width="w-28"
            onCommit={(v) => update((x) => void (x.notifications.thresholds = parseList(v)))}
          />
          <span>%</span>
        </Row>
        <Row label={t("When a window resets", "额度重置时")}>
          <Toggle label={t("When a window resets", "额度重置时")} checked={n.onReset} onChange={(v) => update((x) => void (x.notifications.onReset = v))} />
        </Row>
        <Row label={t("When a sign-in expires or comes back", "登录失效或恢复时")}>
          <Toggle label={t("Sign-in changes", "登录变化")} checked={n.onAuthChange} onChange={(v) => update((x) => void (x.notifications.onAuthChange = v))} />
        </Row>
        <Row label={t("Provider incidents", "服务商故障")}>
          <Toggle label={t("Provider incidents", "服务商故障")} checked={n.onIncident} onChange={(v) => update((x) => void (x.notifications.onIncident = v))} />
        </Row>
      </Group>

      <Group
        title={t("Use it or lose it", "别浪费额度")}
        footnote={t("Reminds you when a weekly window is about to reset with a lot left.", "每周额度快重置、但还剩很多时提醒你。")}
      >
        <Row label={t("Remind before weekly resets", "每周重置前提醒")}>
          <Toggle
            label={t("Remind before weekly resets", "每周重置前提醒")}
            checked={n.unusedBeforeReset}
            onChange={(v) => update((x) => void (x.notifications.unusedBeforeReset = v))}
          />
        </Row>
        {n.unusedBeforeReset && (
          <Row label={t("When at least … left, … hours before reset", "重置前 N 小时仍剩至少 M%")}>
            <TextField label="%" type="number" value={String(n.unusedPercent)} width="w-16" onCommit={(v) => update((x) => void (x.notifications.unusedPercent = Number(v) || 40))} />
            <span>%</span>
            <TextField label={t("hours", "小时")} type="number" value={String(n.unusedHours)} width="w-16" onCommit={(v) => update((x) => void (x.notifications.unusedHours = Number(v) || 12))} />
            <span>{t("h", "小时")}</span>
          </Row>
        )}
      </Group>

      <Group title={t("Quiet hours", "勿扰时段")} footnote={t("No notifications in this local time range. Leave empty to turn off.", "这段本地时间内不发通知。留空则关闭。")}>
        <Row label={t("From … to …", "从 … 到 …")}>
          <TextField label={t("Start", "开始")} type="time" value={n.quietStart ?? ""} width="w-28" onCommit={(v) => update((x) => void (x.notifications.quietStart = v || null))} />
          <span>–</span>
          <TextField label={t("End", "结束")} type="time" value={n.quietEnd ?? ""} width="w-28" onCommit={(v) => update((x) => void (x.notifications.quietEnd = v || null))} />
        </Row>
      </Group>
    </>
  );
}

function PrivacySection({ state, update, setState, notify }: SectionProps) {
  const t = useT();
  const [confirm, setConfirm] = useState(false);
  return (
    <>
      <Group
        title={t("Privacy", "隐私")}
        footnote={t(
          "TokenBar reads token counts, model names, timestamps and working directories from local logs. Prompts and code are never stored or sent. Live quota requests go only to each provider's own servers.",
          "TokenBar 只从本地日志读取 token 数、模型名、时间和工作目录，从不保存或发送提示词和代码。实时额度请求只发往各服务商自己的服务器。",
        )}
      >
        <Row label={t("Hide account names", "隐藏账号名")} hint={t("For screenshots and screen sharing.", "截图或共享屏幕时使用。")}>
          <Toggle label={t("Hide account names", "隐藏账号名")} checked={state.prefs.privacyMode} onChange={(v) => update((x) => void (x.privacyMode = v))} />
        </Row>
        <Row label={t("Check provider status pages", "检查服务商状态页")} hint={t("Polls public status pages every 10 minutes.", "每 10 分钟查询一次公开状态页。")}>
          <Toggle label={t("Status pages", "状态页")} checked={state.prefs.statusPages} onChange={(v) => update((x) => void (x.statusPages = v))} />
        </Row>
      </Group>

      <Group title={t("Data", "数据")} footnote={t("Clearing removes TokenBar's history database. Your tools' own logs are not touched and will be read again.", "清空只删除 TokenBar 自己的历史数据库，不会动各工具的日志，之后会重新读取。")}>
        <Row label={t("Diagnostics", "诊断信息")} hint={t("Status of every provider, without secrets or account names.", "各服务商的状态，不含密钥和账号名。")}>
          <Button onClick={() => api.exportDiagnostics().then((p) => notify(t(`Saved ${p}`, `已保存 ${p}`))).catch((e) => notify(String(e)))}>
            {t("Export", "导出")}
          </Button>
        </Row>
        <Row label={t("Clear history", "清空历史")}>
          {confirm ? (
            <>
              <Button tone="quiet" onClick={() => setConfirm(false)}>
                {t("Cancel", "取消")}
              </Button>
              <Button
                tone="danger"
                onClick={async () => {
                  try {
                    setState(await api.clearData());
                    notify(t("History cleared", "历史已清空"));
                  } catch (e) {
                    notify(String(e));
                  }
                  setConfirm(false);
                }}
              >
                {t("Clear now", "确认清空")}
              </Button>
            </>
          ) : (
            <Button tone="danger" onClick={() => setConfirm(true)}>
              {t("Clear…", "清空…")}
            </Button>
          )}
        </Row>
      </Group>
    </>
  );
}

function AdvancedSection({ state, notify, catalog }: SectionProps) {
  const t = useT();
  const [cli, setCli] = useState<{ path: string; onPath: boolean } | null>(null);
  return (
    <>
      <Group
        title={t("Local bridge", "本地桥接")}
        footnote={t(
          "Read-only. Only tokencostsai.com and localhost:3000 can read it. Endpoints: /v1/snapshot, /v1/history, /v1/events.",
          "只读。只有 tokencostsai.com 和 localhost:3000 能访问。接口：/v1/snapshot、/v1/history、/v1/events。",
        )}
      >
        <Row label={t("Status", "状态")}>{state.bridgePort ? t("Running", "运行中") : t("Not running", "未运行")}</Row>
        <Row label={t("Address", "地址")}>
          <span className="select-text font-mono text-[11px]">{state.bridgePort ? `http://127.0.0.1:${state.bridgePort}` : "—"}</span>
        </Row>
      </Group>

      <Group
        title={t("Command line", "命令行")}
        footnote={t("tokenbar usage · tokenbar cost --days 7 · tokenbar statusline (for Claude Code and tmux status bars)", "tokenbar usage · tokenbar cost --days 7 · tokenbar statusline（用于 Claude Code、tmux 状态栏）")}
      >
        <Row label={t("Install the tokenbar command", "安装 tokenbar 命令")} hint={cli ? (cli.onPath ? cli.path : t(`Linked at ${cli.path}. Add its folder to PATH.`, `已链接到 ${cli.path}，请把所在目录加入 PATH。`)) : catalog?.cliPath ?? undefined}>
          {state.platform !== "windows" ? (
            <Button
              onClick={async () => {
                try {
                  setCli(await api.installCli());
                } catch (e) {
                  notify(String(e));
                }
              }}
            >
              {t("Install", "安装")}
            </Button>
          ) : (
            <span className="text-[11px]">{t("Add the app folder to PATH", "把程序目录加入 PATH")}</span>
          )}
        </Row>
      </Group>

      <Group title={t("About", "关于")}>
        <Row label={t("Version", "版本")}>{state.appVersion}</Row>
        <Row label={t("Model prices", "模型价格")}>
          {state.pricesSource === "live" ? t("Live", "在线") : state.pricesSource === "cache" ? t("Cached", "缓存") : t("Built-in", "内置")}
          {state.pricesUpdatedAt && `, ${formatAgo(state.pricesUpdatedAt, new Date(), t)}`}
        </Row>
        <Row label={t("Device ID", "设备 ID")}>
          <span className="font-mono text-[11px]">{state.deviceId.slice(0, 8)}</span>
        </Row>
        <Row label={t("Welcome guide", "欢迎引导")}>
          <Button onClick={() => api.openWindow("onboarding")}>{t("Open", "打开")}</Button>
        </Row>
        <Row label={t("Quit TokenBar", "退出 TokenBar")}>
          <Button tone="danger" onClick={() => api.quit()}>
            {t("Quit", "退出")}
          </Button>
        </Row>
      </Group>
    </>
  );
}
