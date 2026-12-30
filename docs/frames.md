# 跨域 frame：`@f` 引用与 `--ensure`

## 读取 frame 与引用格式

扩展只能访问 Chrome 已授权注入的文档。先列出当前标签页里可访问的 frame：

```sh
agent-browser-cli frames
agent-browser-cli frames --tab 12
```

按 frame 读取常用控件（每个 frame 独立分页）：

```sh
agent-browser-cli snapshot --frame all
agent-browser-cli snapshot --frame 4
agent-browser-cli snapshot --frame 4 --offset 200 --limit 200
```

返回的控件引用形如 `@f<frameId>-<nonce>-<index>`：

```sh
agent-browser-cli click @f4-3fa9c2d1-0 --ensure
agent-browser-cli fill @f4-3fa9c2d1-0 "新值" --ensure
agent-browser-cli fill @f4-3fa9c2d1-0 "追加" --ensure --append
```

- 快照在每个 frame 自己的扩展隔离世界中保存 `WeakRef` 元素引用和本次快照编号；
  不会向页面暴露节点、输入值或缓存，也不会按索引重新查找节点。
- `batch` 的 `text` 步骤也支持 `@f` 引用：`{"action":"text","target":"@f4-...-0"}`。
- 不支持把主文档的语义筛选（`--root`、`--role`、`--name`、`--label`、`--text`、
  `--placeholder`、`--context`、`--deep` 等）组合到 `@f` 引用上；这类参数会直接报错。
- `--ensure` 仅用于 `@f` 的 `click` / `fill`，`text` 不支持。

## `--ensure` 的操作前检查

`@f click --ensure` / `@f fill --ensure` 会先在目标 frame 内轮询，直到元素满足条件后才执行动作。
超时时间沿用命令的 `--timeout`（默认 30 秒），轮询间隔约 50ms；等待预算会为结果回传留出余量，
超时错误是 `ensure timeout: <最后原因>`。

检查项与主文档定位器语义一致：

- **可见**：元素仍连接在文档中，不在 `[inert]` / `[aria-hidden=true]` 祖先内，
  自身及祖先的 `display` 不为 `none`、`visibility` 为 `visible`，并且有非零布局矩形。
  祖先或自身 `opacity: 0` 单独报告为 `transparent`。
- **可用**：元素或其祖先带 `disabled` / `aria-disabled=true` / `inert` 时等待，
  `disabled` / `aria-disabled` 原因报告为 `disabled`，`inert` 同时按不可见处理。
- **可编辑/只读**：`fill` 要求目标是可编辑的 `input`（非 `file`）或 `textarea`；
  `readOnly` 或 `aria-readonly=true` 时等待，原因 `read-only`。`fill` 聚焦后会再次检查，
  若聚焦导致元素失效、不可见、被遮挡或变为只读则报 `fill target changed during focus`。
- **稳定**：元素需在相邻两次轮询中保持同一元素且布局矩形不变，否则原因 `unstable`。
- **遮挡**：在当前 frame 自己的视口内取元素可见区域中心点，用 `elementFromPoint` 做命中测试；
  命中点必须落在目标元素或其子树内，否则原因 `obscured or outside viewport`。元素完全在
  视口外时也会先尝试 `scrollIntoView`，仍不可命中则同样失败。

失败原因示例：

```text
ensure timeout: not visible or hidden
ensure timeout: disabled
ensure timeout: read-only
ensure timeout: transparent
ensure timeout: unstable
ensure timeout: obscured or outside viewport
```

### 过期引用与导航拒绝

以下情况会立即返回明确错误，而不是继续等到超时或在错误文档上执行：

- **过期引用**：同一 frame 重新执行 `snapshot --frame` 后旧 nonce 失效；元素被移除、
  替换或不再连接；等待期间发生重新快照或元素断开。错误为
  `frame 引用失效，请重新获取该 frame 快照`。
- **导航拒绝**：快照后同一文档的 URL 发生变化，或等待期间 frame 发生导航/被移除，
  会拒绝操作并提示重新获取快照。跨文档导航会销毁旧的扩展隔离世界，后台会把
  `Frame ... was removed` / `Inspected target navigated` / 上下文销毁等错误转换为
  `frame 在操作前发生导航或已移除，已拒绝操作，请重新获取该 frame 快照`，
  不会把旧引用应用到新文档。

不带 `--ensure` 时保持原有立即执行语义，但仍会拒绝失效引用、导航后的旧引用、
不可用控件；`fill` 对只读目标会立即报不可编辑。

## 重要局限：父 frame 遮挡无法确认

`@f --ensure` 的可见性、稳定性、遮挡和焦点检查都在**目标 frame 自己的文档**中执行。
使用 `wait --frame 4 --selector "#out" --text 完成` 验证当前子文档的结果。省略 `--selector` 时检查文档正文。此命令只返回匹配状态，不读取输入值。不要把快照编号变化当作页面操作成功的证据。
跨域子 frame 无法读取父文档或祖先 frame 的 DOM，也无法从子文档对父页面做命中测试，
因此：

- **父 frame（或更上层文档）是否遮挡、覆盖、隐藏或移动了该 iframe，无法确认**，也不会
  被 `--ensure` 拒绝。即使父页面用全屏浮层盖住 iframe，子 frame 内的 `elementFromPoint`
  仍然命中子文档元素，检查可能通过。
- 位置稳定性只覆盖目标元素在当前 frame 文档内的矩形；父 frame 自身的布局移动、透明、
  裁剪或跨域叠层不在检查范围内。
- `@f click` 最终调用页面元素的 `click()`，属于脚本触发而不是真实指针命中；父层遮挡
  不会阻止脚本点击。需要确认父 frame 可见且未被遮挡时，应在父页面/上层流程中另行检查，
  不要仅依赖子 frame 的 `--ensure`。

## 示例

列出 frame 并读取第 4 个 frame：

```sh
agent-browser-cli frames --tab 12
agent-browser-cli snapshot --frame 4
```

等待按钮从禁用变为可用后点击：

```sh
agent-browser-cli click @f4-a1b2c3d4-2 --ensure --timeout 10
```

等待输入框去掉只读后填写：

```sh
agent-browser-cli fill @f4-a1b2c3d4-0 "订单备注" --ensure --timeout 10
```

在 `batch` 中等待跨域 frame 按钮可点击：

```sh
agent-browser-cli batch --timeout 15 '[
  {"action":"click","target":"@f4-a1b2c3d4-2","ensure":true}
]'
```
