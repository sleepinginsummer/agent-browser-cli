<div align="center">

# agent-browser-cli

面向 Agent 的浏览器感知与控制 CLI，把真实 Chrome 会话变成可复用的标签页扫描、页面 JS、Cookie、CDP 和截图能力。

浏览器感知 · 页面控制 · Chrome 登录态复用 · CDP · 条件等待 · Agent Skill 集成

<p>
  <a href="https://chrome.google.com/webstore/detail/lagdcijjomlmjdankfoejpnmcajpencl"><img src="https://img.shields.io/badge/Chrome_Web_Store-安装扩展-4285F4?logo=googlechrome&logoColor=white" alt="从 Chrome 应用商店安装扩展"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli"><img src="https://img.shields.io/badge/CLI-agentbrowsercli-2ea44f" alt="CLI agentbrowsercli"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli/blob/main/LICENSE"><img src="https://img.shields.io/badge/License-MITNC--1.0-red.svg" alt="License MITNC-1.0"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli"><img src="https://img.shields.io/badge/sys-win%2Fmac%2Flinux-0078D6?labelColor=0078D6&color=C0C0C0" alt="sys win/mac/linux"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli/releases"><img src="https://img.shields.io/badge/release-v0.3.7-orange" alt="release v0.3.7"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli/pulls"><img src="https://img.shields.io/badge/PRs-welcome-brightgreen" alt="PRs welcome"></a>
</p>

[AI 一句话安装](#ai-一句话安装) · [手动安装](#手动安装) · [Chrome 扩展](#chrome-扩展) · [更新](#更新) · [更新日志](CHANGELOG.md) · [卸载](#卸载) · [友情链接](#友情链接)

中文 | [English](README_EN.md)

</div>

`agent-browser-cli` 是一个面向 Agent 的浏览器感知与控制工具。它通过 Chrome 扩展连接用户真实浏览器，保留登录态和 Cookie，提供标签页扫描、页面 JS 执行、Cookie 读取、CDP 控制、截图、文件上传、下拉框点击等能力。

本项目不是 Selenium / Playwright。它更适合在已有浏览器会话中辅助 Agent 精确读取页面和执行操作。

## 项目信息

- 当前版本：`0.3.5`
- 支持平台：Windows（包括 WSL）/ Mac / Linux
- 浏览器：Chrome，推荐从 [Chrome 应用商店](https://chrome.google.com/webstore/detail/lagdcijjomlmjdankfoejpnmcajpencl) 安装扩展
- Linux 支持前提：本机 Chrome / Chromium 需要支持安装扩展
- WSL 支持前提：需使用 `WSL 2.0.0+`，并建议在 Windows `11 22H2+` 下启用 `networkingMode=mirrored`，以便 WSL 连接宿主机 `localhost` 上的 Chrome 桥接服务

## 致谢

本项目的浏览器控制能力提取并改造自 [GenericAgent](https://github.com/lsdefine/GenericAgent) 项目中的 Web 工具链，包括 `TMWebDriver`、`simphtml` 和浏览器桥接扩展相关思路与实现。

感谢 GenericAgent 项目提供的浏览器桥接、页面简化、CDP 控制和实践 SOP。本仓库在此基础上做了面向独立使用和 CLI 调用的整理与增强。

## AI 一句话安装

```text
请阅读 https://github.com/sleepinginsummer/agent-browser-cli/blob/main/AI_INSTALL.md，按说明安装 CLI、加载 Chrome 扩展，并添加 `skills/agent-browser-cli/SKILL.md`。
```

## 改进内容

- 从 GenericAgent 中拆出浏览器控制能力，使用cli 提供给codex、claude code、opencode使用。GenericAgent浏览器插件不需要重新安装，可以共用同一个插件
- 避免每次命令都重新初始化浏览器连接。
- 新增启动锁，避免多个 CLI 并发启动时重复绑定底层端口。
- 增加skill：`skills/agent-browser-cli/SKILL.md`，提供ai参考使用。
- 若干优化，缩短命令执行时间
- 优化 CDP debugger attach/detach 流程，减少页面闪烁和异常退出后的残留 attach
- rust实现cli端

## 他能做的事情

1. 自动化测试
   可以复用真实浏览器环境做页面流程验证、表单提交、按钮点击、跳转检查、登录态页面测试。
2. 前端页面 Debug
   可以读取 DOM、执行 JS、查看页面状态、截图确认效果，辅助定位前端交互、渲染和数据问题，对接后端接口。
3. 页面样式调试
   可以在真实页面里执行 JS 修改 DOM / CSS，临时验证样式、布局和交互效果，但更偏辅助调试，不是完整设计工具。
4. 网页数据采集
   可以读取页面内容、表格、列表、Cookie 和接口相关状态，适合处理需要登录态的页面数据提取。
5. 浏览器操作脚本化
   可以把打开页面、切换标签页、执行 JS、截图、上传文件等操作串成脚本，做重复性网页任务。
6. Agent 辅助操作网页后台
   适合让 AI Agent 操作管理后台、配置页面、低代码平台、表单系统等已有网页工具。
7. 页面结构分析
   可以简化 HTML、识别主要内容区和列表结构，帮助 Agent 更快理解复杂页面。
8. 安全研究和逆向辅助
   可以在真实浏览器会话里观察页面行为、执行调试脚本、读取前端状态，辅助分析前端逻辑和接口调用。

## 他的能力

1. 扫描当前 Chrome 标签页，获取页面标题、URL 和标签页 ID。
2. 切换到指定标签页，复用已有页面和登录态。
3. 打开新标签页，支持直接访问目标 URL。
4. 在页面中执行 JavaScript，读取 DOM、表单、状态和页面数据。
5. 读取当前页面 Cookie，方便处理登录态相关任务。
6. 调用 Chrome CDP 能力，执行更底层的页面控制。
7. 截取页面截图，用于视觉检查和页面确认。
8. 上传本地文件到网页文件选择框。
9. 操作下拉框、按钮、表单等常见页面元素。

## 目录结构

```text
.
├── Cargo.toml                    # Rust 工程配置
├── src/                          # Rust CLI / 常驻服务 / bridge
├── assets/browser_bridge/        # Chrome MV3 扩展
├── assets/simphtml_opt.js        # 页面简化脚本
├── assets/simphtml_find_list.js  # 列表识别脚本
├── npm/                          # npm 启动脚本
└── skills/agent-browser-cli/     # skill
```

## 手动安装

### npm 安装

```bash
npm install -g @sleepinsummer/agent-browser-cli
agent-browser-cli tabs
```

### 本地源码构建

```bash
cargo build --release
./target/release/agent-browser-cli tabs
```


## Chrome 扩展

推荐从 [Chrome 应用商店安装扩展](https://chrome.google.com/webstore/detail/lagdcijjomlmjdankfoejpnmcajpencl)，点击“添加至 Chrome”即可。

也可以手动安装：

1. 从 [最新 Release](https://github.com/sleepinginsummer/agent-browser-cli/releases/latest) 下载 `chrome-extensions.zip`，解压到 `browser_bridge` 目录，Chrome 打开 `chrome://extensions`，开启“开发者模式”，点击“加载已解压的扩展程序”，选择直接包含 `manifest.json` 的目录。

2. 本地源码构建时，也可以直接加载扩展目录：

```text
assets/browser_bridge
```

3. Chrome 需要至少打开一个正常网页标签页，不要只停留在 `about:blank` 或 `chrome://` 页面。
4. 扩展连接后会在页面右侧显示 Chrome 插件提示角标。角标支持拖动位置，鼠标悬浮时展开；10 秒无命令后自动隐藏，也可以点击 `本次隐藏` 手动隐藏，本次服务连接周期内不再显示，约 300 秒服务断开并下次重连后恢复。

###  自定义Chrome插件的ws监听端口

- `18765`：默认插件 WebSocket 端口，Chrome 扩展连接使用，可通过 `agent-browser-cli set-extension-port <port>` 修改。
- `18767`：CLI HTTP API 端口，供 CLI 复用会话，不能作为插件端口使用。

CLI 修改插件端口：

```bash
agent-browser-cli set-extension-port 18766
```

该命令会写入配置文件；如果 daemon 正在运行，会自动重启 daemon，让新端口立即生效。

也可以手动修改配置文件。配置文件位于 `~/.agent-browser-cli/config.json`，不存在时会自动生成：

```json
{
  "extension_port": 18765
}
```

手动修改示例：

```json
{
  "extension_port": 18766
}
```

手动改配置后需要执行 `agent-browser-cli restart`，daemon 才会按新端口重新监听。

Chrome 插件 popup 中也可以修改插件端口并立即重连。插件端口必须和 CLI 配置中的 `extension_port` 一致。

### Profile Label

多 Chrome Profile / 多浏览器实例下，`profile_id` 和 `browser_id` 较长。可以给每个 Chrome Profile 设置短 label，之后用 `--profile <label>` 操作。

```bash
agent-browser-cli lookup tab <tabId>
agent-browser-cli lookup browser <browser_id>
agent-browser-cli profile-label set work --profile <profile_id>
agent-browser-cli tabs --profile work
```

也可以在对应 Chrome Profile 的扩展 popup 中设置 Profile Label。label 只作为别名，内部路由仍使用 `browser_id:profile_id:tab_id`；如果当前 daemon 内 label 匹配到多个 profile，CLI 会报歧义。推荐用 CLI 设置 label，因为 CLI 会校验当前 daemon 内跨 Profile 唯一性；popup 是本地便捷入口，不保证跨 Profile 唯一。`tabtree` 默认截断 URL 并省略 `session_key` 以减少 token，需完整字段时加 `--full`。




### 弹窗抑制

扩展不再默认重写页面的 `alert` / `confirm` / `prompt`。只有 CLI 执行页面脚本命令期间会临时抑制原生弹窗，命令结束后恢复，避免长期污染业务页面全局函数。

## 低延迟操作

具名选项可放在主命令前、多级命令之间或位置参数后。位置参数保留原顺序，`--` 后按字面处理。以下写法可直接用于脚本。

```sh
agent-browser-cli --tab 12 exec 'return document.title'
agent-browser-cli network --tab 12 list
printf '%s\n' 'return document.title' | agent-browser-cli exec --stdin --tab 12
```

`--version` 和 `capabilities` 可离线检查本地 CLI。后者不检查扩展版本。`exec --stdin` 接受最多 1 MiB UTF-8 脚本，与位置脚本和 `--file` 互斥。`click` 和 `fill` 可加 `--compact` 精简成功输出。

```bash
agent-browser-cli snapshot --viewport --compact
agent-browser-cli snapshot --controls --limit 500 --compact
agent-browser-cli exec --fast --compact 'return document.title'
agent-browser-cli batch --compact '[{"action":"fill","target":"#q","value":"手机"},{"action":"click","target":"#go"},{"action":"text","target":"#out"}]'
```

- `--viewport` 按元素矩形与视口是否相交筛选主文档常用控件，可能包含被遮挡的元素。`--controls` 包含屏幕外控件。两者按 DOM 顺序分页，只有当前页生成的 `@e` 可用。需要完整无障碍语义、复杂组件或详情时用普通 `snapshot`。读取正文用 `scan`。
- `snapshot --compact` 输出带层级的文本，保留引用和下一页偏移。省略新选项时保留原有 JSON 格式。
- `exec --fast` 直接通过 CDP 执行异步函数体，显式 `return` 可序列化的结果。支持 `await`，不抑制弹窗，不收集新标签，不支持扩展 JSON、`--monitor` 或 `--wait-js`。需要这些行为时用普通 `exec`。
- [批处理与等待](docs/actions.md)支持在一次调用里填表、点击、等结果、断言和提取。默认总超时 30 秒，失败停在出错步骤，之前的操作不会回滚。成功时 `batch --compact` 只输出最后一步的 JSON。
- [语义定位](docs/locators.md)可按行上下文、标签或角色查找。提交前可用 `click --role button --name 查询 --ensure --wait-response /api/orders --expect-text 完成` 同时核对新响应和页面提示。不要把 HTTP 成功当成业务成功。
- `click --wait-new-tab` 用扩展的 `webNavigation` 权限核对新标签的来源。与 `--wait-url` 合用时等待新页网址匹配。`--expect-json` 配合 `--wait-response` 在扩展内校验响应字段。升级需要重新加载扩展并确认新增权限。
- [任务和工作流](docs/workflows.md)支持限定标签、并行搜索、参数化回放和显式录制。人工录制只接收浏览器可信事件，结构路径随页面布局变化可能指向不同控件，回放前请检查。
- `snapshot --diff --compact` 首次或基线失效时返回基线。后续同页面、同范围、同分页只返回控件新增、修改和删除。无变化输出 `unchanged`。重排会重发基线。每个会话仅保留上次快照，切换范围后请使用新引用。正文变化用 `wait --change` 或 `scan --text-only --max-chars 2000`。
- 新扩展在页面状态检查通过时默认最多复用 2 秒的完整无障碍树。静态页翻页可从首次读取起指定 `--ax-cache-ms 15000`（上限 30000）。`cache_hit` 表示是否命中。样式或组件内部变化可能无法检测，需要强制重采时用 `snapshot --fresh`。
- [跨域 frame](docs/frames.md) 用 `frames` 列出可访问的文档，再用 `snapshot --frame 4 --limit 10` 获取控件。`@f…` 支持 click、fill 的 `--ensure` 和 batch text，重新采集该 frame 或导航后旧引用失效。用 `wait --frame 4 --text 完成` 确认子文档中的结果。
- 有写操作时可给 batch 或 workflow run 加唯一的 `--request-id order-123`，断线后用 `result order-123` 查询，任务内加相同 `--task`。同一 daemon 保留最多 128 个回执，完成后保留 10 分钟，超过 256 KiB 只记状态。相同 ID 和参数只返回已有状态或结果。重启或过期后 `unknown` 无法判断是否已执行，先核对业务记录，避免重复提交。
- macOS 和 Linux 的 PNG 截图会在预算内尝试无损重编码，逐像素核验且更小时才采用。`saved_bytes` 为节省的字节数。图像尺寸没有变化，通常不会降低[按图像尺寸计算的视觉 Token](https://platform.openai.com/docs/guides/images-vision)。需要减少像素时可用 `screenshot --selector '#orders'`。
- Unix 的 npm 安装脚本会尝试将命令入口换成同版本 Rust 程序。Windows、禁用安装脚本或替换失败时使用 JS 启动器，仍需对应平台的二进制。网络等待、跨域 frame 和 AX 缓存需要重新加载配套扩展。
- 本地开发时先 `cargo build --release`，再运行 `target/release/agent-browser-cli restart`，用同一版本客户端和 daemon 测试。重启会清空已有快照引用和监听缓存。

运行 `node scripts/benchmark-browser.mjs --web --long` 会预热一次，测量 30 轮，核对订单页及 W3C PNG 规范页结果并关闭测试页。默认使用本地 release，可加 `--installed` 测 PATH 中的命令或 `--wrapper` 测 JS 启动器。用 `ABC_TEST_BROWSER`、`ABC_TEST_PROFILE` 指定实例。默认需要文件访问权限，也可将 `ABC_TEST_FIXTURE` 设为本地 HTTP 服务提供的订单样例网址。

## 快速自检

```bash
agent-browser-cli tabs
agent-browser-cli open https://www.baidu.com
```

成功时会返回：

```json
{
  "ok": true,
  "result": {
    "status": "success",
    "metadata": {
      "tabs_count": 1
    }
  }
}
```

## 常用命令

README 只保留快速入口；完整命令和浏览器操作 SOP 见 [skills/agent-browser-cli/SKILL.md](./skills/agent-browser-cli/SKILL.md)。

```bash
agent-browser-cli tabs
agent-browser-cli scan
agent-browser-cli exec 'document.title'
agent-browser-cli snapshot
agent-browser-cli click @e1
agent-browser-cli fill @e2 'text'
agent-browser-cli send-keys Enter --target @e2
agent-browser-cli mouse-click @e1
agent-browser-cli screenshot --full-page
agent-browser-cli save-pdf
agent-browser-cli network start
agent-browser-cli network list
agent-browser-cli console start
agent-browser-cli console list
agent-browser-cli open https://example.com --window --focus
agent-browser-cli open https://example.com --group-title demo
agent-browser-cli close --tab <tabId>
agent-browser-cli tabtree
agent-browser-cli tabtree --full
agent-browser-cli tabtree --profile <profile_label>
agent-browser-cli tabtree --tab <tabId>
agent-browser-cli lookup tab <tabId>
agent-browser-cli lookup browser <browser_id>
agent-browser-cli profile-label set work --profile <profile_id>
agent-browser-cli profile-label clear --profile <profile_id>
agent-browser-cli status
agent-browser-cli doctor
agent-browser-cli logs --tail 100
agent-browser-cli install-skill --dry-run
```

## 更新

完整版本记录见 [CHANGELOG.md](./CHANGELOG.md)。

ai一句话更新
```text
请阅读 https://github.com/sleepinginsummer/agent-browser-cli/blob/main/AI_INSTALL.md，按说明更新 CLI、重新下载插件 zip 到用户指定位置，用户手动加载 Chrome 扩展，并更新相关 SKILL.md。
```

升级时，将新版 ZIP 解压到原来加载的目录，在 `chrome://extensions` 重新加载扩展。直接从仓库加载的用户若旧路径已不存在，请改选 `assets/browser_bridge`，避免同时启用两份扩展。


## 卸载

先停止常驻服务：

```bash
agent-browser-cli stop
```

然后按需清理：

```bash
npm uninstall -g @sleepinsummer/agent-browser-cli
rm -f .agent-browser-cli.log .agent-browser-cli.lock
rm -rf ~/.agents/skills/agent-browser-cli
```

最后在 Chrome 扩展管理页中移除 `Agent Browser CLI Bridge` 扩展，或删除已加载的 `assets/browser_bridge` 扩展配置。



## 友情链接

- [LINUX DO - 新的理想型社区](https://linux.do/)
- [GenericAgent--复旦团队研发|仅仅~3K行代码 Self-Evolving Agent](https://github.com/lsdefine/GenericAgent/tree/main)

## 许可证

MITNC-1.0 (MIT + NO CLAUDE License). See [LICENSE](./LICENSE).
