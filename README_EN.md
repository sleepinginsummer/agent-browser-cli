<div align="center">

# agent-browser-cli

Let AI agents drive the real Chrome you are already using: no blank headless browser, no repeated QR logins — millisecond page perception, reliable form filling, concurrent API verification, and screenshots.

Real Chrome session reuse · Millisecond Rust CLI · Semantic locators · Idempotent batch receipts · Concurrent request matching · Cross-origin iframes · Agent Skill

<p>
  <a href="https://chrome.google.com/webstore/detail/lagdcijjomlmjdankfoejpnmcajpencl"><img src="https://img.shields.io/badge/Chrome_Web_Store-Install_Extension-4285F4?logo=googlechrome&logoColor=white" alt="Install from Chrome Web Store"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli"><img src="https://img.shields.io/badge/CLI-agent--browser--cli-2ea44f" alt="CLI agent-browser-cli"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli/blob/main/LICENSE"><img src="https://img.shields.io/badge/License-MITNC--1.0-red.svg" alt="License MITNC-1.0"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli"><img src="https://img.shields.io/badge/sys-win%2Fmac%2Flinux-0078D6?labelColor=0078D6&color=C0C0C0" alt="sys win/mac/linux"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli/releases"><img src="https://img.shields.io/badge/release-v1.0.0-orange" alt="release v1.0.0"></a>
  <a href="https://github.com/sleepinginsummer/agent-browser-cli/pulls"><img src="https://img.shields.io/badge/PRs-welcome-brightgreen" alt="PRs welcome"></a>
</p>

[Speed Benchmarks](#speed-benchmarks) · [Comparison](#comparison-with-similar-tools) · [AI One-Line Install](#ai-one-line-install) · [Manual Install](#manual-installation) · [Chrome Extension](#chrome-extension) · [Common Commands](#common-commands) · [Changelog](CHANGELOG.md) · [Uninstall](#uninstall)

[中文](README.md) | English

</div>

## What It Is

When AI agents operate real web apps, two things usually get in the way: **either the tool launches a fresh browser without your login state, or every action takes seconds while dumping tens of thousands of HTML lines into context.**

`agent-browser-cli` connects to your existing Chrome through a lightweight extension (`assets/browser_bridge`), turning your logged-in tabs, cookies, and multi-profile sessions into a **fast native Rust CLI** built for Codex, Claude Code, OpenCode, pi, and other agents.

---

## Speed Benchmarks

Core paths are powered by a **native Rust binary + local daemon + incremental snapshots**. End-to-end medians measured on Apple Silicon Mac with Chrome for Testing 159 (spawning a fresh CLI process per call; see [docs/performance.md](docs/performance.md)):

| Operation | Native Rust Entry (P50) | JS Wrapper (P50) | Speedup |
| --- | ---: | ---: | ---: |
| Simple JS execution (`exec`) | **4.3 ms** | 33.8 ms | **~7.9×** |
| Exact semantic button lookup (`find`) | **6.2 ms** | 42.1 ms | **~6.8×** |
| Viewport controls snapshot (`--viewport`) | **6.2 ms** | 37.9 ms | **~6.1×** |
| Unchanged viewport diff (`--diff`) | **5.6 ms** | 38.2 ms | **~6.8×** |
| Full 303-control order page (`--controls`) | **11.5 ms** | 51.1 ms | **~4.4×** |
| Shallow / partial AX tree (`--depth 3` / partial) | **3.0 ms / 0.2 ms** | — | Avoids full long-page AX bottleneck |

And it keeps context lean (measured on a 303-control order page with `o200k_base`):

- Full controls: `7,236` tokens → Viewport only: **`348` tokens** → Single button lookup: **`22` tokens** → Unchanged diff: **`3` tokens**.

---

## Comparison with Similar Tools

| Dimension | agent-browser-cli (v1.0.0) | Playwright MCP / Puppeteer | Built-in Browser AI Extensions (e.g., Kimi / Claude) |
| --- | --- | --- | --- |
| **Login State & Cookies** | Reuses your real logged-in Chrome directly | Launches a clean browser by default; requires profile juggling | Reuses browser login state, but stays inside the extension sidebar |
| **Per-Command Latency** | **4–12 ms** (native Rust + persistent daemon) | Hundreds of ms to seconds per call | Often relies on screenshot + vision turns, taking seconds per step |
| **Context Token Footprint** | Minimal (`--viewport`, `--controls`, `--diff`, `--depth`) | Often dumps huge full-page trees | Repeated screenshots or large DOM dumps consume more tokens |
| **Complex Web App Reliability** | `--ensure` blocker element diagnostics, next-frame `fill` read-back (`VALUE_REVERTED`), `wait --stable-ms` debounce | Requires custom wait/retry boilerplate | Vision-based clicks can miss behind loading masks or controlled inputs |
| **Concurrent Same-Path APIs** | `--match-request` body/query filter + multi-candidate `expect_json` validation | Easy to mix up concurrent calls to the same endpoint | Mostly visual observation; hard to inspect and assert raw API payloads |
| **Multi-Step & Local Workflows** | `batch --request-id` atomic execution + receipts; integrates seamlessly with local code, terminal, SSH, and DB tools | Works with local tools, but multi-turn without built-in receipts | Focused on in-browser single steps; hard to embed in local dev/CI pipelines |
| **Model Flexibility & Accuracy** | Flexible flag order + common aliases; works with any agent/model (**95%** dual-model accuracy) | Strict schema; small models often misorder or misname flags | Usually tied to a single vendor's hosted model |

---

## Best Use Cases

- **Operating real admin consoles**: ERPs, dashboards, low-code tools, approval workflows, and complex forms with your existing login session.
- **Frontend debugging & verification**: inspect console errors, capture network calls, verify API responses right after clicks (`--wait-response` + `--expect-json`), and take full-page or element screenshots.
- **Multi-tab parallel inspection**: scan tabs concurrently (`scan --parallel`), search full text across tabs (`search-tabs`), and isolate task tabs (`task`).
- **Reusable workflows**: bundle multi-step page actions into one `batch`, or record/replay flows with `record` and `workflow`.

---

## AI One-Line Install

Send this directly to your agent (Codex / Claude Code / OpenCode / pi):

```text
Please read https://github.com/sleepinginsummer/agent-browser-cli/blob/main/AI_INSTALL.md, follow the instructions to install the CLI, load the Chrome extension, and add `skills/agent-browser-cli/SKILL.md`.
```

## Manual Installation

### Global npm Install (Recommended)

```bash
npm install -g @sleepinsummer/agent-browser-cli
agent-browser-cli --version
agent-browser-cli tabs
```

On macOS/Linux, installation automatically links the prebuilt native Rust binary. The local daemon starts automatically on demand.

### Build from Source

```bash
cargo build --release
./target/release/agent-browser-cli tabs
```

- Platforms: macOS (arm64 / x64), Linux (x64 / arm64), Windows (x64, including WSL 2.0.0+; `networkingMode=mirrored` recommended on Windows 11 22H2+).

---

## Chrome Extension

1. Install from the [Chrome Web Store](https://chrome.google.com/webstore/detail/lagdcijjomlmjdankfoejpnmcajpencl) (recommended) — ready to use with zero config files.
2. Or load unpacked: open `chrome://extensions`, enable **Developer mode**, click **Load unpacked**, and select `assets/browser_bridge`.
3. Not sure if the extension or port is connected? Ask your AI to run `agent-browser-cli doctor` or follow [AI_INSTALL.md](AI_INSTALL.md) step by step.
4. Upgrading to `v1.0.0`: the extension moved to `assets/browser_bridge` (v2.4, adding `webNavigation` for accurate new-tab source tracking). Remove any older copy before loading the new one.

---

## Common Commands

Named flags can appear before or after subcommands (`--tab 12 snapshot` equals `snapshot --tab 12`), and common aliases like `--tab-id`, `--output`, and `--fullpage` are supported:

```bash
# Inspect tabs and tab tree
agent-browser-cli tabs --profile work
agent-browser-cli tabtree

# Fast perception (pick the lightest view needed)
agent-browser-cli snapshot --tab "$key" --viewport --compact      # viewport controls (~6 ms)
agent-browser-cli snapshot --tab "$key" --controls --diff         # incremental diff (3 tokens if unchanged)
agent-browser-cli snapshot --tab "$key" --depth 3                 # shallow AX skeleton (~3 ms)

# Semantic locators & reliable actions
agent-browser-cli find --role button --name Details --context 'Order 211' --strict
agent-browser-cli fill '#q' 'keyword' --tab "$key" --ensure       # occlusion + controlled read-back check
agent-browser-cli click '#save' --tab "$key" --ensure \
  --wait-response 'POST /api/save' --match-request '{"id":211}' \
  --expect-json '{"ok":true}' --wait-timeout 10

# Skeleton debounce wait & stdin scripts
agent-browser-cli wait --tab "$key" --selector '#table' --stable-ms 300
agent-browser-cli exec --tab "$key" --stdin <<'JS'
return document.title;
JS

# Atomic multi-step batch with idempotent receipt
agent-browser-cli batch --tab "$key" --request-id order-1 '[
  {"action":"fill","target":"#name","value":"demo","ensure":true},
  {"action":"click","target":"#submit","ensure":true,"wait_response":"POST /api/save"}
]'
agent-browser-cli result order-1

# Screenshots, capabilities & diagnostics
agent-browser-cli screenshot --tab "$key" --full-page --out /tmp/page.png
agent-browser-cli capabilities
agent-browser-cli doctor
```

Detailed docs: [docs/actions.md](docs/actions.md), [docs/locators.md](docs/locators.md), [docs/frames.md](docs/frames.md), [docs/workflows.md](docs/workflows.md), and [docs/performance.md](docs/performance.md).

---

## Update & Uninstall

### Update

Full release notes: [CHANGELOG.md](CHANGELOG.md).

```bash
npm install -g @sleepinsummer/agent-browser-cli@latest
```

Reload the extension in `chrome://extensions` and update `skills/agent-browser-cli/SKILL.md` if needed.

### Uninstall

```bash
agent-browser-cli stop
npm uninstall -g @sleepinsummer/agent-browser-cli
rm -f .agent-browser-cli.log .agent-browser-cli.lock
rm -rf ~/.agents/skills/agent-browser-cli
```

Then remove `Agent Browser CLI Bridge` from `chrome://extensions`.

---

## Acknowledgements & Links

Browser bridge ideas were originally extracted and adapted from [GenericAgent](https://github.com/lsdefine/GenericAgent).

- [LINUX DO](https://linux.do/)
- [GenericAgent](https://github.com/lsdefine/GenericAgent/tree/main)

## License

MITNC-1.0 (MIT + NO CLAUDE License). See [LICENSE](./LICENSE).
