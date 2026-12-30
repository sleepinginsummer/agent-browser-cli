# 任务、跨页读取与工作流

## 把新页放进任务

```sh
agent-browser-cli task create research
agent-browser-cli open https://example.org --background --task research
agent-browser-cli open https://example.net --background --task research
agent-browser-cli task tabs research
agent-browser-cli scan --task research --parallel 2 --text-only
agent-browser-cli search-tabs Example --task research
```

`task create` 省略名称时返回自动生成的 `task`。同名任务不能重复创建。任务、工作流和参数名接受 1 到 80 个 ASCII 字母、数字、下划线或短横线。`--task` 可放在子命令前后。`task tabs research` 等价于 `tabs --task research`，只展示在线成员。`tabs` 还支持 `--browser` 和 `--profile`。

任务只登记带 `--task` 的 `open` 成功创建的页面。CLI 比对打开前的标签列表、执行页的浏览器和配置、返回的 `opened_session_key` 以及上线后的会话。原执行页、同组页面、并发新开的其他页、网页自行打开的弹窗都不会被收编。无法确认时页面可能已经打开，CLI 保留它并报错。`--session` 和 `--group-title` 是分组选项，不授予任务权限。首次打开可用 `--browser`、`--profile` 指定环境。显式指定的 `open --tab` 执行页也必须在任务中。

单页操作先按任务及浏览器、配置筛选。只剩一页可省略 `--tab`，多页时请从 `task tabs` 复制完整 `session_key`，形如 `browser-id:profile-id:123`。短编号只有在筛选结果中唯一时可用。无匹配、歧义或任务外目标都会报错，不回退到默认页。

```sh
# 用实际 session_key 替换示例
key='browser-id:profile-id:123'
agent-browser-cli snapshot --task research --tab "$key" --compact
agent-browser-cli exec --task research --tab "$key" 'return document.title'
agent-browser-cli close --task research --tab "$key"
agent-browser-cli task finish research
```

`task finish research` 默认保留页面并删除任务记录。要同时关闭其余在线成员，结束前先用 `task tabs research` 核对，再改用 `task finish research --close`。成功关闭一页就移除对应键。遇到请求失败会停止，任务保留，已完成的关闭无法回滚。`not_closed` 列出保留或离线的键。录制中须先停止或取消。

`--task` 适用于 `open`、`tabs`、`tabtree`、`lookup tab`、`scan`、`search-tabs`、`snapshot`、`find`、`wait`、`exec`、`batch`、`workflow run`、`click`、`mouse-click`、`fill`、`send-keys`、`screenshot`、`save-pdf`、`network`、`console`、`close` 和 `record`。其中 `tabtree` 需选定单页。未接入的命令会拒绝该选项。任务内 `exec` 拒绝以 `{` 或 `[` 开头的脚本以阻止扩展指令，返回对象或数组时请写 `return ...`。

任务限制 CLI 的目标选择。它和其他调用共享浏览器、登录态与 daemon。省略 `--task` 的命令仍可访问原有页面，页面脚本也可能触发导航或弹窗。仅运行可信脚本和模板。会话标识由浏览器 ID、配置 ID 和标签编号组成。若浏览器重启后重新分配完全相同的三元组，CLI 无法识别页面代际，建议保留页面并重新建任务。

## 跨标签搜索和并行扫描

```sh
agent-browser-cli search-tabs '发票' --profile work --parallel 3
agent-browser-cli search-tabs 'example.org' --tabs-only
agent-browser-cli scan --all --parallel 4 --text-only
agent-browser-cli scan --tab 12,15 --tab 18 --parallel 2
```

- `search-tabs` 默认在所有匹配页的标题、URL 和 `scan --text-only` 正文中做忽略大小写的子串匹配。正文命中时返回最多 180 个字符的 `snippet`。`--tabs-only` 只检查标题和 URL，不请求正文。可用 `--tab`、`--browser`、`--profile`、`--task` 缩小范围。
- `scan --all` 或未指定页面的 `scan --parallel` 读取全部匹配页。重复 `--tab` 或传逗号列表可选多页，按参数顺序去重。默认并发 4，允许 1 到 16，`--timeout` 对每个页面分别生效。无任务的普通单页 `scan` 沿用原行为。
- 多页结果在 `result.tabs` 或 `result.matches`，另有 `tabs_count` 和逐页 `errors`。部分失败时 `ok` 为 `false`，仍保留其他成功结果。请检查 JSON 中的 `ok`。扫描可能改变 daemon 的默认会话，后续操作应显式选页。

## 保存参数化 batch

```sh
agent-browser-cli workflow save lookup <<'JSON'
[
  {"action":"fill","target":"#search","value":"{{query}}"},
  {"action":"click","target":"button[type=submit]"}
]
JSON
agent-browser-cli workflow run lookup --task research --tab "$key" --param query=apple
agent-browser-cli workflow run lookup --task research --tab "$key" --request-id lookup-001 --param query=apple
printf '%s' '{"query":"示例"}' | agent-browser-cli workflow run lookup --tab "$key" --params -
```

示例需要一个仍在线的任务页和对应的表单。`save` 接受 JSON 数组参数或标准输入，已有模板须显式 `--force` 才能覆盖。手写模板按原文数据保存，请勿写入真实凭据或其他敏感内容。`--param` 可重复，`--params` 接受 JSON 字符串映射，敏感参数建议从可信来源经标准输入传入，避免出现在命令行和历史记录中。

占位符只替换步骤中的字符串值，不替换 `action`、`js` 或字段名。替换只做一次，参数里的引号、换行和占位符保持为数据。缺少或多余参数会报错。运行时经过原有 batch 校验后在同一页顺序执行，支持 `--compact` 和 `--timeout`。失败不会回滚已执行步骤。`--request-id` 会原样传给 BatchArgs/batch 回执：同一 daemon、同一任务下相同 ID 且参数一致时返回已保存结果而不重复执行，可用 `agent-browser-cli result --request-id ID` 查询；回执不持久化，约 10 分钟后失效。

## 手动录制一个页面的操作顺序

```sh
agent-browser-cli record start example --task research --tab "$key"
agent-browser-cli fill '#search' apple --task research --tab "$key"
agent-browser-cli click '#submit' --task research --tab "$key"
agent-browser-cli record status --task research
agent-browser-cli record stop --task research
agent-browser-cli workflow run example --task research --tab "$key" \
  --param 'target_1=#search' --param value_1=orange --param 'target_2=#submit'
```

默认仍为已有的 CLI 录制：只有显式 `record start` 后，带同一任务且成功作用于指定会话的 CLI 操作才会追加。录制跨 CLI 进程持续，直到 `record stop` 保存为工作流或 `record cancel` 丢弃。空录制不生成文件。不会监听浏览器人工操作。

CLI 录制只存动作类型和顺序。普通 `fill` 和 `click` 可录制。成功的 `batch`（包括 `workflow run`）只要全部由 `fill`、`click`、`text`、`select`、`hover` 组成就可录制，其他组合整批跳过。`--append`、`--clear`、按键、脚本、等待和验证选项不会录入。选择器、输入值、页面内容、URL、请求与响应均不会进入录制文件。导出后每一步需提供 `target_N`，填写和选择还需 `value_N`。`record stop` 返回所需参数列表。

### 人工录制（--manual）

```sh
agent-browser-cli record start example --task research --tab "$key" --manual --timeout 600
# 此时在指定测试页中人工点击、填写和选择；不要执行会切换文档的导航
agent-browser-cli record status --task research
agent-browser-cli record stop --task research
agent-browser-cli workflow run example --task research --tab "$key" --param value_2=orange
```

只有 `record start --manual` 开启人工录制，省略 `--manual` 保持上面的 CLI 录制。`--timeout` 仅用于 `--manual`，是大于 0 的有限秒数，默认 600 秒。目标页仍按任务规则选定：必须属于该任务且在线，多页时必须用 `--tab` 指定完整 `session_key`，无法确认归属或找不到页面会直接报错，不会回退到其它页。任务已有录制、工作流同名或页面离线时不能开始。

人工录制不改扩展，复用现有 CDP 在目标页主文档的隔离世界安装监听，只监听同一文档上的 `click` 和 `change`，不会跟随新页面、子框架或其它标签页。记录的 CSS 路径固定由标签名和 `nth-of-type` 组成，例如 `html:nth-of-type(1) > body:nth-of-type(1) > div:nth-of-type(1) > button:nth-of-type(1)`；不读取也不保存文字、`id`、`class`、属性值、输入值、URL、请求或页面内容。`click` 记为 `click`；文本类输入和 `textarea` 的 `change` 记为 `fill`，`select` 的 `change` 记为 `select`；复选框和单选框由 `click` 记一次。输入值参数化：导出时使用 `{{value_N}}`（N 为步骤序号），运行前必须通过 `--param value_N=...` 补上，录制本身不读取值。密码、文件、隐藏字段，以及敏感 `autocomplete`（密码/一次性验证码/`cc-*`）、带敏感标记属性或敏感名称/`id` 的隐私字段会被排除，其 click/change 不会录入。

人工录制动作只在页面隔离世界内暂存；任务状态只保存模板名、选定会话、隔离世界标识和到期时间，不含动作路径或页面数据。`record stop` 会先解除监听并清理页面状态，再把动作导出为带固定安全路径与 `value_N` 占位符的工作流，然后清掉任务录制状态；空录制不生成文件。`record cancel` 解除监听、清理页面状态并丢弃录制。到达 `--timeout` 时页面内定时器自动解除监听并拒绝后续事件，之后 `status`/`stop` 会报超时并清理任务状态，不会导出工作流。页面导航、标签关闭，或无法定位主文档/隔离世界/事件目标时会明确报错，不会把失效监听当作正常停止或静默保存。`record stop` 只保存模板，不自动重放；需要人工检查模板后再用 `workflow run` 执行。

任务状态和模板分别保存在 `~/.agent-browser-cli/tasks/` 和 `~/.agent-browser-cli/workflows/`。任务状态含会话键，录制期间还含模板名、选定会话及动作类型；人工录制额外只保存隔离世界标识和到期时间，动作暂存在页面隔离世界中。每个名称使用独立文件锁及临时文件替换，Unix 上新建数据文件权限为 `0600`。同一任务的 CLI 调用串行，单次扫描内部可并行。
