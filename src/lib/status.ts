import { useLang, type Lang } from "./i18n";

/** The source names the backend puts before a failure ("Cursor browser session: …"). */
const SOURCES: Record<string, string> = {
  "Cursor browser session": "Cursor 浏览器登录",
  "Cursor desktop session": "Cursor 桌面 App 登录",
  "Cursor saved session": "Cursor 已保存的登录信息",
  "Grok weekly usage": "Grok 周额度",
  "ChatGPT usage": "ChatGPT 用量",
  "Claude usage": "Claude 用量",
  "claude.ai usage": "claude.ai 用量",
};

type Rule = [RegExp, (m: RegExpMatchArray, source: (s: string) => string, again: (s: string) => string) => string];

const RULES: Rule[] = [
  [/^(.+): the site's bot check turned TokenBar's request away\./s, (m, src) => `${src(m[1])}：网站的机器人检查拦下了 TokenBar 的请求。这不是登录问题，通常过一阵会恢复。`],
  [/^(.+): sign-in expired \((\d{3})[^)]*\)$/, (m, src) => `${src(m[1])}：登录已失效（${m[2]}）`],
  [/^(.+): HTTP (\d{3})/, (m, src) => `${src(m[1])}：服务器返回 ${m[2]}`],
  [/^(.+)\. Showing limits from local Codex logs \(last seen (.*)\)$/s, (m, _, again) => `${again(m[1])}。现在显示的是本地 Codex 日志里的额度（最后记录于 ${m[2]}）`],
  [/^Provider rate-limited the usage request; will retry$/, () => "服务商限制了查询频率，稍后会自动重试"],
  [/^network unavailable$/, () => "网络不可用"],
  [/^unexpected response format$/, () => "返回的数据格式无法识别"],
  [/^Claude usage is unavailable right now$/, () => "Claude 用量暂时取不到"],
  [/^Cursor usage unavailable$/, () => "Cursor 用量暂时取不到"],
  [/^Grok did not report a current weekly allowance$/, () => "Grok 未返回有效的本周会员额度，请在官方用量页核对。"],
  [/^Sign in to grok\.com in the selected browser\./, () => "请在所选浏览器登录 grok.com。如果网站限制浏览器读取，可在设置里改用 Grok CLI。"],
  [/^Install Grok Build to use Grok CLI$/, () => "请先安装 Grok Build，再使用 Grok CLI。"],
  [/^Grok CLI could not read usage\./, () => "Grok CLI 暂时无法获取用量。请更新 Grok Build，运行 `grok login` 登录后刷新。"],
  [/^No saved Cursor session\. Choose a quota source in Settings$/, () => "没有可用的 Cursor 登录信息，请在设置里选择额度来源。"],
  [/^Sign in to Claude Code \(`claude` → \/login\) to see live quota$/, () => "登录 Claude Code（`claude` → /login）后才能看到实时额度"],
  [/^Claude Code login expired\. Run `claude` once to refresh it$/, () => "Claude Code 登录已过期，运行一次 `claude` 即可刷新"],
  [/^Run `codex login` with your ChatGPT account to see live quota$/, () => "用 ChatGPT 账号运行 `codex login` 后才能看到实时额度"],
  [/^Sign in at cursor\.com in the selected browser to see plan usage$/, () => "在所选浏览器里登录 cursor.com 后才能看到套餐用量"],
  [/^Sign in to the Cursor app to see plan usage$/, () => "登录 Cursor App 后才能看到套餐用量"],
];

/**
 * Status messages come from the backend in English (the bridge snapshot
 * carries them as is). In Chinese, the common ones read in Chinese; anything
 * else passes through unchanged.
 */
export function statusText(msg: string, lang: Lang): string {
  if (lang !== "zh") return msg;
  const source = (s: string) => SOURCES[s] ?? s;
  const again = (s: string) => statusText(s, lang);
  for (const [re, zh] of RULES) {
    const m = msg.match(re);
    if (m) return zh(m, source, again);
  }
  return msg;
}

/** `statusText` in the current language. */
export function useStatusText(): (msg: string) => string {
  const lang = useLang();
  return (msg) => statusText(msg, lang);
}
