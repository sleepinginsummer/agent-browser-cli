# 本地性能复测

在 Apple Silicon Mac 上用 Chrome for Testing 159.0.8154.112、独立配置目录及仓库扩展测试。npm 主包和本地 release 平台包在临时前缀安装。每次调用都新启 CLI 进程，daemon 和扩展已连接。脚本先预热一次，每轮核对操作结果。原生入口测 30 轮，兼容入口测 10 轮。单位为毫秒，P95 指 95% 的样本在该耗时内完成。

| 操作 | 原生中位数 | 原生 P95 | JS 启动器中位数 |
|---|---:|---:|---:|
| 返回 42 | 4.4 | 5.9 | 33.8 |
| 按金额取前三笔 | 5.3 | 7.7 | 37.9 |
| JS 填表 | 4.3 | 6.5 | 35.5 |
| 两次填表、点击和读取 | 7.6 | 10.9 | 40.4 |
| 查询按钮唯一匹配 | 10.3 | 12.3 | 42.1 |
| 订单视口 | 7.3 | 10.7 | 37.9 |
| 订单视口无变化 | 7.1 | 10.0 | 38.2 |
| 订单全页 303 个控件 | 20.2 | 23.7 | 51.1 |
| 订单完整 AX 采集后返回首页 | 61.1 | 73.6 | 92.4 |
| W3C 长页视口 | 24.1 | 31.5 | 57.6 |
| W3C 长页 AX 含缓存过期 | 14.8 | 707.6 | 61.7 |

## 最新 Rust 入口与浏览器增量复测

独立 Chrome for Testing 159，直接运行 release 命令，每项预热一次再测 30 次。下表是端到端毫秒数。订单页含 303 个控件，全页使用 `--limit 500`，快照使用 `--compact`。

| 命令 | P50 | P95 |
| --- | ---: | ---: |
| 简单 exec | 4.3 | 4.5 |
| 精确 find | 6.2 | 7.0 |
| 视口 | 6.2 | 7.6 |
| 视口 diff 无变化 | 5.6 | 5.9 |
| 全部控件 | 11.5 | 12.2 |
| 全部控件 diff 无变化 | 6.1 | 6.7 |

`snapshot --controls --diff` 在浏览器隔离环境检查文档变化、样式、表单和滚动状态。页面稳定且版本与 daemon 一致时省略节点传输。有变化或无法确认时重新采集，再按节点身份计算差异。控件输出不含普通输入框的输入值，因此仅修改输入值可能仍返回 `unchanged`。需要验证业务时请检查结果文本或响应。视口直接采集，避免小范围读取承担额外检查成本。

## 长页限制

[W3C PNG 规范页](https://www.w3.org/TR/PNG/)有 2,427 个链接，CLI 统计 1,845 个可操作节点，默认展示前 200 个。另测连续 10 轮，短时缓存命中时中位数 18.6 ms、P95 23.7 ms。强制 `snapshot --fresh` 测 5 轮，中位数 664.8 ms、P95 786.7 ms。两种方式返回的第一页树一致。缓存过期或检测到相关变化时会重新采集。**强制重采未达到 150 ms 目标。**

更新版本复用后，长页缓存命中（首页 200 项）中位数 9.9 ms、P95 11.0 ms。强制完整采集（首页 1000 项）中位数 734.1 ms、P95 763.6 ms。两页合计 1845 项，逐页核对返回树和分页与强制读取一致。扩展内部单次 `Accessibility.getFullAXTree` 实测约 652–753 ms。

直接用本机 WebSocket 调用 Chrome `Accessibility.getFullAXTree`，23,712 个节点的响应在 JSON 解析前首次耗时 254.8 ms，接下来五次为 196.4 至 205.5 ms。该测试用于估计原始采集和传输成本，和扩展内部路径不同。`--viewport`、`--controls`、`find` 只获取指定范围的控件，不能用于证明 AX 采集速度。

## Rust 直接连接 CDP 的实验

在 Unix 上用专用 Chrome for Testing 159.0.8154.112 和独立用户目录运行。设置 CHROME 为浏览器可执行文件绝对路径。示例使用 fd 3/4 的调试管道，默认加载 W3C PNG 规范。可传入本机模拟站地址，需先启动站点。临时配置目录位于系统临时目录下的 `abc-pipe-*`。

```sh
cargo run --locked --release --example ax_pipe
cargo run --locked --release --example ax_pipe -- 'http://127.0.0.1:18962/?run=ax01'
```

下表为 10 次稳定采样的 P50/P95，单位 ms，包含接收和 JSON 解析，不含 daemon、CLI 启动或输出。完整树逐轮比对非忽略节点的角色、名称和 backendDOMNodeId。

| 读取范围 | W3C PNG | 本地 120 行表格 |
|---|---:|---:|
| 完整树 | 190.0 / 202.3 | 18.2 / 23.8 |
| depth 3 | 3.0 / 3.1 | 1.3 / 1.5 |
| 局部节点及关系 | 0.2 / 0.3 | 0.2 / 0.2 |
| queryAXTree 查询链接 | 76.9 / 111.8 | 42.4 / 227.9（无匹配） |
| 启用 Accessibility 后完整树 | 198.2 / 287.9 | 15.7 / 19.1 |

长页首读 277.2 ms，23,303 节点共 8,836,315 字节，仅接收的中位数已达 162.1 ms，超过 150 ms 目标。扩展端到端强制重采约 734 ms，两个计时范围不同。浅层只有 265 节点，局部只有 7 节点。保留扩展作为日常入口，优先按任务范围读取，需要完整语义时才重采。专用浏览器可以继续试验管道直连。

本地修改按钮名称，完整读取后观察到 0 次更新事件，显式请求该节点和祖先后观察到 1 次。根据 [Chromium 159 源码](https://github.com/chromium/chromium/blob/159.0.8154.112/third_party/blink/renderer/modules/accessibility/inspector_accessibility_agent.cc)，不能只凭 nodesUpdated 判断整树未变。参见 [CDP Accessibility](https://chromedevtools.github.io/devtools-protocol/tot/Accessibility/) 与 [Chrome 136 调试目录限制](https://developer.chrome.com/blog/remote-debugging-port)。

## 输出大小

用 `tiktoken` 的 `o200k_base` 对 CLI 标准输出计数。订单页全量控件 7,236 Token，视口 348，唯一查询按钮 22，视口无变化 3。尺寸、页内内容和标签编号会影响结果。未计模型输入、工具描述、推理及图像。增量输出仍需采集当前范围，再在 daemon 中比较。

1440 × 700 订单页 PNG 从 56,631 字节缩至 47,664 字节，Pillow 解码后 RGBA 完全一致。该结果只代表此截图，文件压缩率不能直接换算成视觉 Token 降幅。

## 复测

先构建 release，并使用配套 daemon 和扩展。确认 `--installed` 指向要测的命令。在多浏览器环境中设置 `ABC_TEST_BROWSER` 和 `ABC_TEST_PROFILE`。需要扩展文件访问权限，或用 `ABC_TEST_FIXTURE` 指定本地 HTTP 提供的 `tests/fixtures/orders-300.html`。

```sh
node scripts/benchmark-browser.mjs --installed --web --long
node scripts/benchmark-browser.mjs --wrapper --web
```

基准只操作新建标签。单独核对强制重采时，在同一页面分别执行 `snapshot --tab "$key"` 和 `snapshot --fresh --tab "$key"`，检查 `cache_hit`、`pagination` 和 `tree`。不要把混合缓存的中位数当作首次采集时间。
