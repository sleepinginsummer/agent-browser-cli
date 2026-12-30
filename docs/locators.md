# 定位器：行上下文与命名规则缓存

## `find --context`：按行上下文筛选

`find --context TEXT` 按控件所属行/条目的上下文文本筛选。上下文取控件最近的
`article`、`tr`、`[role=row]` 或 `li` 容器的可见文本（归一化空白，最多 160 个字符），
匹配方式为不区分大小写的子串匹配。为避免读取用户输入，包含 `input`、`textarea` 或
`contenteditable` 的行不生成上下文。

```sh
# 在同一行里找“详情”按钮，但限定订单 5 所在的条目
agent-browser-cli find 详情 --role button --context "订单 5"

# 行上下文可以和 --root 一起使用，先限定 CSS 容器再按行筛选
agent-browser-cli find --context "订单 5" --root main --role button
agent-browser-cli find 详情 --context "订单 5" --root 'main article:nth-of-type(5)'
```

`--context` 可以和 `--role`、`--name`、`--label`、`--text`、`--placeholder`、关键词
`query`、`--root` 组合；仍按原有的可见性、`@e` 引用和 `--strict` 规则返回结果。
行上下文只在开放 Shadow DOM 和同源 iframe 中按现有 `collect` 规则读取。

## 命名定位器：`find --save-locator NAME`

`find` 成功后可以把本次**定位规则**保存到当前 daemon 的会话内存缓存中：

```sh
agent-browser-cli find 详情 --context "订单 5" --save-locator order-5-detail
agent-browser-cli find --role button --name 保存 --root main --save-locator save-btn
```

保存的是规则本身：查询词、`root`、`role`、`name`、`label`、`text`、`placeholder`、
`context`、`deep`、`strict` 以及 find 时的 `viewport` 选项，不是某个 DOM 节点或 `@e`
引用。名称只能包含 1 到 80 个 ASCII 字母、数字、下划线或短横线。`--save-locator`
只能用于 `find`，不能和 `find locator=NAME` 同时使用。

保存后直接用命名定位器：

```sh
agent-browser-cli click locator=order-5-detail
agent-browser-cli fill locator=order-5-detail --clear
agent-browser-cli fill locator=order-5-detail "新值"
agent-browser-cli find locator=order-5-detail --compact
```

### 作用域和内存缓存

- **只存在 daemon 内存里**：不写磁盘、不写配置、不跨 daemon 重启保留，也不跨会话共享。
  关闭标签页、重连为不同会话或 daemon 退出后，名称会失效，需要重新执行
  `find --save-locator`。
- **同一会话**：按当前 `session_key` 查找。`click/fill/find locator=NAME` 解析到的会话
  必须就是保存时的那个会话；在其他标签页使用会报错，不会猜测或回退。
- **同一 origin 和页面路径**：保存时只记录 `origin`（协议、主机、端口）和 URL 的
  `pathname`。使用的页面必须具有相同的 origin 和路径；导航到其他站点或路径会明确报错。
  同一路径下 URL 查询串和 hash 改变不影响作用域判断。
- **不保存 URL 查询串**：保存的只有 origin 和 pathname，URL 中的 `?token=...` 等查询串
  以及 `#fragment` 都不会进入缓存，也不会出现在错误信息里。
- **不保存输入值**：`fill` 的值、`append` 等输入参数从不写入定位器缓存；每次 `fill`
  使用本次请求传入的值。缓存也不保存 DOM 快照、`@e`、`backendNodeId` 或元素坐标。
- **不重放动作**：缓存只缓存定位规则，不记录也不重放 `click`/`fill` 等动作及其副作用。

### 使用前重新检查

每次使用 `locator=NAME` 都会重新解析当前页面并重新查找 DOM，不复用保存时的元素：

- `click`/`fill` 执行前要求规则在当前页面**恰好匹配一个可见、可操作元素**；匹配 0 个
  或超过 1 个都会报错，不会随便选第一个。带 `--ensure` 时会在超时前等待元素出现、
  变为唯一且可操作，但一旦出现多个匹配仍立即报严格定位错误。
- `find locator=NAME` 也要求当前页面按该规则**恰好匹配一个**元素，匹配 0 个或多个会报错；
  它不能同时附加 `--root`、`--role`、`--name`、`--label`、`--text`、
  `--placeholder`、`--context` 或 `--deep` 等新条件（`--strict` 可保留但结果一致；
  需要改规则时重新 `find ... --save-locator`）。
- 命名定位器只匹配当前规则，不保存或重放页面跳转、点击、填写等动作。
- 对控件快照或 find 的 `@e` 引用使用 `--ensure` 时，会比对所在行的标识和上下文。虚拟列表复用行时可能仍是同一 DOM 节点，校验失败后需重新定位。原生 AX 和 frame 引用不提供这项行校验。

### 失效时的明确错误

以下情况都会返回 `ok:false` 和可读错误，而不是静默使用旧元素：

- 名称不在当前会话缓存（例如 daemon 重启、会话关闭或从未保存）。
- 名称属于另一个会话。
- 当前页面 origin 或页面路径与保存时不同。
- 当前 DOM 中规则匹配 0 个或多个元素。
- `locator=NAME` 混用了其他定位条件，或名称格式无效。

错误示例：

```text
命名定位器 "order-5-detail" 不属于当前会话（仅在同一会话、origin 和页面路径有效）
命名定位器 "order-5-detail" 已失效：页面路径已从 /orders 变为 /detail，请重新 find --save-locator
命名定位器 "order-5-detail": strict locator matched 2 elements, expected 1
```

## 推荐流程

1. 先用 `find` 配合关键词、语义字段、`--context` 和 `--root` 确认目标并观察唯一性。
2. 找到稳定规则后加 `--save-locator NAME` 保存，只保存规则和当前会话的 origin/路径。
3. 后续同一会话、同一 origin 和路径下直接 `click`/`fill`/`find locator=NAME`。
4. 页面跳转、会话变化或规则不再唯一时，根据明确错误重新 `find` 并保存新的规则。
