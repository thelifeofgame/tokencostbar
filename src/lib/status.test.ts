import { describe, expect, it } from "vitest";
import { statusText } from "./status";

describe("statusText", () => {
  it("explains missing weekly data and browser access separately for Grok", () => {
    expect(statusText("Grok did not report a current weekly allowance", "zh")).toContain("本周会员额度");
    expect(statusText("Sign in to grok.com in the selected browser. If browser access is blocked, select Grok CLI in Settings", "zh")).toContain("Grok CLI");
    expect(statusText("Grok weekly usage: HTTP 502 Bad Gateway", "zh")).toBe("Grok 周额度：服务器返回 502");
  });

  it("distinguishes a missing saved Cursor login from an expired one", () => {
    expect(statusText("No saved Cursor session. Choose a quota source in Settings", "zh")).toBe("没有可用的 Cursor 登录信息，请在设置里选择额度来源。");
    expect(statusText("Cursor saved session: sign-in expired (401 Unauthorized)", "zh")).toBe("Cursor 已保存的登录信息：登录已失效（401）");
  });

  it("reads common backend messages in Chinese", () => {
    expect(
      statusText(
        "Cursor browser session: the site's bot check turned TokenBar's request away. This isn't a sign-in problem; it usually clears later",
        "zh",
      ),
    ).toBe("Cursor 浏览器登录：网站的机器人检查拦下了 TokenBar 的请求。这不是登录问题，通常过一阵会恢复。");
    expect(statusText("Cursor browser session: sign-in expired (403 Forbidden)", "zh")).toBe("Cursor 浏览器登录：登录已失效（403）");
    expect(statusText("Warp usage: HTTP 502 Bad Gateway", "zh")).toBe("Warp usage：服务器返回 502");
    expect(statusText("network unavailable. Showing limits from local Codex logs (last seen 2026-12-03T08:00:00Z)", "zh")).toBe(
      "网络不可用。现在显示的是本地 Codex 日志里的额度（最后记录于 2026-12-03T08:00:00Z）",
    );
  });

  it("leaves English and unknown messages alone", () => {
    const bot = "Cursor desktop session: the site's bot check turned TokenBar's request away. This isn't a sign-in problem; it usually clears later";
    expect(statusText(bot, "en")).toBe(bot);
    expect(statusText("Zed account response had no plan", "zh")).toBe("Zed account response had no plan");
  });
});
