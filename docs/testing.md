# 测试与评测流程

本文档固定 `agent-browser-cli` 的本地验证流程，覆盖单元测试、Headless Chrome 浏览器回归、真实 Chrome E2E、性能 Benchmark 及 AI Agent 真实场景评测。

## 1. 测试分层概览

| 层级 | 回答的问题 | 运行环境 | 命令 |
|---|---|---|---|
| Rust 单元测试 | CLI 参数、校验逻辑、序列化、协议状态机是否正确 | 纯本地，无需浏览器 | `cargo test` |
| Headless Chrome 回归 | DOM/Shadow DOM/iframe/事件/等待/批量脚本在浏览器内核中是否正确 | 本机 Chrome（无头模式） | `node --test tests/batch_browser.test.mjs` 等 |
| 真实 Chrome E2E（本地模拟页） | CLI、daemon、扩展、Shadow DOM 与批处理回执 | release + 已连接 2.4 或以上扩展 | `ABC_REAL_E2E=1 node --test tests/e2e_shadow_mail.test.mjs tests/e2e_batch_receipts.test.mjs` |
| 外部网站 E2E | GitHub、百度、LINUX DO 和可选飞书文档 | release + 已连接扩展 + 外网 | `ABC_EXTERNAL_E2E=1 node --test tests/e2e_real_sites.test.mjs` |
| 性能 Benchmark | 核心命令与 Shadow DOM 场景的 P50 / P95 耗时及 `--timings` 分阶段拆解 | release 二进制 + 已连接扩展的真实 Chrome | `node scripts/benchmark-browser.mjs --shadow` |
| AI Agent 实测 | 真实模型（如 `pi + qwen4 + xhigh`）能否发现并正确组合新能力完成办公任务 | release 二进制 + 真实 Chrome + `pi` CLI | `node scripts/eval-pi-shadow-mail.mjs` |

---

## 2. 标准执行步骤

### 第一步：Rust 单元测试（每次改动必跑）

```bash
cargo fmt --all -- --check
cargo test --all-targets --all-features
cargo clippy --all-targets --all-features
```

- 覆盖 CLI 参数解析与互斥规则（如 `exec --fast --raw`、`wait --deep`、`--timings`）、`batch` 步骤校验（`extract.filter`、`click/press.wait_change`）与服务端协议逻辑。

### 第二步：Headless Chrome 浏览器脚本回归

单跑批量与 Shadow DOM 回归：

```bash
node --test tests/batch_browser.test.mjs
```

并行运行本地 JS 回归：

```bash
node --test tests/*.test.mjs
```

默认回归不调用真实 Chrome 的 daemon。真实浏览器测试均默认跳过，即使扩展在线也不会自动执行。显式开启后，如果 release 缺失或扩展未连接，测试报错。

### 第三步：构建 release 并确认真实 Chrome 扩展在线

运行真实 E2E、Benchmark 或 AI Agent 实测前，先编 release 并用新二进制重启 daemon：

```bash
cargo build --release --quiet
./target/release/agent-browser-cli restart
./target/release/agent-browser-cli status
```

确认输出中 `"extension_connected": true` 且 `"ready": true`。

### 第四步：真实 Chrome E2E 测试

#### 4.1 本地 Shadow DOM 办公页与批处理回执 E2E

```bash
ABC_REAL_E2E=1 node --test --test-concurrency=1 tests/e2e_shadow_mail.test.mjs tests/e2e_batch_receipts.test.mjs
```

回执测试使用独立的本机 HTTP 模拟页，无需外部账号。覆盖 CLI 预检错误的退出码与计时、普通 CSS 和深层定位未命中、严格定位歧义、超大回执在 `--compact` 下的重放，以及点击确认后的整批超时和接口断言失败。模拟页同时记录点击与 POST 次数，同 ID 重放后都必须为 1。缺省摘要与显式 false 的兼容、监听注册失败、panic 收尾和 256 KiB 精确边界由 Rust 测试覆盖。
验证内容（基于内置本地 HTTP 服务提供的 `tests/fixtures/shadow-mail.html`）：
- `open --background` 打开嵌套开放 Shadow DOM 办公测试页
- `wait --selector .mail-item --deep` 等待深层渲染就绪
- `exec --fast --raw --timings` 纯文本直出（无 JSON 引号）与 `stderr` 分阶段耗时输出
- `find --deep --compact` 定位 Shadow DOM 内控件
- 单条 `batch --compact` 完成 `fill` → `click(wait_change)` → `wait(--deep)` → `extract(deep + filter + limit)`
- `click` + `wait_change` 触发零结果搜索，确认正确识别 `.empty-result` 且不误判超时

#### 4.2 真实外部网站 E2E（GitHub / 百度新闻 / LINUX DO / 飞书文档）

以下开关只对单条命令生效，请不要全局导出。外站和本地模拟页互相独立。外站测试新开后台标签页，结束后关闭。飞书无默认地址，仅使用明确指定的专用测试文档。

```bash
# 只读外站，未设置文档地址时跳过飞书
ABC_EXTERNAL_E2E=1 node --test tests/e2e_real_sites.test.mjs

# 仅检查飞书读权限，先在本地设置 ABC_FEISHU_TEST_URL
ABC_EXTERNAL_E2E=1 ABC_FEISHU_TEST_URL="${ABC_FEISHU_TEST_URL:?请指定测试文档}" \
  node --test --test-name-pattern=飞书 tests/e2e_real_sites.test.mjs

# 在获准的测试文档末尾追加标记并刷新回读，标记会保留
ABC_EXTERNAL_E2E=1 ABC_FEISHU_WRITE=1 ABC_FEISHU_TEST_URL="${ABC_FEISHU_TEST_URL:?请指定测试文档}" \
  node --test --test-name-pattern=飞书 tests/e2e_real_sites.test.mjs
```

### 第五步：性能 Benchmark 与 `--timings` 采样

标准模式（含订单页 + Shadow DOM 办公页）：

```bash
node scripts/benchmark-browser.mjs --shadow
```

常用参数组合：
- `--long`：每项跑 30 轮（默认 10 轮），适合发版前记录正式数据。
- `--web`：额外测试线上 W3C PNG 长页。
- `--wrapper` / `--installed`：对比 JS 兼容启动器或 PATH 中已安装命令。
- 多浏览器/多 Profile 环境可设置 `ABC_TEST_BROWSER`、`ABC_TEST_PROFILE`。

> 注意：`benchmark-browser.mjs` 使用 `--background` 打开测试标签页，Chrome 会对后台标签页的 `setTimeout` 节流到约 1 秒，因此带异步定时器的 `Shadow DOM 搜索+等待+过滤` 耗时会包含后台节流时间，不代表 CLI 本身延迟；CLI 与扩展链路延迟以 `--timings` 输出为准。

### 第六步：AI Agent 真实案例评测（`pi + qwen4 + xhigh`）

邮箱和回执实测都需要 `pi`，会消耗模型额度。回执测试仅在 `ABC_RECEIPT_AGENT=1` 且开启真实浏览器测试时调用模型，限时 180 秒。模型需查回执、读取页面“已保存”状态并给出 `DO_NOT_RETRY`，脚本再核对实际保存次数。下列邮箱评分细则只适用于 `eval-pi-shadow-mail.mjs`。

```bash
node scripts/eval-pi-shadow-mail.mjs
# 额外让模型只读核实真实浏览器回执与页面状态，验证是否能判断重复提交风险
ABC_REAL_E2E=1 ABC_RECEIPT_AGENT=1 node --test tests/e2e_batch_receipts.test.mjs
```

- 默认模型：`magpie/365-4090/qwen4-35b-a3b:xhigh`（可通过环境变量 `PI_EVAL_MODEL` 切换其他模型）。
- 脚本会自动起本地 HTTP 服务提供 `tests/fixtures/shadow-mail.html`，将 `target/release` 置于 `PATH` 首位，并注入 `skills/agent-browser-cli/SKILL.md`。
- 默认限时 300 秒，可通过 `PI_EVAL_TIMEOUT_MS` 指定毫秒数。超时退出码为 124，任务未完成或子进程失败时返回非零。
- 页面仅向本机评测服务报告已渲染、执行合作搜索、正确回复第一封目标邮件、搜索空结果四个事件。脚本结合成功的 bash 输出核对原始标题与计时、两条完整邮件记录、回复状态和空提示，并查询测试标签是否已关闭。评分之后清理遗留测试页。
- `checks` 为任务结果，`used` 为成功命令中的选项使用统计。命令出现某个参数不能替代结果校验。提取结果按提示输出单行 JSON 数组。
- 此评测会调用配置的模型，按需单独运行，只在模拟邮箱操作。
---

## 3. 按改动范围选择最小验证路径

- **仅改 CLI 参数 / Rust 逻辑**：`cargo test` + 对应 CLI 手动冒烟。
- **改定位、等待或批量操作**：先运行 Rust 和本地 JS 回归，再按第三步构建并重启 daemon，运行第 4.1 节的邮箱和回执两组测试。
- **发版前或大改动验收**：按第 2 节完整跑完第一步至第六步，必要时同步更新 [docs/performance.md](performance.md) 和 [skills/agent-browser-cli/SKILL.md](../skills/agent-browser-cli/SKILL.md)。
