# TokenBar

TokenBar 是一款 macOS 菜单栏和 Windows 系统托盘应用，用于查看 AI 服务的订阅额度与本地 token 用量。

**[访问 TokenBar 官网](https://tokencostsai.com/tokenbar/)**，了解产品及使用信息。

周额度按本轮周期的日均消耗预测。在详情面板悬停或点击 **遗留进程 · Reap**，可查看并结束 TokenBar 运行期间确认的遗留进程。完整的进程和磁盘清理功能见 [Reap](https://github.com/thelifeofgame/reap)。

## Grok 会员周额度

在「设置 → 服务商 → Grok → 额度来源」选择已登录 [Grok 控制台](https://grok.com/dashboard/) 的浏览器，然后刷新。默认不读取 Grok 登录信息。浏览器需要额外验证时，可安装 [Grok Build](https://x.ai/cli)，运行 `grok login` 登录同一会员账号，再选择 **Grok CLI**。TokenBar 只使用所选来源。

菜单栏的 **GR** 显示本周剩余额度。例如官网显示已用 63%，TokenBar 显示剩余 37%。在详情中可查看已用比例、重置时间、周消耗趋势，以及服务商返回且合计与总量相符的产品明细。额外消费、API 余额和订阅续费日期均不参与计算。

## 下载

前往 [GitHub Releases 最新版本](https://github.com/thelifeofgame/tokencostbar/releases/latest)，在 **Assets** 中下载适合你电脑的安装包。

- `macos-apple-silicon.dmg`：Apple Silicon（M 系列芯片）Mac。
- `macos-intel.dmg`：Intel 芯片 Mac。
- `windows-x64.exe`：64 位 Windows。

macOS 安装包使用临时签名且未经 Apple 公证。Windows 安装程序未签名。系统可能显示安全提示。开发构建可在 [GitHub Actions](https://github.com/thelifeofgame/tokencostbar/actions/workflows/build.yml) 对应运行的 **Artifacts** 中找到。

## 本地开发

项目使用 Tauri 2、Rust、React 和 TypeScript。CI 使用 Node.js 22、pnpm 10 和 stable Rust。请先安装这些工具，以及 [Tauri 对应平台的系统依赖](https://v2.tauri.app/start/prerequisites/)。

```bash
pnpm install --frozen-lockfile
pnpm tauri dev
```

运行前端测试及构建：

```bash
pnpm test
pnpm build
```

构建桌面安装包：

```bash
# macOS：使用临时签名生成 DMG
pnpm tauri build --bundles dmg --config '{"bundle":{"macOS":{"signingIdentity":"-"}}}'

# Windows：生成 NSIS 安装程序
pnpm tauri build --bundles nsis
```

默认 macOS 配置引用本地签名身份 `TokenBar Local Signing`；使用其他签名身份时需相应调整配置。CI 在推送到 `main` 时自动构建，也支持在 GitHub Actions 中手动触发。

## 许可证

项目清单声明为 MIT 许可证。
