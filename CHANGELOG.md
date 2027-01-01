# 更新日志

所有重要变更都会记录在这里。日期使用北京时间自然日。

## v1.2.0 - 2027-01-01

- `batch --request-id` 支持用 `result ID` 查询运行进度。新增 `--step-summary`，可在最终回执中查看每步动作和状态。执行任务异常退出时回执转为 `unknown`，不会一直占用运行中的名额。
- 失败时通过 `step_execution`、`retryable` 和 `next_action` 区分当前步骤的执行状态和整批重试风险。定位未命中或匹配多个元素时报告匹配数，点击已确认后整批超时仍保留执行状态。
- 超过 256 KiB 的回执标记 `result_truncated`，保留完成进度和校验状态。兼容旧客户端省略摘要选项的请求指纹，修复 `--timings` 在批处理预检或通信失败时缺失的问题。
- 更新 Agent Skill，增加真实 Chrome 回执与 Qwen4 判断测试，修正飞书测试文档写入和刷新回读流程。回执仍只保存在当前 daemon 内，更新重启后需先核对未确认的操作。

## v1.1.0 - 2026-12-31

- `wait --deep` 和批量操作支持嵌套的开放 Shadow DOM。`click` 和批量 `press` 可在触发前监听目标区域变化，`extract` 支持按字段和关键词过滤后再限制数量。
- 新增 `exec --fast --raw` 纯文本输出和全局 `--timings` 分段耗时统计。计时信息写入标准错误流。
- 后台标签页的 `--ensure` 会重新确认目标和位置，减少误点已被替换的控件。更新 Agent Skill，并分离本地回归、真实浏览器和外站测试。

## v1.0.2 - 2026-12-30

- 扩展已连接时，即使没有普通网页，也能使用 `open` 打开首个页面或通过 `profile-label` 设置、清除别名。多个空配置同时在线时，请用 `--profile` 或 `--browser` 指定目标。
- 修复 `status` 和 `doctor` 将空标签页列表误判为扩展断连的问题。`lookup browser/profile` 与 `tabtree` 也会显示没有网页的连接。无需重装扩展。

## v1.0.1 - 2026-12-30

- 修复后台标签暂停绘制时 `fill --ensure` 已写入却一直等待动画帧的问题。前台仍在下一帧回读，后台在输入事件处理后回读。校验过程不会重复填写。
## v1.0.0 - 2026-12-30

### 重大变更与架构升级

- **原生入口与扩展升级**：Unix 安装优先使用原生 Rust 入口；Chrome 扩展目录重构为 `assets/browser_bridge`（v2.4），新增 `webNavigation` 权限以准确识别新开标签页来源。升级到 1.0.0 时需同步更新并重载扩展。
- **许可证切换**：许可证调整为 `MITNC-1.0`（MIT + NO CLAUDE）。

### 新增能力

- **同路径并发请求精准关联**：`click` 与 `batch` 的 `click` 步骤新增 `--match-request` / `match_request`（支持请求体/URL 子串或请求体 JSON 字段子集过滤）；多条同路径请求并发在途时，`expect_json` 改为多候选队列串行校验，不再因先返回的无关响应误判失败。
- **复杂页面稳定性增强**：
  - `--ensure` 遮挡检测精确报告遮挡节点（`obscured by <tag#id.class>`）与视口外状态（`outside viewport`），方便定位弹窗或 Loading 遮罩。
  - `fill --ensure` 增加下一帧（`requestAnimationFrame`）回读校验，捕获 React/Vue 受控组件异步把输入弹回旧值的情况并明确报 `VALUE_REVERTED`。
  - `wait` 新增 `--stable-ms <1..=60000>`（配合 `--selector` / `--text`），要求条件成立后连续静默指定毫秒数无 DOM 变更，解决骨架屏与异步列表加载抖动。
- **浅层 AX 快照与长页缓存优化**：`snapshot` 新增 `--depth <1..=64>` 参数透传浅层无障碍树采集；daemon 完整 AX 缓存节点上限从 `12,000` 提升至 `30,000`；`snapshot --fresh` 跳过前置版本检查减少一次页面脚本往返。
- **语义定位、跨域、批处理与工作流**：新增 `find` 语义定位与命名定位器（`--save-locator`）、跨域 `frames` 控件快照与操作、`snapshot --diff` / `--controls` / `--viewport` 增量与分级感知、`batch` 批处理与 `--request-id` 幂等回执、`click` 结果校验（`--wait-response` / `--expect-json` / `--expect-text` / `--wait-url` / `--wait-new-tab`）、多页任务（`task` / `search-tabs` / `scan --parallel`）与工作流录制（`workflow` / `record`）。
- **AI 友好 CLI 体验**：支持具名选项跨子命令自由排列、高频安全参数别名（`--tab-id` / `--output` / `--fullpage` 等）、精简参数错误提示、`--version` / `-V`、`capabilities` 离线能力查询以及 `exec --stdin` 标准输入脚本；精简主 Skill，低频说明移至 `references/operations.md`。

## v0.3.8 - 2026-12-10

### 安全

- 扩展移除页面侧 DOM 桥（按 `TID` 元素转发 `cookies` / `cdp` 等命令）。此前任意网页都能借它在任意站点读取 Cookie、调用 CDP；现在 content script 只允许查询连接状态。

### 修复

- `exec` / `scan` 的 `--timeout` 现在真正控制页面脚本预算，不再在服务端写死 15 秒 / 30 秒；CLI 会在服务端预算之外再多等 5 秒，让结构化错误先返回。
- 开 `--monitor` 时服务端最坏会串行跑多段 `--timeout`（exec 3 段，click / fill / send-keys 5 段，mouse-click 8 段）；CLI 的等待预算按这个段数计算，页面慢时不会再提前断开、拿不到结果。
- `scan` 恢复 Python 版就有的长列表裁剪：保留前几条并插入 `[FAKE ELEMENT]` 提示；此前每次 scan 都会白跑一次 `findMainList` 并把结果丢掉。findMainList 与 HTML 提取合并到同一次页面调用。
- 删掉页面脚本里遗留的调试 `console.log`：此前每次 `scan` / `get_html` 都会往页面控制台打大对象，污染 agent 读到的 console 输出。
- `scripts/sync-version.mjs` 改用 `fileURLToPath` 定位仓库根，修掉 Windows 上 URL 路径带盘符导致的发布脚本失败。
- 扩展执行 `exec` 时，单行多语句脚本带 `return` 不再只跑第一句：识别出顶层 return 就整段按函数体执行。
- 扩展批处理引用 `$N.xxx` 取不到值时返回明确错误，不再抛出 `"objectId":undefined` 的 JSON 解析异常。
- 刚 `open` 的标签页立刻用 `--tab` 操作时，会先等扩展推送会话（最多 1.5 秒），不再偶发报“会话ID 未连接”。
- `send-keys` 在后台标签页不再静默无效：发送前临时开启焦点模拟，键盘事件能送进页面，结束后恢复，且不会把用户的标签页切到前台。
- `--monitor` 恢复真实 diff：按元素签名比较前后 HTML，返回变化元素数量和有代表性的变化片段，不再拿页面开头 2000 字符充数。
- 所有页面脚本和 CDP 调用显式携带 session_key，不再临时改 `default_session_key`；并发多标签页操作不会串到别的 tab。
- `close` 只在确认标签页已关闭后删本地会话；扩展报错时保留会话。标签页 ID 解析失败改为明确报错，不再静默发 `tabId=0`。
- 旧连接断开的清理只作用于自己注册的会话，避免重连竞态把新会话标成断开。
- `status` / `doctor` 使用 WebSocket 真实绑定结果；端口被其他程序占用时报告 `extension_port_unavailable` / `port_held_by_other`，不再显示“一切正常”。
- api-token 文件被删除时 daemon 会自动补写，CLI 遇到 401 会等 token 恢复后重试，不再误判成 daemon 未启动并空等 15 秒。
- `smart_truncate` 统一按字符判断和截断，CJK 页面不再被误标 `[TRUNCATED]` 或超出字符预算。
- npm 包装层在子进程被信号杀死时返回非 0。
- daemon 日志超过 5MB 时在启动前转成 `daemon.log.1`。
- 扩展后台上限：去掉每次 service worker 启动的全量 content script 重注入；daemon 不在时探测改为 1→30 秒退避；只有可能新开标签页的操作才等 200ms 收敛窗口。
- 页面 HTML 提取里残留的旧项目提示字符串改为中性标记。
- 删掉 `simphtml_opt.js` 末尾遗留的 `optHTML()` 自调用：注入后原本会先整页分析一次再丢掉结果，等于每次 `scan` / `get_html` 的 DOM 分析翻倍。
- monitor 的纯删除场景也会报变化：after 侧没有新元素时改在 before 侧找消失的元素，不再谎报 `changed: 0`。
- 扩展的 `browserId` 改为持久化，service worker 重启后不再生成新 ID 导致会话漂移和 `--browser` 过滤失准。
- 扩展的 Cookie 去重键补上 path 和分区（CHIPS），同名同域的分区 Cookie 不再被合并丢失。
- 移除「标题含 streamlit 的页面不接管」这条历史过滤：这类页面现在会正常出现在 `tabs` 里，也能被控制。

## Chrome 扩展 v2.3

- 新增 `_locales`（`en` / `zh_CN`），扩展名称与摘要走 `__MSG_extName__` / `__MSG_extDescription__`，商店可为中文用户展示中文摘要，语言列表新增中文（简体）。
- 新增 `store-listing/`：商店“概述”正文的中英文文案与发布步骤，概述正文补充一句话安装、手动安装步骤和 skill 安装位置。
- 移除页面侧 DOM 桥；探测退避；不再在 service worker 启动时全量重注入 content script；`graceMs` 由 daemon 声明收敛窗口。
## Chrome 扩展 v2.2

- 调整弹窗布局，将连接配置和 Cookie 列表分为两个标签页，支持跟随系统切换深浅主题。
- Cookie 列表支持筛选、单条复制和批量复制；Profile 标识符支持点击复制。
- 文件网址访问未启用时提供扩展详情页入口；非 HTTP(S) 页面读取 Cookie 时给出明确提示。

## v0.3.7 - 2026-08-02

### 修复

- Chrome 扩展不再全局移除页面 CSP 响应头或 meta 标签；升级时会清理旧版持久化的动态规则，避免与 Tampermonkey 等注入脚本共同导致 YouTube renderer 满载卡死。受 CSP 限制的页面执行继续使用现有 CDP fallback。

## 已发布

## v0.3.4 - 2026-05-19

### 修复

- 修复 daemon 非 graceful 退出后扩展侧 CDP attach 状态残留，导致后续 exec/CDP fallback 报 `Another debugger is already attached` 的问题。

### 调整

- 调整 `agent-browser-cli` skill 的默认操作流程：浏览器任务优先直接执行 `tabs` / `open` / `exec` / `scan`，由 CLI 按需自动启动 daemon。
- 明确 `daemon_not_running` / `running=false` 只是未常驻状态，不能在尚未执行目标命令前阻塞任务。
- 将 `status` / `doctor` / `logs` 收敛为目标命令失败、连接异常或用户明确排障时才使用的诊断入口。

## v0.3.3 - 2026-05-18

- `tabtree` 默认改为 compact 输出，截断长 URL 并省略 `session_key` 以降低 token 消耗；新增 `tabtree --full` 输出完整 URL 和 `session_key`。
- 优化 `tabtree` 实现，daemon 锁内只复制必要会话字段，锁外完成排序和 JSON 组装。
- Chrome 扩展 popup 增加 label 唯一性提示：推荐用 CLI 设置 label 以校验当前 daemon 内跨 Profile 唯一性。
- 平台 npm 包打包时默认对复制后的原生二进制执行 `strip`，减小发布体积；本地 `target/release` 二进制保持不变。
- 新增 `tabtree` 树形查询命令，支持按 `tab_id`、`profile_id/profile_label`、`browser_id` 过滤，并保留 browser → profile → tab 父子节点；原先临时增加的 `profiles` / `browsers` 摘要命令已移除，统一使用 `tabtree` / `lookup`。
- 新增 `lookup tab|browser|profile` 反查命令，可由 `tab_id` 反查 `browser_id` / `profile_id` / `profile_label`，或由 `browser_id` 反查所属 profile。
- 移除扩展默认注入的全局 `alert` / `confirm` / `prompt` 重写，改为 CLI 页面执行期间临时抑制弹窗并在命令结束后恢复原生函数。
- 新增 `profile-label set|clear`，并在 Chrome 扩展 popup 中支持设置 Profile Label；label 冲突时 CLI 按歧义处理，不参与内部路由主键。

## v0.3.2 - 2026-05-17

### 修复

- 修复长 URL 页面中 `snapshot` 后立即使用 `@e` 可能误报 `ref expired` 的问题。

## v0.3.1 - 2026-05-17

### 新增

- 新增 `logs`：读取 `~/.agent-browser-cli/logs/daemon.log`，支持 `--tail`。
- 新增 `doctor`：输出 JSON 诊断信息，不自动启动 daemon。
- 新增 `install-skill`：支持 `--dry-run` 和 `--yes`，用于安装/更新 Agent skill。
- 增强 `status`：新增 `healthy`、`summary`、`message`，保留旧字段。
- 新增 `snapshot`：基于 Chrome Accessibility Tree 生成 `@e` 操作引用，支持 `--offset`、`--limit`、`--details`、`--tab`。
- 新增高层操作命令：`click`、`fill`、`send-keys`、`mouse-click`，支持 `--monitor`、`--wait-js`、`--wait-timeout`。
- 新增 `screenshot`：支持视口截图、全页截图、元素截图、PNG/JPEG、默认落盘目录。
- 新增 `save-pdf`：支持纸张、横向、缩放、打印背景、默认文件名清理和 50MB 上限。
- 新增 `network` 调试命令：`start`、`list`、`detail`、`clear`、`stop`。
- 新增 `console` 调试命令：`start`、`list`、`clear`、`stop`。
- 新增多浏览器 / 多 Chrome Profile 会话隔离：扩展上报 `browser_id`、`profile_id`、`profile_label`，daemon 内部使用 `session_key = browser_id:profile_id:tab_id` 路由。
- CLI 主要浏览器命令新增 `--browser` 和 `--profile`，支持按浏览器实例和 Profile 过滤/定位 tab。
- `tabs` 输出新增 `browser_id`、`profile_id`、`profile_label`、`tab_id`、`session_key`。
- `open` 新增 `--session` 和 `--group-title`，支持 Chrome 原生 tab group。
- `open` 新增 `--window`，支持新开独立 Chrome 窗口。
- `open` 新增 `--focus`，只有显式传入时才请求聚焦窗口。
- `open --window --group-title/--session` 支持对新窗口首个 tab 创建 Chrome tab group。
- 新增 `close --tab <tabId>`，通过扩展原生 `chrome.tabs.remove` 关闭标签页。
- Chrome 扩展新增图标，显示名改为 `Agent Browser CLI Bridge`。

### 调整

- `open` 返回结构改为以新打开目标为主：`opened_tab_id`、`opened_session_key`、`window_id`、`window`、`group`。旧执行通道移入 `metadata.executor`，避免 AI 误用旧 tab。
- daemon 在默认 session 失效时会回退到当前 active session，避免重启后卡在旧 `session_key`。
- `snapshot`、`@e` 缓存、调试缓存、截图/PDF、network/console 等路径统一按 `session_key` 隔离。
- daemon stdout/stderr 日志固定写入用户目录，不再落到当前目录或 npm 包目录。
- npm wrapper 设置 `AGENT_BROWSER_CLI_PACKAGE_DIR`，方便全局安装后定位内置 skill。
- `network stop` / `console stop` 会停止监听并清理对应缓存。
- daemon 退出时清理 daemon 缓存，并通知扩展清理 network/console 调试缓存。
- skill 文档重写为 Agent 操作 SOP，明确 `scan`、`snapshot`、`exec/CDP` 的职责边界，并补充多 Profile、多浏览器、`open --window`、`--focus` 和 `opened_tab_id` 使用说明。

### 验证

- 已覆盖真实 Chrome 场景：百度搜索、页面扫描、DOM 定位、输入/点击、截图、PDF、network/console 监听、缓存清理、tab group、关闭测试 tab。
- 已覆盖多 Profile 字段上报、`tabs --profile`、`tabs --browser --profile`、`exec/scan/snapshot/click/fill/send-keys/mouse-click/screenshot/save-pdf/network/console --profile --tab`、`open` tab/window/background/focus/group/session 组合。
- 已执行 `cargo fmt --check`、`cargo check`、`cargo build`、`cargo test`、`node --check`、`npm pack --dry-run`。

## v0.2.10-extension - 2026-05-15

### 调整

- Chrome 扩展默认不抢占系统前台窗口。
- `Page.bringToFront` 这类可能聚焦浏览器的行为改为显式 `allowFocus=true` 才执行。

## v0.2.9 - 2026-05-15

### 修复

- 同步平台包版本，保证 npm 包与 Rust crate 版本一致。

## v0.2.8 - 2026-05-15

### 新增

- 支持自定义 Chrome 扩展 WebSocket 监听端口。
- 新增 `set-extension-port <port>`，写入 `~/.agent-browser-cli/config.json`。
- daemon 运行中修改端口时自动重启，使新端口立即生效。

## v0.2.7 - 2026-05-15

### 调整

- 发布版本 `0.2.7`。
- 整合 release/publish 流程，为后续多平台包发布做准备。

## v0.2.6 - 2026-05-15

### 新增

- 支持 Linux ARM64 平台包。

### 文档

- 更新 Chrome 扩展安装说明，推荐从 Release 下载 `chrome-extensions.zip`。
- 补充 Linux 与 WSL 使用前提。

## v0.2.5 - 2026-05-13

### 调整

- 准备 `0.2.5` 发布。
- 更新支持平台说明。
- 改进 Chrome 扩展右侧提示角标，并补充文档说明。
- 增加 GenericAgent 友情链接。

## v0.2.4 - 2026-05-13

### 调整

- 准备 `0.2.4` 发布。
- 改进 release notes 保留逻辑。
- 增加 Linux 构建验证。

## v0.2.3 - 2026-05-12

### 修复

- 修复 Release npm artifact 匹配逻辑，让发布产物查找更稳健。
- 更新 `Cargo.lock` 到 `0.2.3`。

## v0.2.2 - 2026-05-12

### CI

- npm token 不存在时跳过 npm publish，避免发布流程失败。
- 增加 npm 发布 GitHub Actions 工作流。
- 调整 macOS Intel runner。

## v0.2.1 - 2026-05-11

### 移除

- 移除旧 Python runtime，CLI 主链路切换到 Rust 实现。

## v0.2.0 - 2026-05-11

### 新增

- 新增 Rust npm CLI release。
- 通过 npm 包分发 Rust CLI。

### 文档

- 补充性能参考和延迟数据说明。

## v0.1.1 - 2026-05-11

### 修复

- CLI 关闭时主动关闭 bridge，避免连接残留。

### 文档

- 补充安装指引，强调替换项目路径占位符。

## v0.1.0 - 2026-05-09

### 新增

- 新增 `open 命令。
- 支持通过 Chrome 扩展原生创建标签页。
- 建立基础浏览器控制 CLI 能力。
