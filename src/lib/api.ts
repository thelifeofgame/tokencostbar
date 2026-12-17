import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { ProviderSnapshot } from "../types/tokenbar-schema";

// Mirrors the Rust types in src-tauri/src (app_core, providers, usage/report, prefs, catalog).

export interface Detail {
  label: string;
  value: string;
}

/** One provider account: the v1 snapshot fields plus app-only extras. */
export interface DailySpend {
  date: string;
  costUsd: number;
  requests: number;
}

export interface ModelSpend {
  model: string;
  costUsd: number;
  requests: number;
}

export interface ProviderEntry extends ProviderSnapshot {
  key: string;
  account: string | null;
  details: Detail[];
  cursorSession?: { source: string; accountHint: string | null; historyKey: string };
  grokSource?: string;
  /** Prepaid balance left (API gateways such as Sub2API, OpenRouter). */
  balanceUsd?: number;
  dailySpend?: DailySpend[];
  topModels?: ModelSpend[];
  /** Banked quota resets the user can spend early (Codex). */
  resetCredits?: { available: number; expiresAt: string | null };
}

export type Verdict = "comfortable" | "tight" | "runsOut" | "unknown";

export interface Forecast {
  entryId: string;
  label: string;
  burnPerHour: number | null;
  projectedAtReset: number | null;
  runsOutAt: string | null;
  verdict: Verdict;
  recent: boolean;
}

export interface Leftover {
  id: string;
  pid: number;
  name: string;
  agent: string;
  memory: number;
}

export interface Incident {
  providers: string[];
  page: string;
  impact: string;
  title: string;
  url: string | null;
  startedAt: string | null;
}

export interface Tokens {
  input: number;
  output: number;
  cacheRead: number;
  cacheWrite: number;
  reasoning: number;
}

export interface Totals {
  requests: number;
  tokens: Tokens;
  costUsd: number;
  unpricedRequests: number;
}

export interface DayFact extends Totals {
  date: string;
  provider: string;
  model: string;
}

export interface HourFact extends Totals {
  start: string;
  provider: string;
  model: string;
}

export interface ProjectFact extends Totals {
  key: string;
  label: string;
  lastAt: string;
  providers: string[];
}

export interface SessionFact extends Totals {
  session: string;
  provider: string;
  project: string | null;
  firstAt: string;
  lastAt: string;
  topModel: string;
}

export interface BlockFact extends Totals {
  provider: string;
  start: string;
  end: string;
  active: boolean;
}

export interface UsageReport {
  generatedAt: string;
  tzOffsetMinutes: number;
  days: DayFact[];
  hours: HourFact[];
  projects: ProjectFact[];
  sessions: SessionFact[];
  blocks: BlockFact[];
}

export interface QuotaSample {
  provider: string;
  account: string;
  windowId: string;
  ts: number;
  usedPercent: number;
  resetsAt: number | null;
}

export interface StoredEvent {
  ts: number;
  kind: string;
  provider: string;
  title: string;
  body: string;
}

export interface GenericSpec {
  id: string;
  name: string;
  /** "json": read numbers by path; "sub2api": a Sub2API gateway's /v1/usage. */
  kind: "json" | "sub2api";
  url: string;
  method: string;
  auth: string;
  body: string | null;
  balancePath: string | null;
  usedPath: string | null;
  limitPath: string | null;
  unit: string;
  scale: number;
}

export interface HookPrefs {
  enabled: boolean;
  events: string[];
  command: string;
  args: string[];
}

export interface TrayPrefs {
  mode: "merged" | "perProvider";
  /** Entry ids, at most 3; empty shows the provider with the least left. */
  providers: string[];
  icon: "meter" | "ring" | "none";
  percent: boolean;
  label: boolean;
  countdown: boolean;
  todaySpend: boolean;
  balance: boolean;
  layout: "inline" | "stacked";
  color: "mono" | "level" | "brand";
  /** Which window the ring, percent and countdown describe. */
  window: "tightest" | "short" | "long";
}

export type FlyoutTarget = { kind: "provider"; id: string } | { kind: "usage"; id: null };

export interface FlyoutPayload {
  target: FlyoutTarget | null;
  pinned: boolean;
}

export interface Prefs {
  version: number;
  language: "system" | "zh-CN" | "en";
  refreshMode: "adaptive" | "fixed" | "manual";
  refreshMinutes: number;
  tray: TrayPrefs;
  notifications: {
    enabled: boolean;
    thresholds: number[];
    onReset: boolean;
    onAuthChange: boolean;
    onIncident: boolean;
    unusedBeforeReset: boolean;
    unusedPercent: number;
    unusedHours: number;
    quietStart: string | null;
    quietEnd: string | null;
  };
  providers: Record<string, { enabled: boolean | null; thresholds: number[] | null; cookieBrowser: string | null; cursorLogin?: "desktop" | "saved"; grokCli?: boolean }>;
  providerOrder: string[];
  accounts: { codexHomes: string[]; claudeConfigDirs: string[] };
  hooks: HookPrefs[];
  hotkey: string | null;
  privacyMode: boolean;
  statusPages: boolean;
  priceOverrides: Record<string, { input: number; output: number; cacheRead: number | null }>;
  customProviders: GenericSpec[];
  onboarded: boolean;
}

export type KeychainItem =
  | { kind: "secret"; name: string }
  | { kind: "browser"; provider: string; browser: string }
  | { kind: "claudeCode" };

export interface UiState {
  providers: ProviderEntry[];
  insights: Forecast[];
  incidents: Incident[];
  report: UsageReport;
  bridgePort: number | null;
  dashboardUrl: string;
  pricesUpdatedAt: string | null;
  pricesSource: "live" | "cache" | "bundled";
  lastRefreshAt: string | null;
  refreshing: boolean;
  secretsSet: string[];
  keychainPending: KeychainItem[];
  claudeCodeLogin: "readable" | "expired" | "invalid" | null;
  cookieErrors: Record<string, string>;
  /** Identity color per provider key on screen, custom providers included. */
  brands: Record<string, Brand>;
  prefs: Prefs;
  deviceId: string;
  platform: "macos" | "windows" | "linux";
  appVersion: string;
}

export type Fix = { kind: "command"; value: string } | { kind: "url"; value: string };

export interface ProviderMeta {
  key: string;
  name: string;
  category: "subscription" | "api" | "tool";
  usageUrl: string;
  statusPage: string | null;
  cookieDomains: string[];
  apiKey: { secret: string; label: string; placeholder: string; env: string[]; helpUrl: string } | null;
  fixes: Fix[];
  localLogs: boolean;
}

/** Hex colors for light and dark backgrounds. */
export interface Brand {
  light: string;
  dark: string;
}

export interface Catalog {
  providers: ProviderMeta[];
  tools: ProviderMeta[];
  browsers: { id: string; name: string }[];
  templates: GenericSpec[];
  cliPath: string | null;
}

export const isTauri = () => "__TAURI_INTERNALS__" in window;

export const entryId = (e: Pick<ProviderEntry, "key" | "account">) => (e.account ? `${e.key}@${e.account}` : e.key);

export const api = {
  getState: () => invoke<UiState>("get_state"),
  refresh: () => invoke<UiState>("refresh"),
  setLocale: (lang: string) => invoke<void>("set_locale", { lang }),
  setPrefs: (prefs: Prefs) => invoke<UiState>("set_prefs", { prefs }),
  setSecret: (name: string, value: string | null) => invoke<UiState>("set_secret", { name, value }),
  authorizeKeychain: (item: KeychainItem) => invoke<UiState>("authorize_keychain", { item }),
  usageReport: (days: number) => invoke<UsageReport>("usage_report", { days }),
  quotaHistory: (provider: string | null, days: number) => invoke<QuotaSample[]>("quota_history", { provider, days }),
  recentEvents: (limit: number) => invoke<StoredEvent[]>("recent_events", { limit }),
  getCatalog: () => invoke<Catalog>("get_catalog"),
  testCustomProvider: (spec: GenericSpec, key: string | null) =>
    invoke<ProviderEntry>("test_custom_provider", { spec, key }),
  getAutostart: () => invoke<boolean>("get_autostart"),
  setAutostart: (enabled: boolean) => invoke<boolean>("set_autostart", { enabled }),
  openWindow: (name: "settings" | "usage" | "onboarding") => invoke<void>("open_window", { name }),
  openUrl: (url: string) => invoke<void>("open_url", { url }),
  /** Opens a page in a specific browser (a `catalog.browsers` id). */
  openInBrowser: (url: string, browser: string) => invoke<void>("open_in_browser", { url, browser }),
  openPrivacySettings: () => invoke<void>("open_privacy_settings"),
  openTerminal: () => invoke<void>("open_terminal"),
  exportSnapshot: () => invoke<string>("export_snapshot"),
  exportDiagnostics: () => invoke<string>("export_diagnostics"),
  saveExport: (filename: string, content: string) => invoke<string>("save_export", { filename, content }),
  openDashboard: () => invoke<void>("open_dashboard"),
  clearData: () => invoke<UiState>("clear_data"),
  installCli: () => invoke<{ path: string; onPath: boolean }>("install_cli"),
  quit: () => invoke<void>("quit_app"),
  importSub2apiBar: () => invoke<UiState>("import_sub2api_bar"),
  /** Spends one banked usage reset (Codex, Claude); `account` is null for the main login. */
  redeemReset: (provider: string, account: string | null) =>
    invoke<"reset" | "not_needed" | "none_left" | "already_used" | "cooldown" | "unavailable">("redeem_reset", { provider, account }),
  trayPreview: (tray: TrayPrefs, dark: boolean) => invoke<{ images: string[]; template: boolean }>("tray_preview", { tray, dark }),
  flyoutShow: (target: FlyoutTarget, anchorY: number, pinned: boolean) => invoke<void>("flyout_show", { target, anchorY, pinned }),
  flyoutResize: (height: number) => invoke<string | null>("flyout_resize", { height }),
  flyoutHide: () => invoke<void>("flyout_hide"),
  flyoutLeave: () => invoke<void>("flyout_leave"),
  flyoutCurrent: () => invoke<FlyoutPayload>("flyout_current"),
  onFlyout: (cb: (p: FlyoutPayload) => void): Promise<UnlistenFn> => listen<FlyoutPayload>("tokenbar://flyout", (e) => cb(e.payload)),
  cleanupPanelShow: (anchorY: number) => invoke<void>("cleanup_panel_show", { anchorY }),
  cleanupPanelHide: () => invoke<void>("cleanup_panel_hide"),
  cleanupPanelCurrent: () => invoke<boolean>("cleanup_panel_current"),
  cleanupPanelResize: (height: number) => invoke<string | null>("cleanup_panel_resize", { height }),
  onCleanupPanel: (cb: (open: boolean) => void): Promise<UnlistenFn> => listen<boolean>("tokenbar://cleanup-panel", (e) => cb(e.payload)),
  reapLeftovers: () => invoke<Leftover[]>("reap_leftovers"),
  reapEnd: (id: string) => invoke<void>("reap_end", { id }),
  popoverResize: (height: number) => invoke<void>("popover_resize", { height }),
  onState: (cb: (s: UiState) => void): Promise<UnlistenFn> => listen<UiState>("tokenbar://state", (e) => cb(e.payload)),
  onFocusProvider: (cb: (id: string) => void): Promise<UnlistenFn> =>
    listen<string>("tokenbar://focus-provider", (e) => cb(e.payload)),
};
