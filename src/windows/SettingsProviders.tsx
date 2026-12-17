import { useState } from "react";
import { api, type GenericSpec, type KeychainItem, type ProviderMeta } from "../lib/api";
import { useT } from "../lib/i18n";
import { useStatusText } from "../lib/status";
import { Button, Group, parseList, Row, Select, TextField, Toggle } from "../components/Form";
import { ChevronIcon, DownloadIcon, ExternalIcon, PlusIcon, TrashIcon } from "../components/Icons";
import { richText, SignInActions, useBrowserSignIn, type BrowserChoice } from "../components/QuotaList";
import { formatUsd } from "../lib/summary";
import type { SectionProps } from "./SettingsWindow";

const cookieSecret = (key: string) => `cookie:${key}`;

function AuthorizeButton({ item, label, setState, notify }: {
  item: KeychainItem;
  label: string;
} & Pick<SectionProps, "setState" | "notify">) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const authorize = async () => {
    setBusy(true);
    try {
      setState(await api.authorizeKeychain(item));
    } catch (e) {
      const message = String(e);
      notify(message === "Keychain access requires authorization"
        ? t("Keychain access is still pending", "钥匙串仍待授权")
        : message === "No Claude Code credentials were found"
          ? t("Sign in to Claude Code to create a login", "没有找到 Claude Code 的登录态，请先在 Claude Code 登录")
          : message);
    } finally {
      setBusy(false);
    }
  };
  return <Button onClick={authorize} disabled={busy}>{busy ? t("Waiting for macOS…", "等待 macOS 确认…") : label}</Button>;
}

/** Password-style field for a keychain secret: shows whether one is saved, never its value. */
function SecretField({
  name,
  saved,
  pending,
  placeholder,
  label,
  setState,
  notify,
}: {
  name: string;
  saved: boolean;
  pending: boolean;
  placeholder: string;
  label: string;
} & Pick<SectionProps, "setState" | "notify">) {
  const t = useT();
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const save = async (v: string | null) => {
    setBusy(true);
    try {
      setState(await api.setSecret(name, v));
      setValue("");
      notify(v ? t("Saved to the system keychain", "已保存到系统钥匙串") : t("Removed", "已删除"));
    } catch (e) {
      notify(String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form
      className="flex flex-wrap items-center gap-1.5"
      onSubmit={(e) => {
        e.preventDefault();
        if (value.trim()) save(value.trim());
      }}
    >
      <input
        type="password"
        aria-label={label}
        value={value}
        onChange={(e) => setValue(e.target.value)}
        placeholder={saved ? t("Saved. Paste to replace", "已保存，粘贴可替换") : placeholder}
        className="h-7 w-56 rounded-lg border border-sep bg-transparent px-2 font-mono text-[12px] outline-none placeholder:font-sans placeholder:text-label-3 focus:border-accent"
      />
      <Button type="submit" disabled={busy || !value.trim()}>
        {t("Save", "保存")}
      </Button>
      {saved && (
        <Button tone="quiet" onClick={() => save(null)} disabled={busy}>
          {t("Remove", "删除")}
        </Button>
      )}
      {pending && (
        <AuthorizeButton item={{ kind: "secret", name }} label={t("Authorize saved entry", "授权读取已保存的凭据")} setState={setState} notify={notify} />
      )}
    </form>
  );
}

/** macOS 27 guards some browsers' folders with no prompt; say where to allow it. */
function CookieError({ text }: { text: string }) {
  const t = useT();
  const browser = /^macOS blocked access to (.+?) data\./.exec(text)?.[1];
  if (!browser) return <p className="mt-1 text-[11px] text-crit">{text}</p>;
  return (
    <div className="mt-1 text-[11px] leading-snug">
      <p className="text-crit">
        {t(
          `macOS is blocking TokenBar from reading ${browser}. Turn on TokenBar under Privacy & Security › Full Disk Access, then refresh. If TokenBar is already on but still blocked, remove it and add it again.`,
          `macOS 阻止了 TokenBar 读取 ${browser} 的数据。到「隐私与安全性 › 完全磁盘访问权限」里打开 TokenBar，然后刷新。如果 TokenBar 已经打开了还是被拦，先删掉再重新添加。`,
        )}
      </p>
      <button onClick={() => api.openPrivacySettings().catch(() => {})} className="mt-1 inline-flex items-center gap-1 text-accent hover:underline">
        {t("Open Full Disk Access", "打开「完全磁盘访问权限」")}
        <ExternalIcon size={10} />
      </button>
    </div>
  );
}

function ProviderRow({
  meta,
  index,
  count,
  move,
  ...props
}: SectionProps & { meta: ProviderMeta; index: number; count: number; move: (delta: number) => void }) {
  const t = useT();
  const st = useStatusText();
  const { state, update, catalog } = props;
  const [open, setOpen] = useState(false);
  const p = state.prefs.providers[meta.key] ?? { enabled: null, thresholds: null, cookieBrowser: null };
  const enabled = p.enabled ?? true;
  const entries = state.providers.filter((e) => e.key === meta.key);
  const apiKeyPending = state.keychainPending.some((i) => i.kind === "secret" && i.name === meta.apiKey?.secret);
  const cookiePending = state.keychainPending.some((i) => i.kind === "secret" && i.name === cookieSecret(meta.key));
  const cursor = meta.key === "cursor";
  const grok = meta.key === "grok";
  const cookieSaved = state.secretsSet.includes(cookieSecret(meta.key));
  const cursorSource = p.cursorLogin ?? (cookieSaved || cookiePending ? "saved" : "desktop");
  const source = p.cookieBrowser ?? (cursor ? cursorSource : grok && p.grokCli ? "cli" : "");
  const session = entries[0]?.cursorSession;
  const browserPending = state.keychainPending.find((i) => i.kind === "browser" && i.provider === meta.key && i.browser === p.cookieBrowser);
  const claudePending = meta.key === "claude" && state.keychainPending.some((i) => i.kind === "claudeCode");
  const claudeLogin = meta.key === "claude" ? state.claudeCodeLogin : null;
  const retryClaudeLogin = claudeLogin === "expired" || claudeLogin === "invalid";
  const connected = entries.some((e) => e.status === "ok");
  const pending = apiKeyPending || (cookiePending && (!cursor || source === "saved")) || browserPending || claudePending;
  const status = !enabled
    ? t("Off", "已关闭")
    : connected
      ? t("Connected", "已连接")
      : pending
        ? t("Authorization pending", "待授权")
        : entries.length === 0
          ? (grok && !source ? t("Choose source", "选择来源") : t("Not detected", "未检测到"))
          : entries.some((e) => e.status === "auth_required")
            ? t("Sign-in needed", "需要登录")
            : t("Problem", "有问题");
  const dot = enabled && connected ? "var(--good, #30d158)" : enabled && (pending || entries.length > 0) ? "var(--warn)" : "var(--label-3)";
  const cookieError = state.cookieErrors[meta.key];
  // What a "Sign in" button can do for this provider right now.
  const signInEntry = enabled && !connected && !pending ? entries.find((e) => e.status === "auth_required") : undefined;
  const browser: BrowserChoice | null =
    signInEntry && !signInEntry.account && p.cookieBrowser
      ? (catalog?.browsers.find((b) => b.id === p.cookieBrowser) ?? { id: p.cookieBrowser, name: p.cookieBrowser })
      : null;
  const signIn = useBrowserSignIn(meta, browser, props.notify);
  // Why it isn't connected, whether or not signing in would help.
  const problem = signInEntry ?? (enabled && !connected && !pending ? entries.find((e) => e.statusMessage) : undefined);
  const thresholdMode = p.thresholds == null ? "global" : p.thresholds.length === 0 ? "off" : "custom";
  const patch = (fn: (x: typeof p) => void) =>
    update((x) => {
      const cur = x.providers[meta.key] ?? { enabled: null, thresholds: null, cookieBrowser: null };
      fn(cur);
      x.providers[meta.key] = cur;
    });

  return (
    <div>
      <div className="flex min-h-11 items-center gap-2 px-3 py-1.5">
        <button onClick={() => setOpen(!open)} className="flex min-w-0 flex-1 items-center gap-2 text-left" aria-expanded={open}>
          <ChevronIcon size={11} className="shrink-0 text-label-3 transition-transform duration-200" style={{ transform: open ? "rotate(90deg)" : "none" }} />
          <span className="truncate text-[12.5px] font-medium">{meta.name}</span>
          <span className="inline-flex shrink-0 items-center gap-1 text-[11px] text-label-2">
            <span className="size-1.5 rounded-full" style={{ background: dot }} />
            {status}
          </span>
          {meta.localLogs && <span className="shrink-0 rounded bg-fill-2 px-1 text-[10px] text-label-2">{t("logs", "日志")}</span>}
        </button>
        {signInEntry && (
          <button
            onClick={() => {
              setOpen(true);
              signIn.start();
            }}
            title={signIn.can ? t(`Opens ${meta.usageUrl} in ${browser!.name}`, `在 ${browser!.name} 中打开 ${meta.usageUrl}`) : undefined}
            className="tb-press shrink-0 rounded-md bg-accent px-2 py-0.5 text-[11px] font-medium text-white"
          >
            {t("Sign in", "去登录")}
          </button>
        )}
        <div className="flex shrink-0 items-center">
          <button aria-label={t("Move up", "上移")} disabled={index === 0} onClick={() => move(-1)} className="rounded px-1 text-label-3 hover:text-label disabled:opacity-30">
            ↑
          </button>
          <button aria-label={t("Move down", "下移")} disabled={index === count - 1} onClick={() => move(1)} className="rounded px-1 text-label-3 hover:text-label disabled:opacity-30">
            ↓
          </button>
        </div>
        <Toggle label={t(`Show ${meta.name}`, `显示 ${meta.name}`)} checked={enabled} onChange={(v) => patch((x) => void (x.enabled = v))} />
      </div>
      <div className="tb-collapse" data-expanded={open}>
        <div>
          <div className="space-y-2.5 px-3 pb-3 pl-8 text-[12px]">
            {problem && (
              <div className="rounded-lg bg-fill px-2.5 py-2">
                <p className="text-[11.5px] leading-snug">
                  {problem.statusMessage ? richText(st(problem.statusMessage)) : t("Sign in to see live quota.", "登录后才能看到实时额度。")}
                </p>
                {signInEntry ? (
                  <SignInActions meta={meta} browser={browser} signIn={signIn} onNotice={props.notify} />
                ) : (
                  meta.usageUrl && (
                    <button onClick={() => api.openUrl(meta.usageUrl).catch((e) => props.notify(String(e)))} className="mt-1 inline-flex items-center gap-1 text-[11px] text-accent hover:underline">
                      {t("Open the usage page meanwhile", "先在官方用量页查看")}
                      <ExternalIcon size={10} />
                    </button>
                  )
                )}
              </div>
            )}
            {meta.apiKey && (
              <div>
                <p className="mb-1 text-label-2">
                  {meta.apiKey.label}
                  <span className="text-label-3"> · {t(`or set ${meta.apiKey.env.join(" / ")}`, `或设置环境变量 ${meta.apiKey.env.join(" / ")}`)}</span>
                </p>
                <SecretField
                  name={meta.apiKey.secret}
                  saved={state.secretsSet.includes(meta.apiKey.secret)}
                  pending={apiKeyPending}
                  placeholder={meta.apiKey.placeholder}
                  label={meta.apiKey.label}
                  setState={props.setState}
                  notify={props.notify}
                />
                <button onClick={() => api.openUrl(meta.apiKey!.helpUrl)} className="mt-1 inline-flex items-center gap-1 text-[11px] text-accent hover:underline">
                  {t("Get a key", "获取 key")}
                  <ExternalIcon size={10} />
                </button>
              </div>
            )}
            {(claudeLogin || claudePending) && (
              <div className="flex flex-wrap items-center gap-2">
                {claudeLogin && (
                  <span className="text-label-2">
                    {claudeLogin === "expired"
                      ? t("Claude Code login expired. Sign in again in Claude Code.", "Claude Code 登录已过期，请在 Claude Code 重新登录。")
                      : claudeLogin === "invalid"
                        ? t("The saved Claude Code login could not be read. Sign in again in Claude Code.", "Claude Code 登录数据格式异常，请在 Claude Code 重新登录。")
                        : t("Claude Code login read from Keychain", "已读取 Claude Code 登录态")}
                  </span>
                )}
                {(claudePending || retryClaudeLogin) && (
                  <AuthorizeButton
                    item={{ kind: "claudeCode" }}
                    label={retryClaudeLogin ? t("Read login again", "重新读取登录态") : t("Authorize Claude Code login", "授权读取 Claude Code 登录态")}
                    setState={props.setState}
                    notify={props.notify}
                  />
                )}
              </div>
            )}
            {meta.cookieDomains.length > 0 && (
              <div>
                <p className="mb-1 text-label-2">{cursor || grok ? t("Quota source", "额度来源") : t("Browser session", "浏览器登录")}</p>
                <div className="flex flex-wrap items-center gap-2">
                  <Select
                    label={cursor || grok ? t(`${meta.name} quota source`, `${meta.name} 额度来源`) : t("Read cookies from", "从浏览器读取 cookie")}
                    value={source}
                    options={[
                      ...(cursor ? [
                        { value: "desktop", label: t("Cursor desktop app", "Cursor 桌面端") },
                        { value: "saved", label: t("Saved cookie", "已保存的 Cookie") },
                      ] : [{ value: "", label: t("Off", "关闭") }]),
                      ...(catalog?.browsers ?? []).map((b) => ({ value: b.id, label: b.name })),
                      ...(grok ? [{ value: "cli", label: "Grok CLI" }] : []),
                      ...(p.cookieBrowser && !catalog?.browsers.some((b) => b.id === p.cookieBrowser)
                        ? [{ value: p.cookieBrowser, label: p.cookieBrowser }] : []),
                    ]}
                    onChange={(v) => patch((x) => {
                      if (grok) {
                        x.grokCli = v === "cli";
                        x.cookieBrowser = v && v !== "cli" ? v : null;
                      } else if (cursor && (v === "desktop" || v === "saved")) {
                        x.cursorLogin = v;
                        x.cookieBrowser = null;
                      } else {
                        x.cookieBrowser = v || null;
                      }
                    })}
                  />
                  <span className="text-[11px] text-label-3">{meta.cookieDomains.join(", ")}</span>
                  {browserPending && (
                    <AuthorizeButton item={browserPending} label={t("Authorize browser session", "授权读取浏览器登录态")} setState={props.setState} notify={props.notify} />
                  )}
                </div>
                {cursor && (
                  <div className="mt-1 space-y-1 text-[11px] leading-snug text-label-2">
                    {session?.source === source && connected && (
                      <p>{[entries[0].planName, session.accountHint].filter(Boolean).join(" · ")}</p>
                    )}
                    <p>{t("Choose where you signed in to Cursor. If that session expires, TokenBar won't switch accounts.", "选择目标账号登录的位置。登录失效后，TokenBar 不会自动换用其他来源。")}</p>
                  </div>
                )}
                {grok && (
                  <div className="mt-1 space-y-1 text-[11px] leading-snug text-label-2">
                    {connected && entries[0].grokSource === source && entries[0].windows[0] && (
                      <p>{entries[0].planName} · {t("Weekly allowance left", "会员周额度剩余")} {entries[0].windows[0].remainingPercent}%</p>
                    )}
                    {source === "cli" ? (
                      <p>
                        {richText(t("Sign in with your Grok membership using `grok login`, then refresh.", "运行 `grok login` 登录 Grok 会员账号后刷新。"))}{" "}
                        <button onClick={() => api.openUrl("https://x.ai/cli").catch((e) => props.notify(String(e)))} className="text-accent hover:underline">
                          {t("Get Grok Build", "安装 Grok Build")}
                        </button>
                      </p>
                    ) : (
                      <p>{t("Select the browser signed in to grok.com for your weekly allowance. If access is blocked, choose Grok CLI.", "选择已登录 grok.com 的浏览器以读取会员周额度。若网站限制读取，可改用 Grok CLI。")}</p>
                    )}
                  </div>
                )}
                {((!cursor && !grok) || p.cookieBrowser) && <p className="mt-1 text-[11px] leading-snug text-label-3">
                  {t(
                    "Reads these domains' cookies at refresh and keeps them in memory. On macOS, click Authorize if the browser's Keychain entry requires confirmation. Safari, and on macOS 27 also Chrome, Edge and Firefox, need Full Disk Access.",
                    "刷新时读取这些域名的 cookie，数据仅在内存中使用。macOS 上如果浏览器钥匙串条目需要确认，请点击「授权」。Safari，以及 macOS 27 上的 Chrome、Edge、Firefox，需要「完全磁盘访问权限」。",
                  )}
                </p>}
                {cookieError && <CookieError text={cookieError} />}
                {!grok && (!cursor || source === "saved") && (
                  <>
                    <p className="mb-1 mt-2 text-label-2">{cursor ? t("Cookie header", "Cookie 请求头") : t("Or paste a Cookie header", "或粘贴 Cookie 请求头")}</p>
                    <SecretField
                      name={cookieSecret(meta.key)}
                      saved={cookieSaved}
                      pending={cookiePending}
                      placeholder="name=value; …"
                      label={t("Cookie header", "Cookie 请求头")}
                      setState={props.setState}
                      notify={props.notify}
                    />
                  </>
                )}
              </div>
            )}
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-label-2">{t("Low-quota warnings", "低额度提醒")}</span>
              <Select
                label={t("Low-quota warnings", "低额度提醒")}
                value={thresholdMode}
                options={[
                  { value: "global", label: t("Use global setting", "使用全局设置") },
                  { value: "custom", label: t("Custom", "自定义") },
                  { value: "off", label: t("Off", "关闭") },
                ]}
                onChange={(v) => patch((x) => void (x.thresholds = v === "global" ? null : v === "off" ? [] : state.prefs.notifications.thresholds))}
              />
              {thresholdMode === "custom" && (
                <>
                  <TextField label="%" value={(p.thresholds ?? []).join(", ")} width="w-24" onCommit={(v) => patch((x) => void (x.thresholds = parseList(v)))} />
                  <span className="text-label-2">%</span>
                </>
              )}
            </div>
            {meta.usageUrl && (
              <button onClick={() => ((cursor || grok) && p.cookieBrowser ? api.openInBrowser(meta.usageUrl, p.cookieBrowser) : api.openUrl(meta.usageUrl)).catch((e) => props.notify(String(e)))} className="inline-flex items-center gap-1 text-[11px] text-accent hover:underline">
                {t("Open usage page", "打开官方用量页")}
                <ExternalIcon size={10} />
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

export function ProvidersSection(props: SectionProps) {
  const t = useT();
  const { state, update, catalog } = props;
  if (!catalog) return null;
  const order = state.prefs.providerOrder;
  const metas = [...catalog.providers, ...catalog.tools].sort((a, b) => {
    const ia = order.indexOf(a.key);
    const ib = order.indexOf(b.key);
    return (ia < 0 ? 1e6 : ia) - (ib < 0 ? 1e6 : ib);
  });
  const move = (i: number, delta: number) =>
    update((x) => {
      const keys = metas.map((m) => m.key);
      const j = i + delta;
      [keys[i], keys[j]] = [keys[j], keys[i]];
      x.providerOrder = keys;
    });
  return (
    <Group
      title={t("Providers", "服务商")}
      footnote={t(
        "TokenBar finds signed-in tools by itself. Turn off what you don't use; the order here is the order in the popover.",
        "TokenBar 会自动发现已登录的工具。不用的可以关掉；这里的顺序就是弹窗里的顺序。",
      )}
    >
      {metas.map((m, i) => (
        <ProviderRow key={m.key} meta={m} index={i} count={metas.length} move={(d) => move(i, d)} {...props} />
      ))}
    </Group>
  );
}

function PathList({ title, hint, paths, onChange }: { title: string; hint: string; paths: string[]; onChange: (p: string[]) => void }) {
  const t = useT();
  const [draft, setDraft] = useState("");
  return (
    <Group title={title} footnote={hint}>
      {paths.map((p) => (
        <Row key={p} label={<span className="font-mono text-[12px]">{p}</span>}>
          <Button tone="quiet" onClick={() => onChange(paths.filter((x) => x !== p))}>
            <TrashIcon size={12} />
          </Button>
        </Row>
      ))}
      <form
        className="flex items-center gap-2 px-3 py-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (draft.trim() && !paths.includes(draft.trim())) onChange([...paths, draft.trim()]);
          setDraft("");
        }}
      >
        <input
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          placeholder="~/.codex-work"
          aria-label={t("Folder", "目录")}
          className="h-7 flex-1 rounded-lg border border-sep bg-transparent px-2 font-mono text-[12px] outline-none focus:border-accent"
        />
        <Button type="submit" disabled={!draft.trim()}>
          <PlusIcon size={12} />
          {t("Add", "添加")}
        </Button>
      </form>
    </Group>
  );
}

export function AccountsSection({ state, update }: SectionProps) {
  const t = useT();
  const a = state.prefs.accounts;
  return (
    <>
      <PathList
        title={t("Extra Codex accounts", "更多 Codex 账号")}
        hint={t(
          "Folders used as CODEX_HOME for other ChatGPT logins. Each shows as its own account with its own quota and usage.",
          "其他 ChatGPT 登录使用的 CODEX_HOME 目录。每个目录作为一个独立账号，单独显示额度和用量。",
        )}
        paths={a.codexHomes}
        onChange={(p) => update((x) => void (x.accounts.codexHomes = p))}
      />
      <PathList
        title={t("Extra Claude Code accounts", "更多 Claude Code 账号")}
        hint={t(
          "Folders used as CLAUDE_CONFIG_DIR. Live quota needs that folder's .credentials.json; usage is read from its logs either way.",
          "作为 CLAUDE_CONFIG_DIR 使用的目录。实时额度需要该目录里有 .credentials.json；用量无论如何都会从日志读取。",
        )}
        paths={a.claudeConfigDirs}
        onChange={(p) => update((x) => void (x.accounts.claudeConfigDirs = p))}
      />
    </>
  );
}

function CustomEditor({ spec, onChange, onRemove, ...props }: SectionProps & { spec: GenericSpec; onChange: (s: GenericSpec) => void; onRemove: () => void }) {
  const t = useT();
  const [testing, setTesting] = useState(false);
  const secret = `custom:${spec.id}:api-key`;
  const pending = props.state.keychainPending.some((i) => i.kind === "secret" && i.name === secret);
  const field = (k: keyof GenericSpec, label: string, width = "w-64", mono = true) => (
    <Row label={label}>
      <TextField
        label={label}
        value={String(spec[k] ?? "")}
        width={width}
        mono={mono}
        onCommit={(v) => onChange({ ...spec, [k]: k === "scale" ? Number(v) || 1 : v.trim() || (k.endsWith("Path") || k === "body" ? null : v) })}
      />
    </Row>
  );
  const sub2api = spec.kind === "sub2api";
  return (
    <Group title={spec.name || spec.id}>
      <Row label={t("Type", "类型")} hint={sub2api ? t("Reads balance, today's spend and the 7-day ledger from the gateway's /v1/usage", "从网关的 /v1/usage 读取余额、今日花费和近 7 天明细") : undefined}>
        <Select
          label={t("Type", "类型")}
          value={spec.kind}
          options={[
            { value: "json", label: t("JSON balance endpoint", "JSON 余额接口") },
            { value: "sub2api", label: t("Sub2API gateway", "Sub2API 网关") },
          ]}
          onChange={(v) => onChange({ ...spec, kind: v, auth: v === "sub2api" ? "bearer" : spec.auth })}
        />
      </Row>
      {field("name", t("Name", "名称"), "w-64", false)}
      {sub2api ? (
        <Row label={t("Gateway address", "网关地址")}>
          <TextField
            label={t("Gateway address", "网关地址")}
            value={spec.url}
            placeholder="https://api.example.com"
            width="w-64"
            mono
            onCommit={(v) => onChange({ ...spec, url: v.trim().replace(/\/+$/, "") })}
          />
        </Row>
      ) : (
        field("url", "URL")
      )}
      {!sub2api && (
        <>
          <Row label={t("Authentication", "认证方式")}>
            <Select
              label={t("Authentication", "认证方式")}
              value={spec.auth.startsWith("header:") ? "header" : spec.auth}
              options={[
                { value: "bearer", label: "Bearer" },
                { value: "header", label: t("Custom header", "自定义请求头") },
                { value: "none", label: t("None", "无") },
              ]}
              onChange={(v) => onChange({ ...spec, auth: v === "header" ? "header:X-API-Key" : v })}
            />
            {spec.auth.startsWith("header:") && (
              <TextField label={t("Header name", "请求头名称")} value={spec.auth.slice(7)} width="w-32" mono onCommit={(v) => onChange({ ...spec, auth: `header:${v.trim()}` })} />
            )}
          </Row>
          {field("balancePath", t("Balance path", "余额字段路径"))}
          {field("usedPath", t("Used path", "已用字段路径"))}
          {field("limitPath", t("Limit path", "上限字段路径"))}
          <Row label={t("Unit and scale", "单位与换算")} hint={t("Scale multiplies every number (0.01 turns cents into dollars).", "换算系数会乘到每个数字上（0.01 可把美分换成美元）。")}>
            <Select
              label={t("Unit", "单位")}
              value={spec.unit}
              options={[
                { value: "usd", label: "USD" },
                { value: "credits", label: t("Credits", "点数") },
                { value: "tokens", label: "Tokens" },
                { value: "requests", label: t("Requests", "请求") },
              ]}
              onChange={(v) => onChange({ ...spec, unit: v })}
            />
            <TextField label={t("Scale", "换算")} value={String(spec.scale)} width="w-16" type="number" onCommit={(v) => onChange({ ...spec, scale: Number(v) || 1 })} />
          </Row>
        </>
      )}
      {(sub2api || spec.auth !== "none") && (
        <Row label={t("API key", "API key")}>
          <SecretField name={secret} saved={props.state.secretsSet.includes(secret)} pending={pending} placeholder="sk-…" label="API key" setState={props.setState} notify={props.notify} />
        </Row>
      )}
      <Row label="">
        <Button
          onClick={async () => {
            setTesting(true);
            try {
              const e = await api.testCustomProvider(spec, null);
              const shown =
                e.balanceUsd != null
                  ? t(`balance ${formatUsd(e.balanceUsd)}`, `余额 ${formatUsd(e.balanceUsd)}`)
                  : e.windows[0]
                    ? `${Math.round(e.windows[0].remainingPercent)}%`
                    : e.details.map((d) => `${d.label} ${d.value}`).join(", ");
              props.notify(t(`Works: ${shown}`, `可用：${shown}`));
            } catch (err) {
              props.notify(t(`Test failed: ${err}`, `测试失败：${err}`));
            } finally {
              setTesting(false);
            }
          }}
          disabled={testing}
        >
          {t("Test connection", "测试连接")}
        </Button>
        <Button tone="danger" onClick={onRemove}>
          <TrashIcon size={12} />
          {t("Remove", "删除")}
        </Button>
      </Row>
    </Group>
  );
}

export function CustomSection(props: SectionProps) {
  const t = useT();
  const [importing, setImporting] = useState(false);
  const { state, update, catalog } = props;
  const list = state.prefs.customProviders;
  const add = (tpl: GenericSpec | null) =>
    update((x) => {
      const base: GenericSpec = tpl ?? {
        id: "", name: t("My provider", "我的服务商"), kind: "json", url: "https://", method: "GET", auth: "bearer",
        body: null, balancePath: "balance", usedPath: null, limitPath: null, unit: "usd", scale: 1,
      };
      let id = base.id || "provider";
      let n = 2;
      while (x.customProviders.some((c) => c.id === id)) id = `${base.id || "provider"}-${n++}`;
      x.customProviders.push({ ...base, id });
    });
  return (
    <>
      <Group
        title={t("Custom providers", "自定义服务商")}
        footnote={t(
          "For API gateways and services with a balance endpoint. A Sub2API gateway needs only its address and key; for anything else, point TokenBar at the URL and say where the numbers are in the JSON reply. HTTPS only (http is allowed for localhost gateways).",
          "适用于 API 网关和提供余额接口的服务。Sub2API 网关只需填地址和 key；其他服务填上 URL，并指明 JSON 返回里数字所在的字段。只允许 HTTPS（本机网关可用 http）。",
        )}
      >
        {state.platform === "macos" && (
          <Row
            label={t("Sub2API Bar", "Sub2API Bar")}
            hint={t(
              "Copies the gateway address and key from Sub2API Bar on this Mac. The key goes straight to the keychain.",
              "从本机 Sub2API Bar 复制网关地址和 key，key 直接存入钥匙串。",
            )}
          >
            <Button
              disabled={importing}
              onClick={async () => {
                setImporting(true);
                try {
                  props.setState(await api.importSub2apiBar());
                  props.notify(t("Imported from Sub2API Bar", "已从 Sub2API Bar 导入"));
                } catch (e) {
                  props.notify(t(`Couldn't import: ${e}`, `导入失败：${e}`));
                } finally {
                  setImporting(false);
                }
              }}
            >
              <DownloadIcon size={12} />
              {t("Import", "导入")}
            </Button>
          </Row>
        )}
        <Row label={t("Add", "添加")}>
          <Select
            label={t("Add from template", "从模板添加")}
            value=""
            options={[
              { value: "", label: t("Choose…", "选择…") },
              { value: "__blank", label: t("Blank", "空白") },
              ...(catalog?.templates ?? []).map((tp) => ({ value: tp.id, label: tp.name })),
            ]}
            onChange={(v) => v && add(v === "__blank" ? null : (catalog?.templates.find((x) => x.id === v) ?? null))}
          />
        </Row>
      </Group>
      {list.map((spec, i) => (
        <CustomEditor
          key={spec.id}
          spec={spec}
          onChange={(s) => update((x) => void (x.customProviders[i] = s))}
          onRemove={() => update((x) => void x.customProviders.splice(i, 1))}
          {...props}
        />
      ))}
    </>
  );
}

const EVENT_KINDS = ["threshold", "exhausted", "reset", "unusedBeforeReset", "authLost", "authRestored", "incidentOpened", "incidentResolved"];

export function HooksSection({ state, update }: SectionProps) {
  const t = useT();
  const hooks = state.prefs.hooks;
  return (
    <>
      <Group
        title={t("Hooks", "Hooks")}
        footnote={t(
          "Runs a local program when an event fires. Details arrive as environment variables: TOKENBAR_EVENT, TOKENBAR_PROVIDER, TOKENBAR_TITLE, TOKENBAR_BODY, TOKENBAR_REMAINING. No secrets are ever passed.",
          "事件发生时运行本地程序。详情通过环境变量传入：TOKENBAR_EVENT、TOKENBAR_PROVIDER、TOKENBAR_TITLE、TOKENBAR_BODY、TOKENBAR_REMAINING。不会传入任何密钥。",
        )}
      >
        <Row label={t("Add a hook", "添加 Hook")}>
          <Button onClick={() => update((x) => void x.hooks.push({ enabled: true, events: [], command: "/usr/local/bin/my-script", args: [] }))}>
            <PlusIcon size={12} />
            {t("Add", "添加")}
          </Button>
        </Row>
      </Group>
      {hooks.map((h, i) => (
        <Group key={i}>
          <Row label={t("Enabled", "启用")}>
            <Toggle label={t("Enabled", "启用")} checked={h.enabled} onChange={(v) => update((x) => void (x.hooks[i].enabled = v))} />
          </Row>
          <Row label={t("Program", "程序")}>
            <TextField label={t("Program", "程序")} value={h.command} width="w-64" mono onCommit={(v) => update((x) => void (x.hooks[i].command = v))} />
          </Row>
          <Row label={t("Arguments", "参数")}>
            <TextField label={t("Arguments", "参数")} value={h.args.join(" ")} width="w-64" mono onCommit={(v) => update((x) => void (x.hooks[i].args = v.split(/\s+/).filter(Boolean)))} />
          </Row>
          <div className="flex flex-wrap gap-x-3 gap-y-1 px-3 py-2 text-[11.5px]">
            <span className="text-label-2">{t("Runs for", "触发事件")}:</span>
            {EVENT_KINDS.map((k) => (
              <label key={k} className="inline-flex items-center gap-1">
                <input
                  type="checkbox"
                  checked={h.events.length === 0 || h.events.includes(k)}
                  onChange={(e) =>
                    update((x) => {
                      const cur = x.hooks[i].events.length === 0 ? [...EVENT_KINDS] : x.hooks[i].events;
                      const next = e.target.checked ? [...cur, k] : cur.filter((y) => y !== k);
                      x.hooks[i].events = next.length === EVENT_KINDS.length ? [] : next;
                    })
                  }
                />
                <code className="font-mono">{k}</code>
              </label>
            ))}
          </div>
          <Row label="">
            <Button tone="danger" onClick={() => update((x) => void x.hooks.splice(i, 1))}>
              <TrashIcon size={12} />
              {t("Remove", "删除")}
            </Button>
          </Row>
        </Group>
      ))}
    </>
  );
}

export function PricesSection({ state, update }: SectionProps) {
  const t = useT();
  const [model, setModel] = useState("");
  const overrides = Object.entries(state.prefs.priceOverrides);
  return (
    <Group
      title={t("Model price overrides", "模型价格覆盖")}
      footnote={t(
        "USD per million tokens. Overrides the price feed for local cost estimates, e.g. for self-hosted or discounted models.",
        "单位：每百万 token 的美元价格。用于本地成本估算时覆盖在线价格表，比如自部署或有折扣的模型。",
      )}
    >
      {overrides.map(([id, o]) => (
        <Row key={id} label={<span className="font-mono text-[12px]">{id}</span>}>
          {(["input", "output", "cacheRead"] as const).map((k) => (
            <TextField
              key={k}
              label={k}
              type="number"
              width="w-16"
              placeholder={k === "cacheRead" ? t("cache", "缓存") : k}
              value={o[k] == null ? "" : String(o[k])}
              onCommit={(v) =>
                update((x) => {
                  const cur = x.priceOverrides[id];
                  if (k === "cacheRead") cur.cacheRead = v === "" ? null : Number(v);
                  else cur[k] = Number(v) || 0;
                })
              }
            />
          ))}
          <Button tone="quiet" onClick={() => update((x) => void delete x.priceOverrides[id])}>
            <TrashIcon size={12} />
          </Button>
        </Row>
      ))}
      <form
        className="flex items-center gap-2 px-3 py-2"
        onSubmit={(e) => {
          e.preventDefault();
          const id = model.trim().toLowerCase();
          if (id) update((x) => void (x.priceOverrides[id] = { input: 0, output: 0, cacheRead: null }));
          setModel("");
        }}
      >
        <input
          value={model}
          onChange={(e) => setModel(e.target.value)}
          placeholder={t("model id, e.g. my-local-model", "模型 ID，例如 my-local-model")}
          aria-label={t("Model id", "模型 ID")}
          className="h-7 flex-1 rounded-lg border border-sep bg-transparent px-2 font-mono text-[12px] outline-none focus:border-accent"
        />
        <Button type="submit" disabled={!model.trim()}>
          <PlusIcon size={12} />
          {t("Add", "添加")}
        </Button>
      </form>
    </Group>
  );
}
