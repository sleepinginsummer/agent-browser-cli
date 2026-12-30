<div align="center">

# agent-browser-cli

让 AI 直接接管你正在用的真实 Chrome：不用重开空白浏览器、不用反复扫码登录，毫秒级看懂页面、填表点按钮、查接口和截长图。

真实登录态复用 · Rust 毫秒级响应 · 语义定位 · 批量操作与幂等回执 · 同路径并发接口校验 · 跨域 iframe · Agent Skill

<p>
  <a href="https://chrome.google.com/webstore/detail/lagdcijjomlmjdankfoejpnmcajpencl"><img src="https://img.shields.io/badge/Chrome_Web_Store-安装扩展-4285F4?logo=googlechrome&logoColor=white" alt="从 Chrome 应用商店安装扩展"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli"><img src="https://img.shields.io/badge/CLI-agent--browser--cli-2ea44f" alt="CLI agent-browser-cli"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli/blob/main/LICENSE"><img src="https://img.shields.io/badge/License-MITNC--1.0-red.svg" alt="License MITNC-1.0"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli"><img src="https://img.shields.io/badge/sys-win%2Fmac%2Flinux-0078D6?labelColor=0078D6&color=C0C0C0" alt="sys win/mac/linux"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli/releases"><img src="https://img.shields.io/badge/release-v1.0.0-orange" alt="release v1.0.0"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli/pulls"><img src="https://img.shields.io/badge/PRs-welcome-brightgreen" alt="PRs welcome"></a>
</p>

[速度实测](#速度实测) · [同类工具对比](#同类工具对比) · [AI 一句话安装](#ai-一句话安装) · [手动安装](#手动安装) · [Chrome 扩展](#chrome-扩展) · [常用命令](#常用命令) · [更新日志](CHANGELOG.md) · [卸载](#卸载)

中文 | [English](README_EN.md)

</div>

## 它是什么

平时让 AI 帮你操作网页后台、查线上数据、填复杂表单时，最烦的就是两件事：**要么每次重开一个没登录态的空白浏览器，要么一次操作等好几秒、还把整页几万行 HTML 全塞进上下文烧光 Token。**

`agent-browser-cli` 通过一个轻量 Chrome 扩展（`assets/browser_bridge`）连上你日常正在用的 Chrome，把你已有的登录态、Cookie、多 Profile 标签页直接变成一组**原生 Rust 命令行工具**，专门给 Codex、Claude Code、OpenCode、pi 等 AI Agent 调用。

---

## 速度实测

所有核心路径已用 **Rust 原生入口 + 本地常驻 daemon + 增量快照** 重写。以下为 Apple Silicon Mac + Chrome for Testing 159 端到端实测中位数（含每次新启 CLI 进程，详见 [性能复测报告](docs/performance.md)）：

| 常见操作 | Rust 原生入口 (P50) | JS 兼容启动器 (P50) | 提速倍数 |
| --- | ---: | ---: | ---: |
| 执行简单 JS（`exec`） | **4.3 ms** | 33.8 ms | **~7.9×** |
| 精准语义定位按钮（`find`） | **6.2 ms** | 42.1 ms | **~6.8×** |
| 读取首屏视口控件（`snapshot --viewport`） | **6.2 ms** | 37.9 ms | **~6.1×** |
| 视口无变化增量检测（`--diff`） | **5.6 ms** | 38.2 ms | **~6.8×** |
| 读取 303 个控件完整订单页（`--controls`） | **11.5 ms** | 51.1 ms | **~4.4×** |
| 长页浅层 AX 骨架（`--depth 3` / 局部 AX） | **3.0 ms / 0.2 ms** | — | 绕开全量长页瓶颈 |

除了快，它还非常省 Token（以 303 控件订单页实测，按 `o200k_base` 计）：

- 全量控件：`7,236` Token → 仅看首屏视口：**`348` Token** → 精准找一个按钮：**`22` Token** → 页面没变化增量：**`3` Token**。

---

## 同类工具对比

| 对比维度 | agent-browser-cli (v1.0.0) | Playwright MCP / Puppeteer | 通用浏览器 AI 插件（如 Kimi / Claude 等） |
| --- | --- | --- | --- |
| **登录态与 Cookie** | 直接复用你正在用的真实 Chrome，免扫码免重登 | 默认新开干净浏览器，需折腾持久化目录或频繁重登 | 复用当前浏览器登录态，但通常局限于插件自带侧边栏 |
| **单次命令响应速度** | **4–12 ms**（Rust 原生入口 + daemon 复用） | 通常几百 ms 到数秒（Node/协议往返开销大） | 多依赖截图 + 视觉模型逐帧识别，每步常需数秒 |
| **上下文 Token 消耗** | 极低（视口/控件/增量 `--diff`/浅层 `--depth` 按需取） | 容易一次性吐出整页大树，上下文膨胀快 | 频繁传整页截图或大段页面内容，消耗较高 |
| **复杂后台稳定性** | 内置 `--ensure` 遮挡元素诊断、受控输入框下一帧回读防弹回、`wait --stable-ms` 骨架屏防抖 | 需自己写大量等待和重试逻辑 | 偏视觉坐标点击，遇弹窗遮罩、受控表单或骨架屏易点空 |
| **同路径并发接口校验** | 支持 `--match-request` 按请求体过滤 + 多候选 `expect_json` 串行校验 | 容易在并发同路径请求时串台 | 主要观察页面视觉变化，难以直接校验底层接口请求与响应 |
| **多步操作与本地联动** | 支持 `batch --request-id` 原子执行与回执，可无缝联动本地代码、终端、SSH 和数据库 | 易接入本地工具，但多步需来回多轮模型调用且无内置回执 | 偏浏览器内单步交互，难以嵌入本地开发终端与自动化脚本 |
| **模型自由度与友好度** | 具名参数顺序自由排列 + 常见别名兼容，适配任意 Agent/小模型（双模型首答正确率 **95%**） | 严格 Schema，小模型易传错字段或顺序 | 通常绑定各自平台内置模型，无法自由切换本地/第三方模型 |

---

## 它最擅长做什么

- **帮 AI 操作真实业务后台**：管理后台、ERP、低代码平台、审批单、复杂表单提交，直接复用你已经登录好的账号。
- **前端 Debug 与自动化回归**：看控制台报错、抓接口请求、校验点击后接口返回值（`--wait-response` + `--expect-json`）、截长图或元素图确认样式。
- **多标签批量巡检与采集**：用 `scan --parallel` 并发扫多个标签页，用 `search-tabs` 跨页搜正文，用 `task` 隔离任务新建的页面。
- **可复用的工作流**：同页多步直接一条 `batch` 搞定，也能按需 `record` / `workflow` 沉淀重复流程。

---

## AI 一句话安装

把下面这句话直接发给你的 AI（Codex / Claude Code / OpenCode / pi）：

```text
请阅读 https://github.com/sleepinginsummer/agent-browser-cli/blob/main/AI_INSTALL.md，按说明安装 CLI、加载 Chrome 扩展，并添加 `skills/agent-browser-cli/SKILL.md`。
```

## 手动安装

### npm 全局安装（推荐）

```bash
npm install -g @sleepinsummer/agent-browser-cli
agent-browser-cli --version
agent-browser-cli tabs
```

Unix（macOS / Linux）下安装时会自动优先链接对应平台的 Rust 原生二进制；无需手动启动 daemon，执行任意命令时按需自动拉起。

### 从源码构建

```bash
cargo build --release
./target/release/agent-browser-cli tabs
```

- 支持平台：macOS (arm64 / x64)、Linux (x64 / arm64)、Windows (x64，含 WSL 2.0.0+，建议 Windows 11 22H2+ 开启 `networkingMode=mirrored`)。

---

## Chrome 扩展

1. 推荐直接从 [Chrome 应用商店](https://chrome.google.com/webstore/detail/lagdcijjomlmjdankfoejpnmcajpencl) 安装扩展，装完即可直接用，无需手工写配置文件。
2. 如需加载开发版或离线包：打开 `chrome://extensions`，开启「开发者模式」，点击「加载已解压的扩展程序」，选择仓库里的 `assets/browser_bridge` 目录。
3. 不确定环境或端口是否连通？直接让 AI 帮你跑 `agent-browser-cli doctor` 排查，或按 [AI_INSTALL.md](AI_INSTALL.md) 一步引导完成。
4. 升级到 `v1.0.0` 时，扩展目录已从旧路径迁至 `assets/browser_bridge`（v2.4，新增 `webNavigation` 权限用于精准识别新开标签页来源），请移除旧扩展后重新加载，避免同时启用两份。

---

## 常用命令

具名选项支持放在子命令前后任意位置（例如 `--tab 12 snapshot` 和 `snapshot --tab 12` 等价），也兼容 `--tab-id`、`--output`、`--fullpage` 等常见别名：

```bash
# 查看标签页与树形结构
agent-browser-cli tabs --profile work
agent-browser-cli tabtree

# 快速看页面（按需挑最轻的）
agent-browser-cli snapshot --tab "$key" --viewport --compact      # 首屏控件（~6 ms）
agent-browser-cli snapshot --tab "$key" --controls --diff         # 增量变化（无变化仅 3 Token）
agent-browser-cli snapshot --tab "$key" --depth 3                 # 浅层 AX 骨架（~3 ms）

# 语义定位与稳健操作
agent-browser-cli find --role button --name 详情 --context '订单 211' --strict
agent-browser-cli fill '#q' '关键词' --tab "$key" --ensure        # 自带遮挡检测与防弹回回读
agent-browser-cli click '#save' --tab "$key" --ensure \
  --wait-response 'POST /api/save' --match-request '{"id":211}' \
  --expect-json '{"ok":true}' --wait-timeout 10

# 骨架屏防抖等待与长脚本标准输入
agent-browser-cli wait --tab "$key" --selector '#table' --stable-ms 300
agent-browser-cli exec --tab "$key" --stdin <<'JS'
return document.title;
JS

# 一次提交多步并带幂等回执
agent-browser-cli batch --tab "$key" --request-id order-1 '[
  {"action":"fill","target":"#name","value":"示例","ensure":true},
  {"action":"click","target":"#submit","ensure":true,"wait_response":"POST /api/save"}
]'
agent-browser-cli result order-1

# 截图、能力查询与诊断
agent-browser-cli screenshot --tab "$key" --full-page --out /tmp/page.png
agent-browser-cli capabilities
agent-browser-cli doctor
```

更多细节文档见 [docs/actions.md](docs/actions.md)、[docs/locators.md](docs/locators.md)、[docs/frames.md](docs/frames.md)、[docs/workflows.md](docs/workflows.md) 和 [docs/performance.md](docs/performance.md)。

---

## 更新与卸载

### 更新

完整变更记录见 [CHANGELOG.md](CHANGELOG.md)。

```bash
npm install -g @sleepinsummer/agent-browser-cli@latest
```

升级后记得在 `chrome://extensions` 刷新扩展，并按需同步 `skills/agent-browser-cli/SKILL.md`。

### 卸载

```bash
agent-browser-cli stop
npm uninstall -g @sleepinsummer/agent-browser-cli
rm -f .agent-browser-cli.log .agent-browser-cli.lock
rm -rf ~/.agents/skills/agent-browser-cli
```

最后在 Chrome 扩展管理页移除 `Agent Browser CLI Bridge` 即可。

---

## 致谢与友情链接

本项目的浏览器桥接思路最初提取并改造自 [GenericAgent](https://github.com/lsdefine/GenericAgent) 项目中的 Web 工具链，感谢原项目提供的启发。

- [LINUX DO - 新的理想型社区](https://linux.do/)
- [GenericAgent](https://github.com/lsdefine/GenericAgent/tree/main)

## 许可证

MITNC-1.0 (MIT + NO CLAUDE License). See [LICENSE](./LICENSE).
