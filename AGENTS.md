# AGENTS.md

本仓库是 `agent-browser-cli`（原生 Rust CLI + 本地 daemon + Chrome 扩展），用于在真实 Chrome 中复用登录态完成页面读取、语义定位、批量操作与接口校验。

## 关键文档

- **测试与评测流程**：[docs/testing.md](docs/testing.md)（单元测试、Headless Chrome 回归、真实 Chrome E2E、Benchmark 与 `pi + qwen4 + xhigh` 真实场景评测）
- **性能复测记录**：[docs/performance.md](docs/performance.md)
- **动作与批量协议**：[docs/actions.md](docs/actions.md)
- **定位器规范**：[docs/locators.md](docs/locators.md)
- **跨域 iframe 规范**：[docs/frames.md](docs/frames.md)
- **工作流与录制**：[docs/workflows.md](docs/workflows.md)
- **Agent Skill**：[skills/agent-browser-cli/SKILL.md](skills/agent-browser-cli/SKILL.md)

## 开发与验证约定

1. 改动代码后，按 [docs/testing.md](docs/testing.md) 执行对应层级的验证，禁止跳过编译与回归测试。
2. 修改 JS 注入脚本（如 `assets/dom_query.js`、`src/server/wait.js`、`src/server/batch_element.js`）时，保持 Rust 侧 `include_str!` 直接拼接，不引入前端打包构建链。
3. 运行真实 Chrome E2E、Benchmark 或 Agent 实测前，先执行 `cargo build --release` 并用新二进制重启 daemon，确保验证的是当前代码。
4. 如新增或调整 CLI 选项、`batch` 步骤字段或高频用法，同步更新 `--help` 文案与 [skills/agent-browser-cli/SKILL.md](skills/agent-browser-cli/SKILL.md)。
