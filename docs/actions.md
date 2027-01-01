# batch 与 wait 命令

`batch` 在同一标签页顺序执行一组动作，`wait` 等待页面条件成立。两者都可以用 `--tab`、`--browser`、`--profile` 选择会话，也可以在命令任意位置加全局 `--task` 限定到任务创建的页面。未指定会话时沿用 daemon 的默认选页规则；会话在命令开始时选定一次，执行期间网页切换标签不会改变目标。

以下示例中的选择器和文本请替换为实际页面内容。命令输出均为 JSON；用 `batch --compact` 时成功只输出最后一步的结果。

## batch

### 命令形式与参数边界

```sh
agent-browser-cli batch '[{"action":"text","target":"#out"}]'
printf '%s' '[{"action":"text","target":"#out"}]' | agent-browser-cli batch
```

- `STEPS` 是 JSON 数组，省略时从标准输入读取。数组不能为空，每一步必须是带小写 `action` 的对象；未知动作、未知字段和错误类型会直接报错。
- 服务端会在执行第一步之前反序列化并校验整个数组。任一步参数非法时一步都不会执行；运行中某一步失败则立即停止，已完成的步骤不会回滚。
- `--timeout` 是整个 batch 共享的超时，默认 `30` 秒，必须满足 `0 < timeout <= 2147483`（受浏览器定时器上限约束）。超时可能发生在某一步执行期间，此时页面可能已经产生部分修改。
- `--tab`、`--browser`、`--profile` 选择目标页；在任务范围内还可用完整 `session_key` 或唯一短编号。`--task` 是全局参数。
- `--compact` 在成功时只打印 `result.last`。失败或回执被截断时打印完整的可用响应，避免误把缺失数据当作最后一步返回了 null。
- `--request-id ID` 在 daemon 内保留 10 分钟回执。ID 不能为空且最多 128 字节，任务名最多 80 字节。同一任务、相同 ID 和参数会复用原结果并带 `replayed: true`。参数不同会报错且不执行。省略 `step_summary` 等同于 false，重试时不能切换摘要选项。
- 最多保留 128 条回执。超过 256 KiB 时首次仍返回完整结果，缓存标记 `result_truncated: true`，保留原成功或失败状态、完成步数和重试提示，舍弃大结果和错误详情。摘要放得下才保留。
- 成功响应形如 `{"ok":true,"result":{"session_key":"...","completed":2,"last":{...}}}`；失败响应包含 `ok:false`、`completed`（已完成的步骤数）、从 1 起算的 `failed_step` 和 `error`。
- CLI 在提交前发现 JSON 或步骤参数非法时，将 `completed: 0` 和修正提示以 JSON 写入标准错误，退出码为 1。提交请求出现通信错误也以相同方式报错，状态为 `unknown`，有 ID 时先查回执，否则先核对页面。
- 用 `result ID` 查询同一任务的回执。运行时返回 `completed`、`current_step`（从 1 开始，尚未进入步骤时为 null）、`total_steps` 和 `next_action: "poll_result"`。回执从结束起计时，daemon 重启或过期后查不到记录，重复提交可能再次执行。
- `batch --request-id ID --step-summary` 在最终回执的 `step_summary` 中列出每一步的 `step`、`action`、`status`（`completed`、`failed`、`not_executed` 或 `unknown`）。摘要不包含参数、页面内容或返回值。成功时用 `--compact` 可稍后通过 `result ID` 查摘要。
- `step_execution` 描述失败步骤。点击监听注册失败或定位明确拒绝操作时为 `not_executed`。已确认点击或按键成功但等待校验失败时为 `executed`，包括整批超时。派发结果不明时为 `unknown`。步骤失败不代表业务操作失败。
- `check_listener` 表示检查监听条件和扩展支持。遇到 `LOCATOR_AMBIGUOUS` 或 `LOCATOR_NOT_FOUND`，查看 `matched`。首步匹配失败时按 `refine_locator` 缩小范围或重新定位。已有步骤完成时先核实业务，不能直接重跑整批。
- `retryable` 表示整批重新执行是否安全。按 `next_action` 修正参数（`fix_request`）、检查目标页（`check_target`）、调整超时（`check_timeout`）或等待容量释放（`retry_later`）。已保存的失败仍会复用原回执，确认安全后重新执行需换新 ID。任务异常退出或回执缺失时返回 `unknown`。遇到 `verify_state` 先核实业务结果，禁止自动重试。

### 步骤参数

动作名区分大小写，必须使用下面列出的英文小写入法；对象不接受未列出的字段。除特别说明外，`target` 不能为空，支持 CSS 选择器、当前快照的 `@eN` 引用以及语义目标（如 `role=button[name="保存"]`）。

- `fill`：`target`、`value`、可选 `ensure: false`。`value` 为字符串；`ensure` 为真时等待元素可见、可用且位置稳定。
- `click`：`target`、可选 `ensure: false`、`wait_response`、`expect_text`、`expect_json`、`wait_url`、`wait_new_tab`、`wait_timeout`。`wait_response`、`expect_text`、`wait_url` 非空时才会校验；`expect_json` 必须与 `wait_response` 同时使用且为 JSON 对象；`wait_timeout` 默认 `3` 秒，必须为正且不超过剩余 batch 时间。响应状态不在 `200..400` 范围内会报错，但点击本身已经执行；各项校验的语义见下文“click 结果校验”。
- `text`：`target`。读取目标元素文本。
- `select`：`target`、`value`。目标必须为可用 `<select>`，且存在同值且可用的选项；执行后触发 `input` 和 `change` 事件。
- `check`：`target`、可选 `checked`（默认 `true`，别名 `value`）。支持复选框和单选框；单选框不能取消选中。
- `press`：可选 `target`、`key`（别名 `keys`）。`key` 非空，用空格分隔多个按键段，每段可用 `+` 连接修饰键 `alt`、`ctrl`/`control`、`cmd`/`meta`、`shift`、`mod`（macOS 为 cmd，其他平台为 ctrl）；按键名支持 `enter`/`return`、`escape`/`esc`、`tab`、`backspace`、`delete`、`space`、`arrowup`/`up` 等方向键、`home`、`end`，以及单个 ASCII 字母或数字。提供 `target` 时先聚焦该元素。
- `wait`：字段与 `wait` 命令的条件相同，见下文；条件校验失败会在整批执行前报错，等待时间不会超过 batch 剩余预算。
- `assert`：必须且只能指定 `text`、`equals`、`value`、`checked`、`url` 之一。`url` 不能同时带 `target`；`value`/`checked` 必须带 `target`；`text`/`equals` 可省略 `target`（默认检查 `document.body`），`url` 和 `text` 非空。`text` 与 `url` 按子串匹配，`equals`、`value`、`checked` 按严格相等判断。
- `scroll`：`target`、`x`（别名 `delta_x`）、`y`（别名 `delta_y`），三者不能全省略。只有 `target` 且没有 `x`/`y` 时把元素滚动到视口中间；提供 `x`/`y` 时按位移滚动，省略的一轴按 `0` 处理。
- `hover`：`target`。将鼠标移动到元素矩形中心。
- `find`：与快照筛选相同的字段，列出匹配控件；始终按控件列表模式执行。
- `snapshot`：支持 `offset`（默认 `0`）、`limit`（默认 `200`，有效范围按 `1..=1000` 截断）、`max_chars`（正整数，`0` 非法）、`controls`、`viewport`、`details` 三者最多互斥选一个、`query`/`root`/`role`/`name`/`label`/`text`/`placeholder`（提供时非空）、`deep`、`strict`。筛选或 `controls` 模式与 `details` 不兼容。

### extract：文本提取与结构化字段提取

原有提取方式继续可用：

```json
{"action":"extract","target":"#price","field":"text"}
{"action":"extract","target":"#price","attribute":"data-amount"}
{"action":"extract","target":".item","all":true}
```

- 普通单元素提取返回该元素的文本（`innerText`，不存在时退回 `textContent`）；`field` 可选 `text`、`html`、`value`、`checked`，`attribute` 可提取属性名。`field` 与 `attribute` 不能同时出现。
- `all: true` 返回所有匹配 `target` 的文本数组，也接受可选的正整数 `limit` 截断；使用 `all` 时 `target` 必须是 CSS，不能使用 `@eN` 引用。

结构化字段提取用 `fields` 把输出字段名映射到相对于每个目标元素的 CSS 选择器，配合 `limit` 限制目标条数：

```json
{"action":"extract","target":".product","fields":{"name":".title","price":".price"},"limit":3}
```

- `target` 必须是 CSS 选择器，服务端按文档顺序查找全部匹配元素；省略 `limit` 时提取全部匹配，`limit` 必须是大于 `0` 的整数（负数和 `0` 报错）。
- 每个 `fields` 键作为结果对象字段名，值是该目标内部的 CSS 选择器；字段名不能为空白，选择器不能为空，`fields` 至少包含一项，且不能与 `field`、`attribute` 或 `all` 同时使用。
- 返回值为数组，每个元素是所有字段组成的对象。字段选择器在对应目标元素内查找第一个匹配节点并读取文本；目标内缺少该字段时，该字段值为 `null`，不会省略键，也不会让整步失败。
- `target` 匹配不到任何元素时返回空数组 `[]`。目标或字段选择器语法非法、读取失败时整步返回错误。
- `limit` 只限制返回的目标条数，按文档顺序截取前 N 条。

### batch 示例

填充并提交，只输出最后一步结果：

```sh
agent-browser-cli batch --compact '[
  {"action":"fill","target":"#q","value":"手机"},
  {"action":"click","target":"#go"},
  {"action":"text","target":"#out"}
]'
```

从标准输入提交，等待保存完成并校验结果：

```sh
agent-browser-cli batch --timeout 20 <<'JSON'
[
  {"action":"fill","target":"#name","value":"示例"},
  {"action":"click","target":"#save","wait_response":"/api/save","wait_timeout":5},
  {"action":"wait","selector":".toast","text":"已保存","timeout":5},
  {"action":"assert","target":"#status","value":"saved"}
]
JSON
```

提取前三件商品的名称和价格：

```sh
agent-browser-cli batch --compact '[
  {"action":"extract","target":".product","fields":{"name":".title","price":".price"},"limit":3}
]'
```

页面有三个 `.product`，第三个缺少 `.price` 时，可能的输出为：

```json
[{"name":"甲","price":"10"},{"name":"乙","price":"20"},{"name":"丙","price":null}]
```

兼容旧写法提取全部商品标题，并限制前两条：

```sh
agent-browser-cli batch --compact '[
  {"action":"extract","target":".product .title","all":true,"limit":2}
]'
```

需要重试时使用固定请求 ID，随后可单独查询回执：

```sh
agent-browser-cli batch --request-id order-save-1 '[{"action":"click","target":"#save"}]'
agent-browser-cli result order-save-1
```

## click 结果校验

`click` 命令与 batch 的 click 步骤共享同一套点击后校验：CLI 参数使用 kebab-case（如 `--wait-response`、`--expect-json`、`--wait-url`、`--wait-new-tab`），batch JSON 字段使用 snake_case（如 `wait_response`、`expect_json`、`wait_url`、`wait_new_tab`）。等待监听都会在点击触发前注册，点击只执行一次；校验失败时错误信息以 `click executed` 开头，表示点击已经发生，不回滚页面修改。等待时间由 `--wait-timeout` / `wait_timeout` 控制，默认 `3` 秒；在 batch 中还会被剩余总超时截断。

- `--wait-response 'POST /api/save'` 或 `"wait_response":"POST /api/save"` 匹配方法和完整路径，忽略查询串。普通字符串沿用 URL 子串匹配。点击前先注册，只接收随后发起的非预检请求，要求状态码 200–399。返回 `operation.response` 的 requestId、url、status 和 resourceType。注册与实际点击有时间差，同方法同路径的并发请求仍可能混淆，应同时校验业务字段。
- `--expect-text` 或 `expect_text` 等待点击后新增或改变的提示。已有文本用 `wait --text`。仅样式切换可能漏判。
- 点击已执行但后续校验失败时，返回 `error_code=CLICK_VERIFICATION_FAILED`、`executed=true`、`retryable=false`。超时、断连或缺少这些字段时先核实页面及回执，避免重复提交。
- `expect_json` / `--expect-json <JSON>`：必须与 `wait_response` / `--wait-response` 同时使用，值必须是 JSON 对象。响应体由扩展内部读取并校验，不传给 daemon：响应体必须是合法 JSON 对象；期望对象的每个顶层字段都必须在响应对象中存在，且值按深度严格相等比较（嵌套对象和数组也必须完全相等；响应可以带额外字段）。期望 JSON 序列化后最多 `64 KiB`，响应体最多 `1 MiB`。字段缺失、值不匹配、响应不是合法 JSON 对象、正文超限都会明确失败；响应正文不会出现在结果或错误信息中。成功后结果包含 `operation.expected_json`。
- `wait_url` / `--wait-url <子串>`：等待被点击标签页的 URL 在点击后包含指定子串，成功时结果包含 `operation.url`（实际匹配到的 URL）。与 `wait_new_tab` 同时使用时，URL 条件作用于新标签页。
- `--wait-new-tab` 或 `wait_new_tab` 在点击前注册等待。扩展通过 [Chrome 导航事件](https://developer.chrome.com/docs/extensions/reference/api/webNavigation#event-onCreatedNavigationTarget) 的 `sourceTabId` 匹配来源，避免后台页打开新页时误认前台页。缺少该 API 时兼容 `openerTabId`。成功后使用 `operation.new_tab.session_key` 指定新页，标题和窗口编号可能尚不可用。后续 batch 步骤仍操作原页。

```sh
agent-browser-cli click '#save' --wait-response /api/save --expect-json '{"ok":true,"order":{"id":7}}'
agent-browser-cli click '#open' --wait-new-tab --wait-url /orders --wait-timeout 5
agent-browser-cli batch '[
  {"action":"click","target":"#save","wait_response":"/api/save","expect_json":{"ok":true},"wait_timeout":5},
  {"action":"click","target":"#open","wait_new_tab":true,"wait_url":"/orders"}
]'
```

## wait

### 命令形式与参数边界

```sh
agent-browser-cli wait --selector '#result' --text '完成' --timeout 10 --interval 0.2
agent-browser-cli wait --url '/done' --timeout 15
agent-browser-cli wait --change '#result'
agent-browser-cli wait --js 'return document.querySelectorAll(".row").length === 3' --timeout 5
agent-browser-cli wait --response '/api/orders' --timeout 20
```

- 条件参数：`--selector`（别名 `--target`，可单独使用或与 `--text` 组合）、`--change`、`--text`、`--url`、`--js`、`--response`（别名 `--wait-response`）。字符串条件不能为空。
- 必须且只能选择一种条件：`--selector` 可以单独使用或与 `--text` 组合；`--change`、独立的 `--text`、`--url`、`--js`、`--response` 之间不能混用，也不能再和 `--selector` 混用（`--selector` + `--text` 除外）。
- `--selector` 和 `--change` 只接受 CSS 选择器，不接受 `@eN` 快照引用。
- `--timeout` 默认 `30` 秒，必须满足 `0 < timeout <= 2147483`；`--interval` 默认 `0.1` 秒，也必须在此范围内，轮询间隔实际不小于约 `0.02` 秒。
- `--tab`、`--browser`、`--profile` 选择页面；全局 `--task` 限定任务页面。

### 条件语义

- `--selector`：元素出现即可；元素一开始存在时立即成功。
- `--selector` + `--text`：元素存在且其 `innerText` 包含指定子串。
- 独立 `--text`：`document.body.innerText` 包含指定子串。
- `--change`：等待指定元素或其子树发生下一次 DOM 变化；执行时元素必须已经存在，否则直接报错。
- `--url`：`location.href` 包含指定子串。
- `--js`：表达式或脚本会被反复求值，返回真值即成功。脚本以 `return` 开头时按异步函数体执行，可在 `return` 表达式中使用 `await`（例如 `return (await fetch('/api/state')).ok`）；其他情况按表达式求值（也可直接写返回真值的表达式）。语法错误会结束等待并报错。
- `--response`：先监听网络响应，再等待 URL 包含指定子串的新响应，成功值为响应对象（需包含数字状态码）。

成功响应形如 `{"ok":true,"result":{"session_key":"...","matched":true,"value":...}}`：`--selector`、文本、`--url` 等条件的 `value` 为条件匹配值/URL 字符串，`--response` 返回响应对象。超时或条件错误返回 `{"ok":false,"error":"wait failed: ..."}`。

### wait 示例

等待结果区域出现指定文本：

```sh
agent-browser-cli wait --selector '#result' --text '保存成功' --tab 12 --timeout 10 --interval 0.2
```

等待 URL 变化后检查页面标题：

```sh
agent-browser-cli wait --url '/orders' --timeout 15
agent-browser-cli exec --fast --compact 'return document.title'
```

等待 JS 条件（元素数量达到 3）：

```sh
agent-browser-cli wait --js 'return document.querySelectorAll(".row").length === 3' --timeout 5
```

等待新的接口响应：

```sh
agent-browser-cli wait --response '/api/orders' --timeout 20
```

在 batch 中复用同一套条件等待：

```sh
agent-browser-cli batch --timeout 20 '[
  {"action":"click","target":"#submit"},
  {"action":"wait","response":"/api/submit","timeout":10},
  {"action":"wait","selector":".toast","text":"提交成功","timeout":5}
]'
```
