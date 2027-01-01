---
name: agent-browser-cli
description: 使用 agent-browser-cli 操作真实 Chrome，按语义定位、增量读取、批量填表、校验点击响应、跨标签搜索、录制工作流、截图/PDF 及 Cookie/CDP 排障。
---

# agent-browser-cli

在用户指定范围内直接打开链接、浏览和读取，无需另行确认。提交、删除或修改状态前核对授权，范围不清时先问。只返回任务需要的内容，避免输出凭据和大段页面源码。daemon 按需启动，不必先查状态。

## 高频任务决策表

| 任务 | 优先使用 |
|---|---|
| 获取页面标题、URL 或少量 JSON 数据 | `exec --fast --compact` |
| 获取纯文本 / 多行文本（不要 JSON 转义） | `exec --fast --raw` |
| 查找按钮、输入框等控件 | `find --compact` |
| 普通查询找不到控件（Shadow DOM / 同源 iframe） | `find --deep --compact` |
| 连续执行多个已知操作 | `batch --compact` |
| 一次读取多条结构化数据 | `batch` 里的 `extract`（配合 `fields` / `filter`） |
| 搜索后等结果变化并提取 | `batch`：`fill` → `click`/`press`（`wait_change` 或 `wait_response`）→ `wait` → `extract` |
| 点击后确认接口成功 | `click --wait-response` + `--expect-json` |
| 提交类操作防止重复执行 | `batch --request-id` + `result` 查询回执 |

核心原则：已知所有步骤时优先合并成一次 `batch`；只需最终结果时加 `--compact`；只读轻量查询优先 `exec --fast`；普通定位失败时检查 `--deep`（开放 Shadow DOM / 同源 iframe）和跨域 `frames`；能在浏览器侧过滤的数据尽量不要全量返回；有副作用的提交动作必须保留校验或回执。

## 选页和执行

已知目标时直接用 `--tab "$key"`。多浏览器或标签号重复时用完整 session_key，或用 `--browser` 和 `--profile` 限定范围。没有匹配时不要换页猜测。新页用 open 返回的 opened_session_key。具名选项可放在命令前后或子命令之间，位置参数保持原顺序。

```bash
agent-browser-cli tabs --profile work
agent-browser-cli open https://example.org --profile work --background --timeout 15
agent-browser-cli exec --tab "$key" 'return document.title'
agent-browser-cli exec --file "/tmp/page checks.js" --tab "$key" --timeout 20
agent-browser-cli screenshot --tab "$key" --out /tmp/page.png
```

open、exec、snapshot 的 `--timeout` 按秒计算。长脚本可用 `exec --stdin` 配合带引号的 heredoc（最多 1 MiB）。脚本显式 return，轻量查询按需加 `--fast --compact`。截图加 `--full-page` 截全页，或 `--selector` 截元素，保存文件即可。

## 按需要读取

- 已知 CSS 或明确的角色、名称时直接操作。同名按钮用 `find --role button --name 详情 --context '订单 211' --strict --compact`，有歧义再用 `--root` 限定容器。
- `LOCATOR_AMBIGUOUS` 或严格定位命中多个元素时，不要原样重试。已有唯一业务属性可用 `click '.mail-item[data-id="m-15"]' --deep`。只知道标题时用 `find --deep '商务合作' --strict --compact`，核对唯一结果后再用其最新 `@eN`。跨 Shadow DOM 优先用目标自身属性。
- 读取正文用 `scan --tab "$key" --text-only --max-chars 2000`。检查 truncated，截断时不能断言整页没有目标。
- 看首屏用 `snapshot --viewport --compact`，看屏外控件用 `--controls`。重复读取相同范围加 `--diff`。unchanged 只代表该范围无控件差异。
- 完整无障碍树用 `snapshot --compact`，按 next_offset 翻页。实时重采用 `--fresh`。翻页、切换范围或重新 find 后只用最新引用。虚拟列表行变化时重新定位。
- 开放影子树或同源 iframe 用 `find --deep`。跨域先 `frames`，再按实际 frameId 读 `snapshot --frame ID`。

## 操作和核验

```bash
agent-browser-cli fill '#q' '关键词' --tab "$key" --ensure
agent-browser-cli click '#next' --tab "$key" --wait-url '/done' --wait-timeout 10
agent-browser-cli wait --tab "$key" --selector '#result' --text '完成' --timeout 10
```

- `--ensure` 等元素可操作。点击时用 `--expect-text` 等新提示，已有文本用 `wait --text`。新页用 `--wait-new-tab` 并读取 result.operation.new_tab.session_key。避免固定休眠。
- 保存时用 `--wait-response 'POST /api/save'` 限定方法和完整路径，配合 `--expect-json '{"success":true}'` 核对业务结果。仅用 URL 子串可能匹配轮询，HTTP 200 也可能是业务拒绝。
- 同页多步用 batch。写入时将填写和最终点击放在同一批，执行前记录唯一的请求 ID。步骤字段用下划线，只有 fill、click 支持 ensure，select 用 option.value。按页面替换示例中的选择器、路径和校验字段。

```bash
agent-browser-cli batch --tab "$key" --request-id "$rid" '[
  {"action":"fill","target":"#name","value":"样例","ensure":true},
  {"action":"click","target":"#save","ensure":true,"wait_response":"POST /api/save","expect_json":{"success":true}}
]'
agent-browser-cli result "$rid"
```

只读提取示例 `batch '[{"action":"extract","target":"article","deep":true,"fields":{"name":".title","price":".price"},"filter":{"field":"name","contains_any":["赞助","合作"],"exclude":"退订","ignore_case":true},"limit":3}]' --compact`。`extract.filter` 支持字段：`contains`、`contains_any`、`exclude`、`ignore_case`、`field`（仅配合 `fields`，省略时跨所有字段匹配），均先过滤再按 `limit` 截断。Shadow DOM 中点击自定义组件时，优先 `find --deep` 或直接定位内层可点击元素，不要只点外层宿主标签。

检查 `completed`、`failed_step` 和 `step_execution`。`retryable` 针对整批操作。遇到 `next_action:poll_result` 继续查 `result ID`，遇到 `verify_state` 先核实页面和业务结果，禁止盲目重试。需要逐步摘要时，提交时加 `--request-id ID --step-summary`。
遇到 `check_listener` 核对监听条件和扩展版本，`refine_locator` 需重新定位。回执有 `result_truncated:true` 时只根据保留的进度判断，缺失的数据另做只读查询，不要为取回结果重放提交。

## 按需查阅

[命令参考](references/operations.md) 包含跨域 frames、缓存、命名定位、回执、多页任务、录制、上传、PDF、网络、控制台和 CDP 排障。仅在明确要求时录制。用 `--version`、`capabilities` 检查本地 CLI，扩展能力另行核实。
