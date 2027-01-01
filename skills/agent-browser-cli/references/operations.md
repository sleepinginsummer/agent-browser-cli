# agent-browser-cli 运维排障

## 增量、定位与跨域

- 控件增量首次返回基线。后续 `unchanged` 表示本次范围内没有控件差异，不能据此判断业务成功。删除项弃用，未删除的旧引用保留。出现 `baseline` 时全部换新。每个会话只保留最近一次快照，切换范围、翻页或 find 后重新核对引用。
- 完整 AX 默认最多复用 2 秒。静态长文档多次翻页时，从首次读取起使用相同的 `--ax-cache-ms 15000`（上限 30000）。页面更新或需要实时确认时用 `snapshot --fresh`。检查 `cache_hit` 时省略 `--compact`。动态页面不要依赖延长缓存。
- `find --role button --name 查询 --save-locator lookup --strict` 后用 `click locator=lookup --ensure`，JSON 中可直接用 `locator_target`。仅同一 daemon、会话、站点和路径有效。
- 切换 AX、控件、find 或翻页可能让同一 `@e1` 指向不同元素。只用最近一次结果中的编号，只有同范围增量明确保留的引用例外。
- 跨域先 `frames --tab "$key"` 看实际 frameId（与网址参数无关），再 `snapshot --tab "$key" --frame 4 --limit 10 --compact`。这里已经是控件快照。`textbox`、`tag="input"` 以及旧版的 `text` 都可能是输入框，直接 `fill '@f…' '内容' --ensure --tab "$key"`，按钮用 `click '@f…' --ensure --tab "$key"`。把示例引用换成完整返回值。find、fill、click 不接受 `--frame`。先操作再翻页，每次重新读取该 frame 都会让前一页 @f 失效。跨域检查无法保证父文档无遮挡。
- 在子文档里查询后，用 `wait --tab "$key" --frame 4 --text '查询完成'` 等可见结果，可加 `--selector '#out'`。无需再取快照，`--frame` 与 `--details` 互斥。引用编号变化本身不能证明查询成功。

## 提交回执与多页任务

- 要等新标签并限定目标地址，组合 `--wait-new-tab --wait-url '/preview'`，读取 `result.operation.new_tab.session_key` 后显式选页。只给 `--wait-url` 时核对原页。超时先核对页面，禁止盲目再点。
- 同页多步用 `batch`，支持 fill、click、text、select、check、press、wait、extract、assert、scroll、hover、find、snapshot。成功时 `--compact` 只输出最后一步的 JSON。写操作用新的唯一请求 ID，记录后再执行。下面的 `$rid` 由调用方指定。

```bash
agent-browser-cli batch --tab "$key" --request-id "$rid" '[
  {"action":"fill","target":"#name","value":"样例","ensure":true},
  {"action":"select","target":"#region","value":"sh"},
  {"action":"check","target":"#confirmed","checked":true},
  {"action":"click","target":"#submit","ensure":true,"wait_response":"POST /api/save","expect_json":{"success":true},"expect_text":"保存成功","wait_timeout":10}
]'
agent-browser-cli result "$rid"
```

- 单独等待用 `wait --selector '#result' --text '完成'`、`wait --url '/done'` 或 `wait --js 'window.ready === true'`。`wait --change '#orders'` 等下一次 DOM 变化，目标须已存在。`wait --response` 只接收注册之后的新响应。
检查 `ok`、校验通过的步数 `completed` 和从 1 开始的 `failed_step`。校验失败时点击可能已经发生。断线后查 `result "$rid"`，任务内带相同的 `--task`。running 继续查询，failed 或 unknown 先核实业务。回执保留 10 分钟，daemon 重启后丢失。`replayed:true`、`reexecuted:false` 表示复用结果，没有再提交。

执行中看 `completed`、`current_step` 和 `total_steps`。提交时加 `batch --request-id "$rid" --step-summary` 可在最终回执中查看各步动作与状态。即使本次 `--compact` 成功只显示最后一步，仍可用 `result "$rid"` 查摘要。失败时 `step_execution` 只描述当前步，`retryable` 针对整批。看到 `verify_state` 先核对业务，看到 `poll_result` 继续查回执。
超过 256 KiB 的回执保留状态、完成步数和重试提示，标记 `result_truncated:true`，摘要放得下才保留。重试时保持 `--step-summary` 选项一致。

### 多页和重复流程

只操作指定两页时用 `scan --tab 12,13 --parallel 2 --text-only --max-chars 150`，再用 `search-tabs "订单 1010" --tab 12,13` 搜索未截断的正文。`--text-only` 仍保留控件标记。不要因截断片段没有命中就认定整页不存在。
用 `task create research` 建任务，随后 `open https://example.org --task research --background`。仅新开的任务页属于该任务。用 `search-tabs '订单' --task research` 或 `scan --task research --parallel 2 --max-chars 2000`，检查逐页 errors。收尾用 `task finish research` 保留页面。仅对确认可关闭的任务页加 `--close`。
## 基本顺序

先执行目标命令，CLI 会按需启动 daemon。常用命令见 [主 Skill](../SKILL.md)。

只有目标命令失败、输出明确提示连接异常，或用户明确要求排障时，才看轻量状态：

```bash
agent-browser-cli status
```

再按需做完整自检：

```bash
agent-browser-cli doctor
agent-browser-cli logs --tail 100
```

`status` 的 `ok=true` 只表示命令执行成功；是否可用看 `healthy` 和 `summary`。
`daemon_not_running` / `running=false` 只表示当前未常驻；在尚未执行目标命令前，这通常是正常状态，不应阻塞任务。
如果尚未执行 `tabs` / `open` / `exec` / `scan`，不要因为 `doctor` 显示 API 端口未监听、扩展端口未监听就判断安装损坏；这些端口由 daemon 启动后监听。

## 页面操作结果不明确

| 现象 | 处理 |
| --- | --- |
| 保存后 `changed:0` | `--monitor` 只对比两个瞬间。优先在点击时注册 `--expect-text` 或 `--wait-response /api/save --expect-json '{"success":true}'`。已提交则只读核实。 |
| 提示 `click executed` | 点击已发生，后续校验失败。先核对业务状态，禁止直接重复提交。 |
| 批处理超时 | 用 `result ID` 查同一 daemon 的回执。`replayed:true` 和 `reexecuted:false` 表示复用了结果。失败不会回滚，未知需查业务。只有放在同一个 batch 的步骤受该 ID 保护。 |
| 无法确认弹窗 | 更新扩展并检查网页导航权限。用 `--wait-new-tab --wait-url /preview` 等新页。已打开时使用返回的完整 session_key，不重发点击。 |
| 找不到子页面控件 | `frames --tab "$key"`，再 `snapshot --tab "$key" --frame 4 --limit 10`。用最新 @f 引用填表，`wait --tab "$key" --frame 4 --text 完成` 验收。 |
| 差异快照重置 | 保持同一标签、范围、偏移和限制。切换 find、分页或重排后使用最新引用。静态长页完整 AX 可用 `--ax-cache-ms 15000`，需重采时用 `--fresh`。 |

## 参数化工作流与录制

保存可复用步骤时，模板里只写占位符。用 `--params -` 从标准输入传参数。先确认选择器仍指向预期控件，写操作的每次独立运行用新的请求 ID。

```sh
agent-browser-cli workflow save lookup '[{"action":"fill","target":"#q","value":"{{query}}"},{"action":"click","target":"#go","expect_text":"完成"}]'
printf '%s' '{"query":"样例"}' | agent-browser-cli workflow run lookup --tab "$key" --params - --request-id "$rid"
agent-browser-cli result "$rid"
```

仅在用户明确要求时，在任务创建的页面执行 `record start demo --manual --task research --tab "$key"`。默认 600 秒后停止监听。人工模式只处理主文档可信点击和变更，输入值用参数替代。不加 `--manual` 时录制同一任务的 CLI 动作。用 `record status --task research` 检查，`record stop --task research` 保存或 `record cancel --task research` 放弃。切换文档后不要假设录制仍在继续。

## 打开本地文件

`open` 支持 HTTP(S) URL、绝对 `file://` URL 和本机文件路径。相对路径以执行 CLI 时的当前目录为基准；支持 `~`、中文、空格和符号链接，符号链接会解析到真实文件。所有普通文件类型均可打开，目录会被拒绝。

```bash
agent-browser-cli open ./demo.html
agent-browser-cli open ./demo.html --timeout 15
```

本地文件要求 Chrome 扩展版本至少为 2.1，并在 `chrome://extensions` → Agent Browser CLI Bridge → 详情中开启“允许访问文件网址”。权限关闭时 `open` 会在创建标签前失败；`status` / `doctor` 会按 Profile 报告 `file_scheme_access`，但该可选能力不影响普通 HTTP(S) 健康状态。

输入分类规则：

- `./`、`../`、`~/`、绝对路径和显式 `file://` 表示本地文件；文件必须存在且是普通文件。
- 裸输入若对应当前目录中已存在的文件，文件优先；否则按 Web 地址处理。要强制打开网站，显式写 `https://`。
- 普通路径中的 `?` 和 `#` 是文件名字符；仅显式 `file://` URL 使用 query/fragment 语义。
- `localhost`、回环/私网 IP、单标签主机和 `.local` 的无协议地址默认使用 HTTP；其他域名默认 HTTPS；端口 80/443 分别强制 HTTP/HTTPS。
- 只支持 `http:`、`https:` 和 `file:`；其他显式 scheme 会返回 `unsupported_scheme`。
- 异平台路径会明确报错，例如 macOS/Linux 不会把 `C:\\Users\\...` 错当作网址。

本地文件 `open` 默认最多等待 10 秒，直到新标签成为可控制会话；可用 `--timeout` 调整。超时后标签会保留，错误结果包含稳定的 `error_code` 和 `opened_tab_id`。活动 `open` 成功后新标签成为默认会话，`--background` 不切换默认会话。

## 网络和控制台调试

`network` / `console` 需要扩展侧持续监听 CDP 事件。修改或升级扩展后，必须先让用户重载 Chrome 插件。

```bash
agent-browser-cli network start --tab <tabId>
agent-browser-cli network list --tab <tabId> --filter api
agent-browser-cli network detail <requestId> --tab <tabId>
agent-browser-cli network clear --tab <tabId>
agent-browser-cli network stop --tab <tabId>

agent-browser-cli console start --tab <tabId>
agent-browser-cli console list --profile "$profile" --tab "$tab_id" --level error
agent-browser-cli console clear --tab <tabId>
agent-browser-cli console stop --tab <tabId>
```

`network detail` 会截断大响应体并标记 `base64Encoded`，不要把巨大 body 粘到对话里。`network clear` 清请求缓存；`network stop` 会停止监听并清请求缓存。`console clear` 清日志缓存；`console stop` 会停止监听并清日志缓存。


`agent-browser-cli stop` / daemon idle 退出时会额外清理 daemon 内的 snapshot/@e 缓存，并通知扩展清理 network/console 调试缓存。

## 标签分组

多任务开新标签时可以用 session 或 group-title 把标签放入 Chrome 原生标签组。需要独立窗口时用 `open --window`；默认不聚焦，需要抢焦点时显式加 `--focus`；`--window --group-title` / `--window --session` 会把新窗口里的首个 tab 加入对应 tab group。分组只是整理浏览器标签，失败不影响开 tab 主流程。

```bash
agent-browser-cli open https://example.com --session research
agent-browser-cli open https://example.com --group-title "任务A"
agent-browser-cli open --window https://example.com
agent-browser-cli open --window --focus https://example.com
agent-browser-cli open --profile work https://example.com
```

`--session` 和 `--group-title` 都会作为标签组标题；两者同时传时优先使用 `--group-title`。

## JSON/CDP 逃生口

跨标签页、Cookie、CDP、扩展管理、浏览器内容权限时，用 JSON 指令：

```bash
agent-browser-cli exec '{"cmd":"tabs"}'
agent-browser-cli exec '{"cmd":"cookies"}'
agent-browser-cli exec '{"cmd":"cdp","tabId":303987837,"method":"Page.captureScreenshot","params":{"format":"png"}}'
```

CDP 点击优先三事件序列：`mouseMoved -> mousePressed -> mouseReleased`。首次 attach 可能出现 Chrome infobar，先发无害 `mouseMoved(0,0)` 预热。

## 文件上传

文件上传优先用 DataTransfer API，不优先使用 CDP `DOM.setFileInputFiles`：

```js
const input = document.querySelector('input[type=file]');
const file = new File(['content'], 'demo.txt', { type: 'text/plain' });
const dt = new DataTransfer();
dt.items.add(file);
input.files = dt.files;
input.dispatchEvent(new Event('input', { bubbles: true }));
input.dispatchEvent(new Event('change', { bubbles: true }));
return input.files.length;
```

## 运维入口

- 目标命令失败、扩展未连接、端口不一致、无可用标签页：看 `references/operations.md`。
- daemon 未运行但尚未执行目标命令：不要排障，直接继续执行 `tabs/open/exec/scan`。
- skill 安装：先 `agent-browser-cli install-skill --dry-run` 展示计划，用户确认后再 `agent-browser-cli install-skill`。
- 可自动执行的排障命令：`status`、`doctor`、`logs --tail`、`restart`、`stop`、`tabs`。
## 截图和 PDF

截图/PDF 必须让 CLI 写文件，不要把 base64 大段塞进上下文。命令只返回路径、字节数和少量元信息。

```bash
agent-browser-cli screenshot --full-page --out /tmp/full.png
agent-browser-cli screenshot --target '@e1' --out /tmp/button.png
agent-browser-cli screenshot --selector 'button[type=submit]' --format jpeg --quality 70 --out /tmp/button.jpg
agent-browser-cli save-pdf --out /tmp/page.pdf
agent-browser-cli save-pdf --paper a4 --landscape --scale 0.9 --out /tmp/page.pdf
```

`screenshot` 默认截当前视口；`--full-page` 截全页；`--target` 和兼容别名 `--selector` 二选一，目标既可以是 `@e` 也可以是 CSS selector。没有 `--out` 时，截图写到 `/tmp/agent-browser-cli-screenshots/`。

`save-pdf` 默认 `paper=a4`、`scale=1.0`、`print-background=true`；需要关闭背景时用 `--no-print-background`。没有 `--out` 时，PDF 写到 `/tmp/agent-browser-cli-pdfs/`，默认文件名来自清理后的页面标题。

如果封装命令失效，用 `exec` 调 CDP 后由脚本落盘，仍然避免把 base64 粘到对话里。

## exec 使用规则

长脚本可直接用 `exec --stdin`，已有文件用 `exec --file`。两者与位置脚本互斥。

需要等待页面变化时使用 `--wait-js`，不要在脚本里固定 `setTimeout`：

```bash
agent-browser-cli exec --tab <tabId> 'document.querySelector("button").click()' --wait-js 'return document.body.innerText.includes("完成")' --wait-timeout 3
```

`exec` 中使用 `await` 必须显式 `return`，否则结果可能是 `null`。

`exec` / `scan` 的 `--timeout` 就是页面脚本的执行预算（默认 60 秒），超时由 daemon 判定；CLI 会多等 5 秒，好让 daemon 自己的错误信息先返回。`--wait-timeout` 只是脚本内部的等待，不能超过 `--timeout`。

基础感知和按需排障：

```bash
agent-browser-cli tabs
agent-browser-cli tabtree
agent-browser-cli tabtree --browser "$browser_id" --tab "$tab_id" --full
agent-browser-cli lookup tab <tabId>
agent-browser-cli lookup browser <browser_id>
agent-browser-cli lookup profile work
agent-browser-cli tabs --profile work
agent-browser-cli profile-label set work --profile <profile_id>
agent-browser-cli scan --tabs-only
agent-browser-cli scan --profile work --tab <tabId> --text-only
agent-browser-cli close --tab <tabId>
agent-browser-cli status
agent-browser-cli doctor
agent-browser-cli logs --tail 100
```

`scan` 默认会按页面结构裁剪超长列表：保留前几条，插入一行 `[FAKE ELEMENT] N more items hidden, selector: ...`。看到这行说明后面还有内容被省掉了，需要时用 `--text-only` 或 `exec` 读完整列表，不要把它当成页面真的少了元素。

### 单步操作示例

```bash
agent-browser-cli snapshot --limit 200
agent-browser-cli snapshot --offset 200 --limit 200
agent-browser-cli snapshot --details
agent-browser-cli click '@e1'
agent-browser-cli fill '@e2' 'hello'
agent-browser-cli fill '@e2' --clear
agent-browser-cli fill '@e2' ' world' --append
agent-browser-cli send-keys --target '@e2' 'Enter'
agent-browser-cli mouse-click '@e3'
```

### 标签与 Profile

- `tabs` 返回 browser_id、profile_id、profile_label、tab_id 和 session_key。同号标签用完整 session_key 或补充浏览器和配置范围。
- `tabtree` 按浏览器、配置、标签分层，过滤后保留父节点。默认截断 URL 并省略 session_key，完整输出用 `--full`。
- `lookup tab` 可反查浏览器和配置。标签名只允许英文、数字、连字符、下划线和点。用 `profile-label set` 校验 daemon 内唯一性，清除用 `profile-label clear --profile <profile_id>`。弹窗设置不能保证跨配置唯一。

慢页面要把等待和监控分开：

```bash
agent-browser-cli click '@e1' --wait-js 'return document.body.innerText.includes("完成")' --wait-timeout 10 --monitor
```

已知异步提示时优先用 `click '#refresh' --expect-text '刷新完成' --wait-timeout 10`，一条命令完成点击和等待。复杂条件用 `--wait-js`。`--monitor` 只比较操作前后的两个瞬间，`changed:0` 也可能表示异步结果尚未出现，不能据此重试提交。

Chrome 右上角“正在控制你的浏览器”是 `chrome.debugger.attach` 的正常提示，不是 daemon 常驻状态。普通 CDP 命令空闲后会延迟约 30 秒自动 detach；30 秒内同一 tab 继续执行 CDP 会复用连接并重新计时。network/console 持续监听期间不会自动 detach，停止监听或清理时才释放。

弹窗处理：扩展默认不改写业务页面的 `alert` / `confirm` / `prompt`。只有 CLI 页面执行命令期间临时抑制弹窗，结束后恢复；如果怀疑页面原生弹窗行为异常，先让用户重载扩展和页面。

## daemon 未运行

典型状态：

```json
{ "summary": "daemon_not_running", "running": false }
```

处理：

```bash
agent-browser-cli restart
agent-browser-cli status
```

浏览器任务中优先执行 `tabs/open/exec/scan` 自动启动 daemon；只有自动启动失败或需要排障时再 `restart`。`doctor` 不会自动启动 daemon。

## Chrome 显示正在控制浏览器

Chrome 顶部或右上角出现“正在控制你的浏览器”通常是正常现象。扩展执行 CDP / debugger 命令时会临时调用 `chrome.debugger.attach`，命令结束、连接关闭或 daemon 空闲退出后会 `detach`，所以提示可能出现、消失、下一次命令再出现。

处理：不要仅凭这个提示判断扩展未连接或 daemon 异常。只有同时出现目标命令失败、`extension_not_connected`、端口不一致、或日志里有 attach/detach 错误时，才继续排查。

## 扩展未连接

典型状态：

```json
{ "summary": "extension_not_connected", "connection": { "extension_connected": false } }
```

处理：

1. 确认 Chrome 已打开。
2. 确认已加载 `assets/browser_bridge` 扩展。
3. 确认扩展 popup 中的端口等于 `doctor` 输出的 `configured_port`。
4. 在 `chrome://extensions` 点击扩展“重新加载”。
5. 执行：

```bash
agent-browser-cli status
```

## 没有可用标签页

典型状态：

```json
{ "summary": "no_active_tabs", "connection": { "active_tabs": 0 } }
```

处理：打开一个普通 `http/https` 页面。不要只停留在 `about:blank`、`chrome://` 或扩展页。

## 端口不一致

典型状态：

```json
{ "summary": "port_mismatch" }
```

处理：

```bash
agent-browser-cli restart
agent-browser-cli doctor
```

如果需要修改扩展端口，必须先说明影响并取得用户确认：该命令会写入 `~/.agent-browser-cli/config.json`，运行中的 daemon 会重启。

```bash
agent-browser-cli set-extension-port <port>
```

## 查看日志

日志固定在：

```text
~/.agent-browser-cli/logs/daemon.log
```

查看最近 100 行：

```bash
agent-browser-cli logs
```

查看最近 N 行：

```bash
agent-browser-cli logs --tail 200
```

`logs` 只输出纯文本日志，不输出 JSON，也不支持 `--follow`。

## 重启和停止

```bash
agent-browser-cli restart
agent-browser-cli stop
```

`restart` 会重新读取配置并启动 daemon；`stop` 只停止 daemon。

## 重新安装 skill

安装命令会写用户目录并创建软链接。必须先 dry-run 展示真实计划：

```bash
agent-browser-cli install-skill --dry-run
```

用户确认后执行：

```bash
agent-browser-cli install-skill
```

脚本化场景可用：

```bash
agent-browser-cli install-skill --yes
```

默认实体安装目录：

```text
~/.agents/skills/agent-browser-cli
```

Codex、Claude、Kimi CLI、Cursor、Gemini 等已存在的 skill 父目录只创建软链接，不复制多份实体文件。已存在且不是软链接的目标不会被覆盖，`--yes` 也不会覆盖。
