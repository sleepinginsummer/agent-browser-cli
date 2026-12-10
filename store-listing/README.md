# Chrome 应用商店文案

商店页面上有两部分文字，来源不同：

- **标题和摘要**（标题下那一行小字）：来自扩展包 `manifest.json` 的 `name` / `description`。已改成 `__MSG_extName__` / `__MSG_extDescription__`，实际文案在 `assets/tmwd_cdp_bridge/_locales/<locale>/messages.json`，跟浏览器语言走。
- **概述正文**：只存在于开发者信息中心，不在扩展包里，纯文本，不支持 Markdown，需要按语言分别粘贴。

可用语言列表由扩展包里的 `_locales/<locale>/` 目录决定，所以中文必须发一个新版本才会出现在商店的语言下拉里。

## 发布步骤

1. 打包：`cd assets/tmwd_cdp_bridge && zip -r ../../dist/chrome-extensions.zip .`
2. Chrome 应用商店开发者信息中心 → 对应条目 → **软件包** → 上传新包（`manifest.json` 版本 2.3）。
3. **商店发布信息** → 顶部语言选 `English` → 详细说明粘贴 `listing.en.txt`。
4. 顶部语言切到 `中文（简体）` → 详细说明粘贴 `listing.zh-CN.txt`，按需补中文截图。
5. 提交审核。审核通过后商店“详情”里的语言会变成 English (United States) + 中文（简体）。

## 注意

- 端口示例统一用 `18766`：`18765` 是默认扩展端口，`18767` 是 CLI HTTP API 端口，不能当扩展端口用。
- 两份详细说明的功能描述必须一致，语言间差异过大时商店会弹“元数据不一致”告警。
- 改文案时同时改 `listing.en.txt` 和 `listing.zh-CN.txt`，别只改一份。
