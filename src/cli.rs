mod args;
mod locate;
mod workflow;

use crate::{config, server};
use anyhow::{anyhow, Context, Result};
use clap::{Args, Parser, Subcommand};
use fs2::FileExt;
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const HOST: &str = "127.0.0.1";
const PORT: u16 = 18767;
/// 页面脚本的预算由服务端按 --timeout 掐断；客户端多等几秒，让服务端的错误信息先返回。
const REQUEST_GRACE_SECS: f64 = 5.0;

/// monitor 开启后，服务端会把 --timeout 分别用在多段串行脚本上：
/// exec 是前快照 + 脚本 + 后快照（3 段）；click/fill/send-keys 多一段目标定位（5 段）；
/// mouse-click 还要再发 3 次鼠标事件（8 段）。客户端等待必须覆盖最坏情况，
/// 否则页面慢时 CLI 会先断开，拿不到服务端的结果。
const EXEC_MONITOR_STAGES: f64 = 3.0;
const TARGET_MONITOR_STAGES: f64 = 5.0;
const MOUSE_CLICK_MONITOR_STAGES: f64 = 8.0;
/// 与扩展侧保持一致：期望 JSON 序列化后最多 64 KiB。
const MAX_EXPECT_JSON_BYTES: usize = 64 * 1024;

/// 客户端最多等多久：串行段数 × --timeout + 额外等待 + 容错。
fn request_wait_secs(timeout: f64, stages: f64, extra: f64) -> f64 {
    timeout * stages + extra + REQUEST_GRACE_SECS
}

/// 分阶段耗时记录器（仅开启 --timings 时生效，输出到 stderr，不干扰 stdout）
struct TimingRecorder {
    started: Instant,
    cli_init_ms: f64,
    health_check_ms: f64,
    daemon_request_ms: f64,
    daemon_handle_ms: f64,
    bridge_roundtrip_ms: f64,
    last_work_end: Instant,
}

impl TimingRecorder {
    fn new(started: Instant) -> Self {
        let now = Instant::now();
        Self {
            started,
            cli_init_ms: started.elapsed().as_secs_f64() * 1000.0,
            health_check_ms: 0.0,
            daemon_request_ms: 0.0,
            daemon_handle_ms: 0.0,
            bridge_roundtrip_ms: 0.0,
            last_work_end: now,
        }
    }

    fn format_report(&self) -> String {
        let total_ms = self.started.elapsed().as_secs_f64() * 1000.0;
        let output_ms = self.last_work_end.elapsed().as_secs_f64() * 1000.0;
        let mut out = String::from("\n[timing]\n");
        out.push_str(&format!(
            "  {:<18}{:>6.2} ms\n",
            "cli_init", self.cli_init_ms
        ));
        if self.health_check_ms > 0.0 {
            out.push_str(&format!(
                "  {:<18}{:>6.2} ms\n",
                "health_check", self.health_check_ms
            ));
        }
        if self.daemon_request_ms > 0.0 {
            out.push_str(&format!(
                "  {:<18}{:>6.2} ms\n",
                "daemon_request", self.daemon_request_ms
            ));
            if self.daemon_handle_ms > 0.0 {
                out.push_str(&format!(
                    "    {:<16}{:>6.2} ms\n",
                    "daemon_handle", self.daemon_handle_ms
                ));
            }
            if self.bridge_roundtrip_ms > 0.0 {
                out.push_str(&format!(
                    "    {:<16}{:>6.2} ms\n",
                    "bridge_roundtrip", self.bridge_roundtrip_ms
                ));
            }
        }
        out.push_str(&format!("  {:<18}{:>6.2} ms\n", "output", output_ms));
        out.push_str(&format!("  {:<18}{:>6.2} ms", "total", total_ms));
        out
    }
}

thread_local! {
    static TIMINGS: RefCell<Option<TimingRecorder>> = const { RefCell::new(None) };
}

fn enable_timings(started: Instant) {
    TIMINGS.with(|slot| {
        *slot.borrow_mut() = Some(TimingRecorder::new(started));
    });
}

fn record_health_timing(elapsed: Duration) {
    TIMINGS.with(|slot| {
        if let Some(rec) = slot.borrow_mut().as_mut() {
            rec.health_check_ms += elapsed.as_secs_f64() * 1000.0;
            rec.last_work_end = Instant::now();
        }
    });
}

fn record_request_timing(elapsed: Duration, daemon_ms: Option<f64>, bridge_ms: Option<f64>) {
    TIMINGS.with(|slot| {
        if let Some(rec) = slot.borrow_mut().as_mut() {
            rec.daemon_request_ms += elapsed.as_secs_f64() * 1000.0;
            if let Some(ms) = daemon_ms {
                rec.daemon_handle_ms += ms;
            }
            if let Some(ms) = bridge_ms {
                rec.bridge_roundtrip_ms += ms;
            }
            rec.last_work_end = Instant::now();
        }
    });
}

fn flush_timings() {
    TIMINGS.with(|slot| {
        if let Some(rec) = slot.borrow_mut().take() {
            eprintln!("{}", rec.format_report());
        }
    });
}

#[derive(Debug, Parser)]
#[command(name = "agent-browser-cli", version)]
pub struct Cli {
    /// 限定到指定任务创建的标签页
    #[arg(long, global = true)]
    task: Option<String>,
    /// 在 stderr 输出各阶段耗时统计（默认关闭，不改变 stdout）
    #[arg(long, global = true)]
    timings: bool,
    #[command(subcommand)]
    command: CommandKind,
}

#[derive(Debug, Subcommand)]
enum CommandKind {
    /// 创建、查看或结束任务
    #[command(subcommand)]
    Task(workflow::TaskAction),
    /// 保存或运行参数化 batch
    #[command(subcommand)]
    Workflow(workflow::WorkflowAction),
    /// 手动录制任务内的 batch 模板
    #[command(subcommand)]
    Record(workflow::RecordAction),
    /// 跨标签页搜索标题、URL 和正文
    SearchTabs(workflow::SearchArgs),
    Tabs(TabsArgs),
    Tabtree(TabtreeArgs),
    Lookup(LookupCommand),
    #[command(name = "profile-label")]
    ProfileLabel(ProfileLabelCommand),
    Scan(ScanArgs),
    Exec(ExecArgs),
    /// 依次执行 fill/click/text/select/check/press/wait/extract/assert/scroll/hover/find/snapshot，省略数组时从 stdin 读取
    Batch(BatchArgs),
    /// 查询 batch --request-id 的阶段或结果
    Result {
        request_id: String,
    },
    /// 等待 CSS 元素、页面文本、URL、JS 条件或新的网络响应
    Wait(WaitArgs),
    Snapshot(SnapshotArgs),
    /// 列出当前扩展有权限读取的 frame
    Frames(TabOnlyArgs),
    /// 搜索可见控件，支持关键词、role=button[name="保存"] 或语义选项
    Find(locate::FindArgs),
    Click(ClickArgs),
    Fill(FillCommandArgs),
    #[command(name = "send-keys")]
    SendKeys(SendKeysCommandArgs),
    #[command(name = "mouse-click")]
    MouseClick(TargetCommandArgs),
    Screenshot(ScreenshotArgs),
    #[command(name = "save-pdf")]
    SavePdf(SavePdfArgs),
    Network(NetworkCommand),
    Console(ConsoleCommand),
    Open(OpenArgs),
    Close(CloseArgs),
    Status,
    /// 列出轻量能力与限制（不启动 daemon）
    Capabilities,
    Logs(LogsArgs),
    Doctor,
    #[command(name = "install-skill")]
    InstallSkill(InstallSkillArgs),
    #[command(name = "set-extension-port")]
    SetExtensionPort(SetExtensionPortArgs),
    Stop,
    Restart,
    Daemon,
}

#[derive(Debug, Args)]
struct TabsArgs {
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
}

#[derive(Debug, Args)]
struct TabtreeArgs {
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    /// 输出完整 URL 和 session_key；默认使用 compact 输出以减少 token 消耗。
    #[arg(long)]
    full: bool,
}

#[derive(Debug, Args)]
struct ScanArgs {
    /// 每页正文最多返回的 Unicode 字符数
    #[arg(long, conflicts_with = "tabs_only")]
    max_chars: Option<std::num::NonZeroUsize>,
    /// 指定标签，多个编号用逗号分隔，例如 --tab 12,13
    #[arg(long, alias = "tabs", value_delimiter = ',')]
    tab: Vec<String>,
    /// 扫描所有匹配的标签页
    #[arg(long, conflicts_with = "tab")]
    all: bool,
    /// 并发数，省略数值时为 4，未指定 --tab 时扫描全部
    #[arg(long, num_args=0..=1, default_missing_value="4", value_parser=clap::value_parser!(u8).range(1..=16))]
    parallel: Option<u8>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    tabs_only: bool,
    #[arg(long)]
    text_only: bool,
    #[arg(long, default_value_t = 60.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct ClickArgs {
    /// 成功时精简输出，保留操作结果及校验信息
    #[arg(long)]
    compact: bool,
    #[command(flatten)]
    locator: server::locator::Options,
    #[command(flatten)]
    target_args: TargetCommandArgs,
    /// 匹配新请求的 URL 子串，或用 "POST /api/save" 限定方法及精确路径
    #[arg(long)]
    wait_response: Option<String>,
    /// 配合 --wait-response，按请求体/查询子串或 JSON 字段子集关联同路径并发请求
    #[arg(long)]
    match_request: Option<String>,
    /// 点击后核对页面包含指定文本
    #[arg(long)]
    expect_text: Option<String>,
    /// 期望响应的 JSON 对象字段子集（需同时指定 --wait-response）
    #[arg(long)]
    expect_json: Option<String>,
    /// 点击后等待页面 URL 包含指定子串
    #[arg(long)]
    wait_url: Option<String>,
    /// 点击前监听目标区域，等待元素、文本或属性变化（--deep 可进入开放的 Shadow DOM）
    #[arg(long)]
    wait_change: Option<String>,
    /// 点击后等待当前标签页打开的新标签页
    #[arg(long)]
    wait_new_tab: bool,
}

#[derive(Debug, Args)]
struct WaitArgs {
    /// 在授权的子文档中等待 --selector 或 --text
    #[arg(long, conflicts_with_all=["url","change","js","response"])]
    frame: Option<u32>,
    /// 等待指定 CSS 元素或其子树发生下一次 DOM 变化
    #[arg(long)]
    change: Option<String>,
    #[arg(long, alias = "target")]
    selector: Option<String>,
    /// 递归进入开放 Shadow DOM 查询 --selector、--change 或 --text
    #[arg(long, conflicts_with_all = ["frame", "url", "js", "response"])]
    deep: bool,
    #[arg(long)]
    text: Option<String>,
    /// URL 子串
    #[arg(long)]
    url: Option<String>,
    #[arg(long)]
    js: Option<String>,
    /// 新响应的 URL 子串
    #[arg(long, alias = "wait-response")]
    response: Option<String>,
    /// 条件成立后要求页面连续静默的毫秒数（1–60000，仅配合 --selector / --text，用于骨架屏防抖）
    #[arg(long, value_parser=clap::value_parser!(u64).range(1..=60000), conflicts_with_all=["frame","change","url","js","response"])]
    stable_ms: Option<u64>,
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
    #[arg(long, default_value_t = 0.1)]
    interval: f64,
}

#[derive(Debug, Args)]
#[command(
    after_help = r##"步骤为 JSON 数组，每步用 action 指定动作，参数名用下划线。也可从 stdin 读取。
  fill    {"action":"fill","target":"#name","value":"小林","ensure":true}
  select  {"action":"select","target":"#city","value":"sh"}  匹配 option.value
  check   {"action":"check","target":"#agree","checked":true}
  click   {"action":"click","target":"#save","ensure":true,"wait_response":"POST /api/save","expect_json":{"success":true},"expect_text":"保存成功","wait_timeout":10}
  click 还支持 wait_url、wait_change 和 wait_new_tab。click 和 press 会在动作前注册 wait_change，首次变化后返回，不保证数据已加载完成。
  wait    {"action":"wait","selector":"#result","text":"完成","deep":true}
  assert  {"action":"assert","target":"#total","equals":"100"}
  text    {"action":"text","target":"#result","deep":true}
  extract {"action":"extract","target":"article","deep":true,"fields":{"name":".name","price":".price"},"filter":{"field":"name","contains_any":["赞助","合作"],"exclude":"退订","ignore_case":true},"limit":3}
  extract.filter 可选字段：contains、contains_any（数组）、exclude、ignore_case（布尔）、field（仅配合 fields；省略时跨全部字段匹配）；先过滤再应用 limit。
  press   {"action":"press","key":"Enter","wait_change":".list","wait_timeout":5}
  scroll  {"action":"scroll","y":500}
  hover   {"action":"hover","target":"#help"}
  find    {"action":"find","role":"button","name":"保存"}
  snapshot {"action":"snapshot","controls":true}
同一页顺序执行，失败停止且不回滚。需回执时将提交按钮的 click 放进带唯一 --request-id 的 batch。
成功时 --compact 只输出最后一步，超大回执被截断时保留状态。result ID 可查进度和最终回执，reexecuted=false 表示没有重复执行。
失败时 step_execution 指当前步，retryable 指整批。refine_locator 需缩小定位范围，verify_state 先核实业务。daemon 重启后回执丢失。"##
)]
struct BatchArgs {
    /// 在当前 daemon 中保留 10 分钟回执，重复请求不重放
    #[arg(long)]
    request_id: Option<String>,
    /// 在最终回执中附上各步动作名和状态，不记录参数或页面内容
    #[arg(long, requires = "request_id")]
    step_summary: bool,
    steps: Option<String>,
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
    #[arg(long)]
    compact: bool,
}
#[derive(Debug, Args)]
#[command(after_help = r##"常用组合示例：
  轻量查询（JSON）   agent-browser-cli exec --fast --compact 'return document.title'
  轻量纯文本输出     agent-browser-cli exec --fast --raw 'return document.title'
  多行脚本从 stdin   agent-browser-cli exec --fast --raw --stdin <<'EOF'
                     return Array.from(document.querySelectorAll('h2'), n => n.innerText).join('\n');
                     EOF"##)]
struct ExecArgs {
    /// 直接执行异步 JS 函数体，需显式 return，不监控弹窗或新标签页
    #[arg(long, conflicts_with_all = ["monitor", "wait_js"])]
    fast: bool,
    #[arg(long)]
    compact: bool,
    /// 仅输出 JS 返回值：字符串按纯文本输出，其余类型输出紧凑 JSON；需配合 --fast
    #[arg(long, requires = "fast", conflicts_with = "compact")]
    raw: bool,
    #[arg(default_value = "")]
    script: String,
    #[arg(long)]
    file: Option<PathBuf>,
    /// 从标准输入读取脚本（最多 1 MiB），与脚本参数、--file 互斥
    #[arg(long, conflicts_with_all = ["file", "script"])]
    stdin: bool,
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    monitor: bool,
    #[arg(long)]
    wait_js: Option<String>,
    #[arg(long, default_value_t = 3.0)]
    wait_timeout: f64,
    #[arg(long, default_value_t = 0.1)]
    wait_interval: f64,
    #[arg(long, default_value_t = 60.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct SnapshotArgs {
    /// 按 frame 编号或 all 读取控件，分页参数对每个 frame 单独生效
    #[arg(long, alias="frames", conflicts_with_all=["viewport","fresh","details","diff","max_chars"])]
    frame: Option<String>,
    /// 忽略扩展的短时 AX 缓存，强制重新读取完整无障碍树
    #[arg(long)]
    fresh: bool,
    /// 静态页完整 AX 的最长复用时间（毫秒，默认 2000，上限 30000）
    #[arg(long, value_parser=clap::value_parser!(u32).range(1..=30000),conflicts_with_all=["frame","details","fresh","viewport","controls","max_chars","depth"])]
    ax_cache_ms: Option<u32>,
    /// 浅层 AX 树最大深度（例如 3，大幅降低长页无障碍树耗时）
    #[arg(long, value_parser=clap::value_parser!(u32).range(1..=64), conflicts_with_all=["frame","details","viewport","controls","max_chars","diff"])]
    depth: Option<u32>,
    /// 仅输出同一范围中增删或属性变化的控件，首次返回基线
    #[arg(long, conflicts_with = "max_chars")]
    diff: bool,
    #[command(flatten)]
    filters: server::locator::Filters,
    /// 按完整控件分页，限制输出字符数（含标题和分页信息）
    #[arg(long, conflicts_with = "details")]
    max_chars: Option<usize>,
    /// 仅列出当前视口内的常用控件（主文档）
    #[arg(long, conflicts_with_all = ["controls", "details"])]
    viewport: bool,
    /// 列出整个主文档的常用控件
    #[arg(long, conflicts_with = "details")]
    controls: bool,
    #[arg(long, conflicts_with = "details")]
    compact: bool,
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long, default_value_t = 0)]
    offset: usize,
    #[arg(long, default_value_t = 200)]
    limit: usize,
    #[arg(long)]
    details: bool,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct TargetCommandArgs {
    /// CSS、最近快照的 @e/@f 引用，或 find 保存的 locator=NAME
    #[arg(default_value = "")]
    target: String,
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    monitor: bool,
    #[arg(long)]
    wait_js: Option<String>,
    #[arg(long, default_value_t = 3.0)]
    wait_timeout: f64,
    #[arg(long, default_value_t = 0.1)]
    wait_interval: f64,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct FillCommandArgs {
    /// 成功时精简输出，保留操作结果及校验信息
    #[arg(long)]
    compact: bool,
    #[command(flatten)]
    locator: server::locator::Options,
    target: Option<String>,
    value: Option<String>,
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    append: bool,
    #[arg(long)]
    clear: bool,
    #[arg(long)]
    monitor: bool,
    #[arg(long)]
    wait_js: Option<String>,
    #[arg(long, default_value_t = 3.0)]
    wait_timeout: f64,
    #[arg(long, default_value_t = 0.1)]
    wait_interval: f64,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct SendKeysCommandArgs {
    keys: String,
    #[arg(long)]
    target: Option<String>,
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    monitor: bool,
    #[arg(long)]
    wait_js: Option<String>,
    #[arg(long, default_value_t = 3.0)]
    wait_timeout: f64,
    #[arg(long, default_value_t = 0.1)]
    wait_interval: f64,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct ScreenshotArgs {
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    target: Option<String>,
    #[arg(long)]
    selector: Option<String>,
    #[arg(long)]
    out: Option<PathBuf>,
    /// PNG 尝试无损压缩，仅在文件变小时采用；也支持 jpeg / jpg
    #[arg(long, default_value = "png")]
    format: String,
    /// JPEG 质量（1–100，默认 80）
    #[arg(long)]
    quality: Option<u8>,
    #[arg(long)]
    full_page: bool,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct SavePdfArgs {
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long, default_value = "a4")]
    paper: String,
    #[arg(long)]
    landscape: bool,
    #[arg(long, default_value_t = 1.0)]
    scale: f64,
    #[arg(long = "no-print-background")]
    no_print_background: bool,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Subcommand)]
enum NetworkAction {
    Start(TabOnlyArgs),
    List(NetworkListArgs),
    Detail(NetworkDetailArgs),
    Clear(TabOnlyArgs),
    Stop(TabOnlyArgs),
}

#[derive(Debug, Args)]
struct NetworkCommand {
    #[command(subcommand)]
    action: NetworkAction,
}

#[derive(Debug, Subcommand)]
enum ConsoleAction {
    Start(TabOnlyArgs),
    List(ConsoleListArgs),
    Clear(TabOnlyArgs),
    Stop(TabOnlyArgs),
}

#[derive(Debug, Args)]
struct ConsoleCommand {
    #[command(subcommand)]
    action: ConsoleAction,
}

#[derive(Debug, Args)]
struct TabOnlyArgs {
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct NetworkListArgs {
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    filter: Option<String>,
    #[arg(long, default_value_t = 100)]
    limit: usize,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct NetworkDetailArgs {
    request_id: String,
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct ConsoleListArgs {
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    level: Option<String>,
    #[arg(long, default_value_t = 100)]
    limit: usize,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct OpenArgs {
    target: String,
    #[arg(long)]
    background: bool,
    #[arg(long)]
    window: bool,
    #[arg(long)]
    focus: bool,
    #[arg(long)]
    tab: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    session: Option<String>,
    #[arg(long = "group-title")]
    group_title: Option<String>,
    #[arg(long, default_value_t = 10.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct CloseArgs {
    #[arg(long)]
    tab: String,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct LogsArgs {
    #[arg(long, default_value_t = 100)]
    tail: usize,
}

#[derive(Debug, Args)]
struct InstallSkillArgs {
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    yes: bool,
}

#[derive(Debug, Args)]
struct SetExtensionPortArgs {
    port: u16,
}

#[derive(Debug, Args)]
struct LookupCommand {
    #[command(subcommand)]
    target: LookupTarget,
}

#[derive(Debug, Subcommand)]
enum LookupTarget {
    Tab(LookupTabArgs),
    Browser(LookupBrowserArgs),
    Profile(LookupProfileArgs),
}

#[derive(Debug, Args)]
struct LookupTabArgs {
    tab: String,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
}

#[derive(Debug, Args)]
struct LookupBrowserArgs {
    browser: String,
}

#[derive(Debug, Args)]
struct LookupProfileArgs {
    profile: String,
}

#[derive(Debug, Args)]
struct ProfileLabelCommand {
    #[command(subcommand)]
    action: ProfileLabelAction,
}

#[derive(Debug, Subcommand)]
enum ProfileLabelAction {
    Set(ProfileLabelSetArgs),
    Clear(ProfileLabelClearArgs),
}

#[derive(Debug, Args)]
struct ProfileLabelSetArgs {
    label: String,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    tab: Option<String>,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

#[derive(Debug, Args)]
struct ProfileLabelClearArgs {
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    tab: Option<String>,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

fn exit_batch_error(error: Value) -> ! {
    eprintln!("{error}");
    flush_timings();
    std::process::exit(1);
}
fn parse_batch(input: &str) -> Result<Vec<server::BatchStep>, Value> {
    let invalid = |error: String| {
        json!({"ok":false,"error":error,"completed":0,"step_execution":"not_executed",
            "retryable":true,"next_action":"fix_request"})
    };
    let steps: Vec<server::BatchStep> =
        serde_json::from_str(input).map_err(|err| invalid(err.to_string()))?;
    if steps.is_empty() {
        return Err(invalid("batch 至少需要一步操作".into()));
    }
    for (index, step) in steps.iter().enumerate() {
        if let Err(err) = step.validate() {
            let mut failure = invalid(format!("batch step {}: {err:#}", index + 1));
            failure["failed_step"] = json!(index + 1);
            return Err(failure);
        }
    }
    Ok(steps)
}
pub fn run_with_start(process_start: Instant) -> Result<()> {
    let cli = match Cli::try_parse_from(env::args_os()) {
        Ok(cli) => cli,
        Err(error) if !error.use_stderr() => error.exit(),
        Err(error) => {
            eprintln!("{}", args::diagnostic(&error));
            std::process::exit(error.exit_code());
        }
    };
    if cli.timings {
        enable_timings(process_start);
    }
    let result = run_cli(cli);
    flush_timings();
    result
}

fn run_cli(cli: Cli) -> Result<()> {
    let task_name = cli.task.clone();
    if let CommandKind::Capabilities = &cli.command {
        print_json(capabilities_value());
        return Ok(());
    }
    if let CommandKind::Result { request_id } = &cli.command {
        ensure_server()?;
        print_json(request(
            "POST",
            "/batch/result",
            Some(json!({"request_id":request_id,"task":task_name})),
            3.0,
        )?);
        return Ok(());
    }
    let (command, mut task) = match workflow::prepare(cli)? {
        Some(prepared) => prepared,
        None => return Ok(()),
    };
    match command {
        CommandKind::Task(_) | CommandKind::Workflow(_) | CommandKind::Record(_) => unreachable!(),
        CommandKind::SearchTabs(args) => workflow::search(args, task.as_ref()),
        CommandKind::Tabs(args) if task.is_some() => workflow::tabs(args, task.as_ref()),
        CommandKind::Scan(args)
            if task.is_some() || args.all || args.parallel.is_some() || args.tab.len() > 1 =>
        {
            workflow::scan(args, task.as_ref())
        }
        CommandKind::Daemon => {
            let runtime = tokio::runtime::Runtime::new()?;
            runtime.block_on(server::run_daemon())
        }
        CommandKind::Tabs(args) => {
            ensure_server()?;
            let mut path = "/tabs".to_string();
            let mut query = Vec::new();
            if let Some(browser) = args.browser {
                query.push(format!("browser={}", query_escape(&browser)));
            }
            if let Some(profile) = args.profile {
                query.push(format!("profile={}", query_escape(&profile)));
            }
            if !query.is_empty() {
                path.push('?');
                path.push_str(&query.join("&"));
            }
            print_json(request("GET", &path, None, 30.0)?);
            Ok(())
        }
        CommandKind::Tabtree(args) => {
            ensure_server()?;
            let mut path = "/tabtree".to_string();
            let mut query = Vec::new();
            if let Some(tab) = args.tab {
                query.push(format!("tab={}", query_escape(&tab)));
            }
            if let Some(browser) = args.browser {
                query.push(format!("browser={}", query_escape(&browser)));
            }
            if let Some(profile) = args.profile {
                query.push(format!("profile={}", query_escape(&profile)));
            }
            if args.full {
                query.push("full=true".to_string());
            }
            if !query.is_empty() {
                path.push('?');
                path.push_str(&query.join("&"));
            }
            print_json(request("GET", &path, None, 30.0)?);
            Ok(())
        }
        CommandKind::Lookup(args) => run_lookup_command(args),
        CommandKind::ProfileLabel(args) => run_profile_label_command(args),
        CommandKind::Scan(args) => {
            ensure_server()?;
            let mut response = request(
                "POST",
                "/scan",
                Some(json!({
                    "tabs_only": args.tabs_only,
                    "text_only": args.text_only,
                    "switch_tab_id": args.tab.first(),
                    "browser": args.browser,
                    "profile": args.profile,
                    "timeout": args.timeout,
                })),
                request_wait_secs(args.timeout, 1.0, 0.0),
            )?;
            if response["ok"] == true {
                workflow::scan::cap(&mut response["result"], args.max_chars);
            }
            print_json(response);
            Ok(())
        }
        CommandKind::Wait(args) => {
            let condition = server::WaitCondition {
                target: args.selector,
                change: args.change,
                text: args.text,
                url: args.url,
                js: args.js,
                response: args.response,
                deep: args.deep,
                stable_ms: args.stable_ms,
                timeout: Some(args.timeout),
                interval: args.interval,
            };
            condition.validate()?;
            ensure_server()?;
            print_json(request(
                "POST",
                if args.frame.is_some() {
                    "/frames/wait"
                } else {
                    "/wait"
                },
                Some(json!({
                    "switch_tab_id":args.tab, "browser":args.browser, "profile":args.profile,
                    "condition":condition,
                    "frame":args.frame,
                })),
                request_wait_secs(args.timeout, 1.0, 0.0),
            )?);
            Ok(())
        }
        CommandKind::Result { .. } => unreachable!("回执查询已处理"),
        CommandKind::Batch(args) => {
            let input = match args.steps {
                Some(value) => value,
                None => io::read_to_string(io::stdin())?,
            };
            let steps = parse_batch(&input).unwrap_or_else(|error| exit_batch_error(error));
            ensure_server()?;
            let mut payload = json!({
                "switch_tab_id":args.tab, "browser":args.browser, "profile":args.profile,
                "steps":steps, "timeout":args.timeout,
                "request_id":args.request_id, "task":task_name,
            });
            // 旧 daemon 对原始 JSON 计算指纹，关闭摘要时保留原有请求形状。
            if args.step_summary {
                payload["step_summary"] = json!(true);
            }
            let response = request(
                "POST",
                if args.request_id.is_some() {
                    "/batch/tracked"
                } else {
                    "/batch"
                },
                Some(payload),
                request_wait_secs(args.timeout, 1.0, 0.0),
            )
            .unwrap_or_else(|err| {
                // HTTP 失败时 daemon 仍可能继续执行，不能把断连当成未提交。
                let failure = json!({
                    "ok":false,"status":"unknown","error":err.to_string(),
                    "request_id":args.request_id,"retryable":false,
                    "next_action":if args.request_id.is_some() { "poll_result" } else { "verify_state" }
                });
                exit_batch_error(failure)
            });
            if let Some(scope) = &mut task {
                if response["replayed"] != true {
                    scope.record_batch(&response, &steps)?;
                }
            }
            if args.compact && response["ok"] == true && response["result_truncated"] != true {
                println!("{}", response["result"]["last"]);
            } else {
                print_json(response);
            }
            Ok(())
        }
        CommandKind::Exec(args) => {
            let script = if args.stdin {
                args::read_stdin_limited(io::stdin().lock(), args::EXEC_STDIN_MAX_BYTES)?
            } else if let Some(file) = args.file {
                std::fs::read_to_string(file)?
            } else {
                args.script
            };
            if task.is_some() {
                workflow::check_script(&script)?;
            }
            ensure_server()?;
            let mut response = request(
                "POST",
                if args.fast { "/eval" } else { "/exec" },
                Some(json!({
                    "script": script,
                    "switch_tab_id": args.tab,
                    "browser": args.browser,
                    "profile": args.profile,
                    "no_monitor": !args.monitor,
                    "wait_js": args.wait_js,
                    "wait_timeout": args.wait_timeout,
                    "wait_interval": args.wait_interval,
                    "timeout": args.timeout,
                })),
                request_wait_secs(
                    args.timeout,
                    if args.monitor {
                        EXEC_MONITOR_STAGES
                    } else {
                        1.0
                    },
                    0.0,
                ),
            )?;
            if task.is_some() {
                workflow::strip_new_tabs(&mut response);
            }
            if args.raw && args.fast {
                if response["ok"] == true {
                    println!("{}", format_exec_raw(&response["result"]["js_return"]));
                } else {
                    print_json(response);
                    flush_timings();
                    std::process::exit(1);
                }
            } else if args.compact && args.fast && response["ok"] == true {
                println!("{}", response["result"]["js_return"]);
            } else if args.compact {
                println!("{response}");
            } else {
                print_json(response);
            }
            Ok(())
        }
        CommandKind::Find(args) => locate::find(args),
        CommandKind::Frames(args) => {
            ensure_server()?;
            print_json(request(
                "POST",
                "/frames",
                Some(
                    json!({"switch_tab_id":args.tab,"browser":args.browser,"profile":args.profile,"timeout":args.timeout}),
                ),
                args.timeout,
            )?);
            Ok(())
        }
        CommandKind::Snapshot(args) => {
            if args.ax_cache_ms.is_some() && args.filters.active() {
                return Err(anyhow!("--ax-cache-ms 仅适用于完整 AX 快照"));
            }
            if args.frame.is_some() && args.filters.active() {
                return Err(anyhow!("--frame 不能组合主文档筛选参数"));
            }
            ensure_server()?;
            let response = request(
                "POST",
                if args.frame.is_some() {
                    "/frames"
                } else if args.diff {
                    "/snapshot/diff"
                } else if args.filters.active() || args.max_chars.is_some() {
                    "/snapshot/locate"
                } else if args.viewport || args.controls {
                    "/snapshot/controls"
                } else {
                    "/snapshot"
                },
                Some(locate::merge(
                    &args.filters,
                    json!({
                        "max_chars": args.max_chars,
                        "compact": args.compact,
                        "switch_tab_id": args.tab,
                        "browser": args.browser,
                        "profile": args.profile,
                        "offset": args.offset,
                        "limit": args.limit,
                        "details": args.details,
                        "controls": args.controls,
                        "viewport": args.viewport,
                        "diff": args.diff,
                        "fresh": args.fresh,
                        "ax_cache_ms": args.ax_cache_ms,
                        "depth": args.depth,
                        "frame": args.frame,
                        "timeout": args.timeout,
                    }),
                )),
                args.timeout,
            )?;
            if let Some(max) = args.max_chars.filter(|_| response["ok"] == true) {
                print!("{}", locate::bounded(response, args.compact, max)?);
            } else if args.compact && response["ok"] == true {
                print!("{}", compact_snapshot(&response["result"]));
            } else {
                print_json(response);
            }
            Ok(())
        }
        CommandKind::Click(args) => {
            let ClickArgs {
                compact,
                locator,
                target_args,
                wait_response,
                match_request,
                expect_text,
                expect_json,
                wait_url,
                wait_change,
                wait_new_tab,
            } = args;
            let match_request = match_request
                .as_deref()
                .map(parse_match_request)
                .transpose()?;
            if match_request.is_some()
                && wait_response
                    .as_deref()
                    .is_none_or(|value| value.trim().is_empty())
            {
                return Err(anyhow!("--match-request 需要与 --wait-response 一起使用"));
            }
            let expect_json = expect_json.as_deref().map(parse_expect_json).transpose()?;
            if expect_json.is_some()
                && wait_response
                    .as_deref()
                    .is_none_or(|value| value.trim().is_empty())
            {
                return Err(anyhow!("--expect-json 需要与 --wait-response 一起使用"));
            }
            if wait_url
                .as_deref()
                .is_some_and(|value| value.trim().is_empty())
            {
                return Err(anyhow!("--wait-url 不能为空"));
            }
            if wait_change
                .as_deref()
                .is_some_and(|value| value.trim().is_empty())
            {
                return Err(anyhow!("--wait-change 不能为空"));
            }
            let response = run_target_command(
                "/click",
                TARGET_MONITOR_STAGES,
                target_args,
                server::ClickChecks {
                    wait_response,
                    match_request,
                    expect_text,
                    expect_json,
                    wait_url,
                    wait_change,
                    wait_new_tab,
                    deep: locator.filters.deep,
                },
                locator,
            )?;
            workflow::report(task.as_mut(), response, "click", compact)
        }
        CommandKind::MouseClick(args) => {
            print_json(run_target_command(
                "/mouse-click",
                MOUSE_CLICK_MONITOR_STAGES,
                args,
                Default::default(),
                Default::default(),
            )?);
            Ok(())
        }
        CommandKind::Fill(mut args) => {
            if args.locator.filters.has_target() && !args.clear && args.value.is_none() {
                args.value = args.target.take();
            }
            let eligible = !args.append && !args.clear && args.value.is_some();
            let compact = args.compact;
            workflow::report(
                task.as_mut().filter(|_| eligible),
                run_fill_command(args)?,
                "fill",
                compact,
            )
        }
        CommandKind::SendKeys(args) => run_send_keys_command(args),
        CommandKind::Screenshot(args) => run_screenshot_command(args),
        CommandKind::SavePdf(args) => run_save_pdf_command(args),
        CommandKind::Network(args) => run_network_command(args),
        CommandKind::Console(args) => run_console_command(args),
        CommandKind::Open(args) => {
            if !args.timeout.is_finite() || args.timeout <= 0.0 {
                return Err(anyhow!("open --timeout 必须是大于 0 的有限秒数"));
            }
            ensure_server()?;
            let cwd = env::current_dir().context("无法读取当前工作目录")?;
            let request_timeout = (args.timeout + 20.0).max(30.0);
            let mut response = request(
                "POST",
                "/open",
                Some(json!({
                    "target": args.target.clone(),
                    "url": args.target,
                    "cwd": cwd,
                    "active": !args.background,
                    "window": args.window,
                    "allow_focus": args.focus,
                    "switch_tab_id": args.tab,
                    "browser": args.browser,
                    "profile": args.profile,
                    "session": args.session,
                    "group_title": args.group_title,
                    "readiness_timeout": args.timeout,
                })),
                request_timeout,
            )?;
            if let Some(scope) = &mut task {
                scope.opened(&mut response)?;
            }
            print_json(response);
            Ok(())
        }
        CommandKind::Close(args) => {
            ensure_server()?;
            let mut response = request(
                "POST",
                "/close",
                Some(
                    json!({ "tab_id": args.tab, "browser": args.browser, "profile": args.profile }),
                ),
                args.timeout,
            )?;
            if let Some(scope) = &mut task {
                scope.closed(&args.tab, &mut response)?;
            }
            print_json(response);
            Ok(())
        }
        CommandKind::Capabilities => unreachable!("能力查询已处理"),
        CommandKind::Status => {
            print_json(status_value()?);
            Ok(())
        }
        CommandKind::Logs(args) => print_logs(args.tail),
        CommandKind::Doctor => {
            print_json(doctor_value()?);
            Ok(())
        }
        CommandKind::InstallSkill(args) => install_skill(args),
        CommandKind::SetExtensionPort(args) => {
            let was_running = is_server_alive();
            let config = config::set_extension_port(args.port)?;
            let mut restarted = false;
            if was_running {
                let _ = request("POST", "/shutdown", Some(json!({})), 3.0);
                wait_server_stopped(Duration::from_secs(5));
                ensure_server()?;
                restarted = true;
            }
            print_json(json!({
                "ok": true,
                "extension_port": config.extension_port,
                "restarted": restarted
            }));
            Ok(())
        }
        CommandKind::Stop => {
            match request("POST", "/shutdown", Some(json!({})), 3.0) {
                Ok(value) => print_json(value),
                Err(_) => print_json(json!({ "ok": true, "status": "not_running" })),
            }
            Ok(())
        }
        CommandKind::Restart => {
            let _ = request("POST", "/shutdown", Some(json!({})), 3.0);
            wait_server_stopped(Duration::from_secs(5));
            ensure_server()?;
            print_json(request("GET", "/health", None, 3.0)?);
            Ok(())
        }
    }
}

fn capabilities_value() -> Value {
    let aliases: serde_json::Map<String, Value> = args::LONG_ALIASES
        .iter()
        .map(|(name, aliases)| (name.to_string(), json!(aliases)))
        .collect();
    json!({
        "ok": true,
        "name": "agent-browser-cli",
        "version": env!("CARGO_PKG_VERSION"),
        "build": option_env!("GITHUB_SHA").and_then(|sha| sha.get(..7)).unwrap_or("local"),
        "alias_scopes": {"text":"scan","script-file":"exec"},
        "commands": <Cli as clap::CommandFactory>::command().get_subcommands().map(|cmd|cmd.get_name()).collect::<Vec<_>>(),
        "features": ["exec-stdin", "leading-options", "multi-tab", "frames", "parallel-scan"],
        "limits": {
            "exec_stdin_bytes": args::EXEC_STDIN_MAX_BYTES,
            "expect_json_bytes": MAX_EXPECT_JSON_BYTES,
        },
        "aliases": Value::Object(aliases),
    })
}

fn query_escape(input: &str) -> String {
    input
        .bytes()
        .flat_map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => vec![b as char],
            _ => format!("%{b:02X}").chars().collect(),
        })
        .collect()
}

fn request(method: &str, path: &str, payload: Option<Value>, timeout_secs: f64) -> Result<Value> {
    // 同一次 CLI 调用共享 loopback 连接，健康检查和实际命令各自保留超时。
    static CLIENT: std::sync::OnceLock<Client> = std::sync::OnceLock::new();
    if CLIENT.get().is_none() {
        let _ = CLIENT.set(Client::builder().no_proxy().build()?);
    }
    let client = CLIENT.get().expect("已初始化本地 HTTP 客户端");
    let url = format!("http://{HOST}:{PORT}{path}");
    let token = config::load_api_token()?;
    let with_token = |request: reqwest::blocking::RequestBuilder| {
        let request = request.timeout(Duration::from_secs_f64(timeout_secs.max(0.1)));
        if let Some(token) = token.as_deref() {
            request.header(config::API_TOKEN_HEADER, token)
        } else {
            request
        }
    };
    let req_started = Instant::now();
    let response = match method {
        "GET" => with_token(client.get(url)).send()?,
        "POST" => with_token(client.post(url))
            .json(&payload.unwrap_or_else(|| json!({})))
            .send()?,
        _ => return Err(anyhow!("不支持的 HTTP 方法: {method}")),
    };
    let daemon_ms = response
        .headers()
        .get(server::TIMING_DAEMON_MS_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<f64>().ok());
    let bridge_ms = response
        .headers()
        .get(server::TIMING_BRIDGE_MS_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<f64>().ok());
    let body: Value = response.json()?;
    if path != "/health" {
        record_request_timing(req_started.elapsed(), daemon_ms, bridge_ms);
    }
    Ok(body)
}

/// 端口上有没有人监听。只看端口、不看 token：daemon 可能在跑但拒绝当前 token，
/// 那是另一类问题，不能误判成“没启动”再去起一个新 daemon。
fn is_server_alive() -> bool {
    tcp_listening(PORT)
}

fn health_running() -> bool {
    request("GET", "/health", None, 2.0)
        .ok()
        .and_then(|value| value.get("running").and_then(Value::as_bool))
        .unwrap_or(false)
}

fn ensure_api_access() -> Result<()> {
    let response = request("GET", "/health", None, 2.0);
    match response {
        Ok(value) => {
            let error_code = value
                .get("error_code")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if error_code != "invalid_api_token" {
                return Ok(());
            }
            // token 文件和 daemon 内存里的值对不上。删掉文件后 daemon 会自己补写，
            // 补写完成即可恢复，不需要用户去杀进程。
            if let Ok(path) = config::api_token_path() {
                let _ = fs::remove_file(&path);
            }
            for _ in 0..12 {
                sleep(Duration::from_millis(500));
                if health_running() {
                    return Ok(());
                }
            }
            Err(anyhow!(
                "本地 API 端口 {PORT} 可达，但 api-token 无法通过校验；已等待 daemon 重写 token 仍未恢复，请结束占用该端口的进程后重试"
            ))
        }
        Err(_) => Err(anyhow!(
            "本地端口 {PORT} 已被占用，但 /health 响应无法解析；可能是其他程序占用了 API 端口，请结束后重试"
        )),
    }
}

fn ensure_server() -> Result<()> {
    let started = Instant::now();
    if health_running() {
        record_health_timing(started.elapsed());
        return Ok(());
    }
    let lock_path = project_dir().join(".agent-browser-cli.lock");
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    lock.lock_exclusive()?;
    let result = ensure_server_locked();
    let _ = lock.unlock();
    record_health_timing(started.elapsed());
    result
}

fn ensure_server_locked() -> Result<()> {
    if is_server_alive() {
        return ensure_api_access();
    }
    start_server()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        // 端口先于 token 就绪：只有 health 能正常返回才算真的可用。
        if health_running() {
            return Ok(());
        }
        sleep(Duration::from_millis(200));
    }
    Err(anyhow!(
        "agent-browser-cli server 启动超时，查看 agent-browser-cli logs --tail 100"
    ))
}

/// daemon.log 只增不减会把日志刷成几十 MB；超过上限时在启动前转存一份最近的备份。
fn rotate_daemon_log(path: &Path) {
    const MAX_BYTES: u64 = 5 * 1024 * 1024;
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() <= MAX_BYTES {
        return;
    }
    let backup = path.with_extension("log.1");
    let _ = fs::remove_file(&backup);
    let _ = fs::rename(path, &backup);
}

fn start_server() -> Result<()> {
    let exe = env::current_exe()?;
    let log_path = config::ensure_log_file()?;
    rotate_daemon_log(&log_path);
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("打开 daemon 日志失败: {}", log_path.display()))?;
    let log_err = log.try_clone()?;
    let mut command = Command::new(exe);
    command
        .arg("daemon")
        .current_dir(project_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 后台 daemon 必须脱离当前终端会话，否则 CLI 退出后子进程会被一起回收。
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    command.spawn()?;
    Ok(())
}

fn wait_server_stopped(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !is_server_alive() {
            return true;
        }
        sleep(Duration::from_millis(100));
    }
    !is_server_alive()
}

fn project_dir() -> PathBuf {
    env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .or_else(|| env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn compact_snapshot(result: &Value) -> String {
    fn render(nodes: &Value, depth: usize, out: &mut String) {
        let Some(rows) = nodes.as_array() else { return };
        for row in rows {
            out.push_str(&"  ".repeat(depth));
            if let Some(id) = row["ref"].as_str() {
                out.push_str(id);
                out.push(' ');
            }
            out.push_str(row["role"].as_str().unwrap_or("node"));
            if let Some(name) = row.get("name") {
                out.push_str(&format!(" {name}"));
            }
            if let Some(fields) = row.as_object() {
                for (key, value) in fields {
                    if !matches!(key.as_str(), "ref" | "role" | "name" | "children") {
                        out.push_str(&format!(" {key}={value}"));
                    }
                }
            }
            out.push('\n');
            render(&row["children"], depth + 1, out);
        }
    }
    if result["delta"]["reset"] == false {
        let mut out = String::new();
        if let Some(removed) = result["delta"]["removed"].as_array() {
            for id in removed.iter().filter_map(Value::as_str) {
                out.push_str(&format!("- {id}\n"));
            }
        }
        render(&result["tree"], 0, &mut out);
        if out.is_empty() {
            return "unchanged\n".into();
        }
        return out;
    }
    let mut out = format!(
        "tab {} {} {}\n",
        result["tab_id"],
        result["title"],
        result["scope"].as_str().unwrap_or("ax")
    );
    if result["delta"]["reset"] == true {
        out.push_str("baseline\n");
    }
    if let Some(name) = result["saved_locator"].as_str() {
        out.push_str(&format!("saved locator={name}\n"));
    }
    render(&result["tree"], 0, &mut out);
    if let Some(next) = result["pagination"]["next_offset"].as_u64() {
        if let Some(total) = result["pagination"]["total_operable"].as_u64() {
            out.push_str(&format!("剩余 {} 项 ", total.saturating_sub(next)));
        }
        out.push_str(&format!("... --offset {next}\n"));
    }
    out
}
fn format_exec_raw(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn print_json(value: Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string())
    );
}

fn status_value() -> Result<Value> {
    let configured = config::load_or_create()?.extension_port;
    let response = request("GET", "/health", None, 2.0);
    let running = response
        .as_ref()
        .ok()
        .and_then(|value| value.get("running").and_then(Value::as_bool))
        .unwrap_or(false);
    let value = if running {
        enrich_status(response.ok().unwrap_or(Value::Null))
    } else if is_server_alive() {
        json!({
            "ok": true,
            "healthy": false,
            "summary": "api_access_denied",
            "message": format!("本地 {PORT} 端口有服务在响应，但当前 api-token 无法访问；daemon 会重写缺失的 token 文件，可重试，或结束占用该端口的进程"),
            "running": true,
            "ready": false,
            "ports": {
                "api": PORT,
                "extension": {
                    "configured": configured,
                    "listening": null,
                    "bound": false,
                    "matched": false,
                    "error": null
                }
            },
            "connection": {
                "extension_connected": false,
                "active_tabs": 0
            }
        })
    } else {
        json!({
            "ok": true,
            "healthy": false,
            "summary": "daemon_not_running",
            "message": "daemon 未运行；执行 tabs/open/exec/scan 会自动启动，或运行 agent-browser-cli restart 手动启动",
            "running": false,
            "ready": false,
            "ports": {
                "api": PORT,
                "extension": {
                    "configured": configured,
                    "listening": null,
                    "bound": false,
                    "matched": false,
                    "error": null
                }
            },
            "connection": {
                "extension_connected": false,
                "active_tabs": 0
            }
        })
    };
    Ok(value)
}

fn enrich_status(mut value: Value) -> Value {
    let running = value
        .get("running")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ready = value.get("ready").and_then(Value::as_bool).unwrap_or(false);
    let bound = value
        .pointer("/ports/extension/bound")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let ws_error = value
        .pointer("/ports/extension/error")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let matched = value
        .pointer("/ports/extension/matched")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let extension_connected = value
        .pointer("/connection/extension_connected")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let active_tabs = value
        .pointer("/connection/active_tabs")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let (healthy, summary, message): (bool, &'static str, String) = if !running {
        (
            false,
            "daemon_not_running",
            "daemon 未运行；执行 tabs/open/exec/scan 会自动启动，或运行 agent-browser-cli restart 手动启动"
                .to_string(),
        )
    } else if !bound {
        let detail = if ws_error.is_empty() {
            "WebSocket 端口没有监听成功；多半是端口被其他程序占用，换一个插件端口后 restart"
                .to_string()
        } else {
            format!("WebSocket 端口监听失败：{ws_error}；换一个插件端口后 restart")
        };
        (false, "extension_port_unavailable", detail)
    } else if !matched {
        (
            false,
            "port_mismatch",
            "CLI 配置的插件端口和 daemon 实际监听端口不一致；运行 agent-browser-cli restart 让配置生效"
                .to_string(),
        )
    } else if !extension_connected {
        (
            false,
            "extension_not_connected",
            "浏览器插件未连接；确认 Chrome 已打开、插件已启用，且插件端口和 CLI 配置一致"
                .to_string(),
        )
    } else if active_tabs == 0 || !ready {
        (
            false,
            "no_active_tabs",
            "插件已连接，暂无可操作网页。可用 open <网址> 打开第一个网页".to_string(),
        )
    } else {
        (
            true,
            "ready",
            "daemon、插件连接和浏览器标签页均可用".to_string(),
        )
    };
    value["ok"] = json!(true);
    value["healthy"] = json!(healthy);
    value["summary"] = json!(summary);
    value["message"] = json!(message);
    value
}

fn print_logs(tail: usize) -> Result<()> {
    let path = config::daemon_log_path()?;
    if !path.exists() {
        return Err(anyhow!(
            "日志文件不存在或尚无日志: {}；先运行 agent-browser-cli tabs/open/exec/scan 或 restart 启动 daemon",
            path.display()
        ));
    }
    let content = fs::read_to_string(&path)
        .with_context(|| format!("读取日志文件失败: {}", path.display()))?;
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(tail);
    for line in &lines[start..] {
        println!("{line}");
    }
    Ok(())
}

fn doctor_value() -> Result<Value> {
    let exe_ok = env::current_exe().map(|p| p.is_file()).unwrap_or(false);
    let config_path = config::config_path()?;
    let config_exists = config_path.exists();
    let config_result = config::load_existing();
    let (configured_port, config_ok, config_hint) = match config_result {
        Ok(cfg) => (Some(cfg.extension_port), true, Value::Null),
        Err(err) => (None, false, json!(err.to_string())),
    };
    let api_reachable = tcp_listening(PORT);
    let health = request("GET", "/health", None, 1.0).ok();
    let listening_port = health
        .as_ref()
        .and_then(|v| v.pointer("/ports/extension/listening"))
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok());
    // daemon 自己报告的绑定结果才是权威：端口上有人监听不等于自家的 WebSocket 起来了。
    let ws_bound = health
        .as_ref()
        .and_then(|v| v.pointer("/ports/extension/bound"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ws_error = health
        .as_ref()
        .and_then(|v| v.pointer("/ports/extension/error"))
        .cloned()
        .unwrap_or(Value::Null);
    let extension_port_ok = ws_bound;
    let port_held_by_other = !ws_bound
        && configured_port
            .or(listening_port)
            .map(tcp_listening)
            .unwrap_or(false);
    let extension_connected = health
        .as_ref()
        .and_then(|v| v.pointer("/connection/extension_connected"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let active_tabs = health
        .as_ref()
        .and_then(|v| v.pointer("/connection/active_tabs"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let file_scheme_profiles = health
        .as_ref()
        .and_then(|v| v.pointer("/connection/profiles"))
        .cloned()
        .unwrap_or_else(|| json!([]));
    let running = health
        .as_ref()
        .and_then(|v| v.get("running"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ready = health
        .as_ref()
        .and_then(|v| v.get("ready"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let port_conflict = configured_port == Some(PORT);
    let port_matched =
        configured_port.is_some() && listening_port.is_some() && configured_port == listening_port;
    let log_path = config::daemon_log_path()?;

    let mut checks = Vec::new();
    checks.push(json!({
        "name": "cli",
        "ok": exe_ok,
        "hint": if exe_ok { Value::Null } else { json!("当前 CLI 二进制不可执行或无法定位") }
    }));
    checks.push(json!({
        "name": "api",
        "ok": api_reachable,
        "host": HOST,
        "port": PORT,
        "hint": if api_reachable { Value::Null } else { json!("daemon API 未监听；doctor 不会自动启动 daemon，可运行 agent-browser-cli restart") }
    }));
    checks.push(json!({
        "name": "config",
        "ok": config_ok,
        "path": config_path,
        "exists": config_exists,
        "extension_port": configured_port,
        "hint": config_hint
    }));
    checks.push(json!({
        "name": "extension_port",
        "ok": extension_port_ok && !port_conflict,
        "configured_port": configured_port,
        "listening_port": listening_port,
        "port_matched": port_matched,
        "port_held_by_other": port_held_by_other,
        "error": ws_error,
        "hint": extension_port_hint(
            configured_port,
            listening_port,
            extension_port_ok,
            port_conflict,
            port_held_by_other
        )
    }));
    checks.push(json!({
        "name": "health",
        "ok": running,
        "running": running,
        "ready": ready,
        "extension_connected": extension_connected,
        "active_tabs": active_tabs,
        "hint": if running { Value::Null } else { json!("daemon 未运行；运行 agent-browser-cli restart 或执行 tabs/open/exec/scan 自动启动") }
    }));
    checks.push(json!({
        "name": "extension_connected",
        "ok": extension_connected,
        "configured_port": configured_port,
        "listening_port": listening_port,
        "connected": extension_connected,
        "hint": if extension_connected { Value::Null } else { json!(format!("浏览器插件未连接；确认插件已启用，且插件端口为 {}", configured_port.unwrap_or(config::DEFAULT_EXTENSION_PORT))) }
    }));
    checks.push(json!({
        "name": "active_tabs",
        "ok": active_tabs > 0,
        "active_tabs": active_tabs,
        "hint": if active_tabs > 0 { Value::Null } else if extension_connected { json!("可用 open <网址> 打开第一个网页") } else { json!("请先连接浏览器插件") }
    }));
    checks.push(json!({
        "name": "file_scheme_access",
        "ok": true,
        "optional": true,
        "profiles": file_scheme_profiles,
        "hint": "文件网址访问是可选能力；关闭时不影响普通 http/https 页面控制"
    }));

    let ok = checks
        .iter()
        .all(|c| c.get("ok").and_then(Value::as_bool).unwrap_or(false));
    Ok(json!({
        "ok": ok,
        "checks": checks,
        "log_path": log_path,
        "log_exists": log_path.exists()
    }))
}

fn extension_port_hint(
    configured: Option<u16>,
    listening: Option<u16>,
    extension_port_ok: bool,
    port_conflict: bool,
    port_held_by_other: bool,
) -> Value {
    if port_conflict {
        json!("插件端口不能和 API 端口 18767 相同；运行 agent-browser-cli set-extension-port <port> 修改")
    } else if configured.is_some() && listening.is_some() && configured != listening {
        json!("CLI 配置和 daemon 实际监听端口不一致；运行 agent-browser-cli restart 让配置生效")
    } else if port_held_by_other {
        json!("插件端口被其他程序占用，daemon 的 WebSocket 没起来；用 agent-browser-cli set-extension-port <port> 换一个端口后 restart")
    } else if !extension_port_ok {
        json!("当前插件端口未监听；daemon 未启动或 WebSocket 端口启动失败")
    } else {
        Value::Null
    }
}

fn tcp_listening(port: u16) -> bool {
    TcpStream::connect_timeout(
        &format!("{HOST}:{port}").parse().expect("固定地址应可解析"),
        Duration::from_millis(300),
    )
    .is_ok()
}
#[derive(Debug)]
struct SkillPlanItem {
    path: PathBuf,
    action: String,
    will_write: bool,
    note: String,
}

fn install_skill(args: InstallSkillArgs) -> Result<()> {
    let source = resolve_skill_source()?;
    let home = home_dir()?;
    let main_target = home.join(".agents/skills/agent-browser-cli");
    let mut plan = Vec::new();
    plan.push(SkillPlanItem {
        path: main_target.clone(),
        action: if main_target.exists() {
            "update_main"
        } else {
            "create_main"
        }
        .to_string(),
        will_write: true,
        note: format!("复制内置 skill 目录: {}", source.display()),
    });

    for parent in [
        home.join(".codex/skills"),
        home.join(".claude/skills"),
        home.join(".config/agents/skills"),
        home.join(".cursor/skills"),
        home.join(".gemini/skills"),
    ] {
        let target = parent.join("agent-browser-cli");
        if !parent.exists() {
            plan.push(SkillPlanItem {
                path: target,
                action: "skip_missing_parent".to_string(),
                will_write: false,
                note: "父目录不存在，跳过软链接".to_string(),
            });
            continue;
        }
        let meta = fs::symlink_metadata(&target).ok();
        if let Some(meta) = meta {
            if meta.file_type().is_symlink() {
                plan.push(SkillPlanItem {
                    path: target,
                    action: "update_symlink".to_string(),
                    will_write: true,
                    note: format!("更新软链接到 {}", main_target.display()),
                });
            } else {
                plan.push(SkillPlanItem {
                    path: target,
                    action: "skip_existing_entity".to_string(),
                    will_write: false,
                    note: "目标已存在且不是软链接，必须手动处理，--yes 也不会覆盖".to_string(),
                });
            }
        } else {
            plan.push(SkillPlanItem {
                path: target,
                action: "create_symlink".to_string(),
                will_write: true,
                note: format!("创建软链接到 {}", main_target.display()),
            });
        }
    }

    print_skill_plan(&plan, args.dry_run);
    if args.dry_run {
        return Ok(());
    }
    if !args.yes && !confirm_install()? {
        println!("已取消安装");
        return Ok(());
    }

    copy_dir_clean(&source, &main_target)?;
    for item in plan
        .iter()
        .filter(|item| item.action.ends_with("symlink") && item.will_write)
    {
        if let Some(parent) = item.path.parent() {
            fs::create_dir_all(parent)?;
        }
        if fs::symlink_metadata(&item.path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            remove_path(&item.path)?;
        }
        create_symlink_dir(&main_target, &item.path)?;
    }
    println!("安装完成: {}", main_target.join("SKILL.md").display());
    Ok(())
}

fn print_skill_plan(plan: &[SkillPlanItem], dry_run: bool) {
    println!("agent-browser-cli skill 安装计划");
    if dry_run {
        println!("模式: dry-run，不写文件、不创建软链接");
    }
    for item in plan {
        println!(
            "- [{}] {} -> {} ({})",
            if item.will_write { "write" } else { "skip" },
            item.action,
            item.path.display(),
            item.note
        );
    }
}

fn confirm_install() -> Result<bool> {
    print!("确认执行以上安装计划？输入 yes 继续: ");
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    Ok(input.trim() == "yes")
}

fn resolve_skill_source() -> Result<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(package_dir) = env::var_os("AGENT_BROWSER_CLI_PACKAGE_DIR") {
        candidates.push(PathBuf::from(package_dir).join("skills/agent-browser-cli"));
    }
    if let Ok(exe) = env::current_exe().and_then(|path| path.canonicalize()) {
        for ancestor in exe.ancestors().take(6) {
            candidates.push(ancestor.join("skills/agent-browser-cli"));
        }
    }
    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd.join("skills/agent-browser-cli"));
    }
    for candidate in candidates {
        if candidate.join("SKILL.md").is_file() {
            return Ok(candidate);
        }
    }
    Err(anyhow!("找不到内置 skill 目录 skills/agent-browser-cli"))
}

fn copy_dir_clean(source: &Path, target: &Path) -> Result<()> {
    if target.exists() || fs::symlink_metadata(target).is_ok() {
        if fs::symlink_metadata(target)?.file_type().is_symlink() {
            return Err(anyhow!("主安装目录不能是软链接: {}", target.display()));
        }
        fs::remove_dir_all(target)
            .with_context(|| format!("清理主安装目录失败: {}", target.display()))?;
    }
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let src = entry.path();
        let dst = target.join(entry.file_name());
        let meta = entry.file_type()?;
        if meta.is_dir() {
            copy_dir_clean(&src, &dst)?;
        } else if meta.is_file() {
            fs::copy(&src, &dst).with_context(|| format!("复制文件失败: {}", src.display()))?;
        }
    }
    Ok(())
}

fn remove_path(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || meta.is_file() {
        fs::remove_file(path)?;
    } else if meta.is_dir() {
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

#[cfg(unix)]
fn create_symlink_dir(source: &Path, target: &Path) -> Result<()> {
    std::os::unix::fs::symlink(source, target)
        .with_context(|| format!("创建软链接失败: {}", target.display()))
}

#[cfg(windows)]
fn create_symlink_dir(source: &Path, target: &Path) -> Result<()> {
    std::os::windows::fs::symlink_dir(source, target)
        .with_context(|| format!("创建软链接失败: {}", target.display()))
}

fn home_dir() -> Result<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("无法定位用户主目录"))
}

fn run_lookup_command(args: LookupCommand) -> Result<()> {
    ensure_server()?;
    let path = match args.target {
        LookupTarget::Tab(args) => {
            let mut path = format!("/lookup/tab/{}", query_escape(&args.tab));
            let mut query = Vec::new();
            if let Some(browser) = args.browser {
                query.push(format!("browser={}", query_escape(&browser)));
            }
            if let Some(profile) = args.profile {
                query.push(format!("profile={}", query_escape(&profile)));
            }
            if !query.is_empty() {
                path.push('?');
                path.push_str(&query.join("&"));
            }
            path
        }
        LookupTarget::Browser(args) => format!("/lookup/browser/{}", query_escape(&args.browser)),
        LookupTarget::Profile(args) => format!("/lookup/profile/{}", query_escape(&args.profile)),
    };
    print_json(request("GET", &path, None, 30.0)?);
    Ok(())
}

fn run_profile_label_command(args: ProfileLabelCommand) -> Result<()> {
    ensure_server()?;
    match args.action {
        ProfileLabelAction::Set(args) => {
            print_json(request(
                "POST",
                "/profile-label",
                Some(json!({
                    "label": args.label,
                    "profile": args.profile,
                    "browser": args.browser,
                    "switch_tab_id": args.tab,
                })),
                args.timeout,
            )?);
        }
        ProfileLabelAction::Clear(args) => {
            print_json(request(
                "POST",
                "/profile-label",
                Some(json!({
                    "label": null,
                    "profile": args.profile,
                    "browser": args.browser,
                    "switch_tab_id": args.tab,
                })),
                args.timeout,
            )?);
        }
    }
    Ok(())
}

fn parse_match_request(raw: &str) -> Result<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("--match-request 不能为空"));
    }
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|err| anyhow!("--match-request JSON 语法无效: {err}"))?;
        if !value.is_object() {
            return Err(anyhow!("--match-request JSON 必须是对象"));
        }
        let size = serde_json::to_vec(&value)?.len();
        if size > MAX_EXPECT_JSON_BYTES {
            return Err(anyhow!(
                "--match-request 超过最大长度限制（{MAX_EXPECT_JSON_BYTES} 字节）"
            ));
        }
        return Ok(value);
    }
    if raw.len() > MAX_EXPECT_JSON_BYTES {
        return Err(anyhow!(
            "--match-request 超过最大长度限制（{MAX_EXPECT_JSON_BYTES} 字节）"
        ));
    }
    Ok(Value::String(raw.to_owned()))
}

fn parse_expect_json(raw: &str) -> Result<Value> {
    let value: Value =
        serde_json::from_str(raw).map_err(|err| anyhow!("--expect-json 不是合法 JSON: {err}"))?;
    if !value.is_object() {
        return Err(anyhow!("--expect-json 必须是 JSON 对象"));
    }
    let size = serde_json::to_vec(&value)?.len();
    if size > MAX_EXPECT_JSON_BYTES {
        return Err(anyhow!(
            "--expect-json 超过大小限制（最多 {MAX_EXPECT_JSON_BYTES} 字节）"
        ));
    }
    Ok(value)
}

fn run_target_command(
    path: &str,
    monitor_stages: f64,
    args: TargetCommandArgs,
    checks: server::ClickChecks,
    locator: server::locator::Options,
) -> Result<Value> {
    let verify = checks.has_checks();
    let server::ClickChecks {
        wait_response,
        match_request,
        expect_text,
        expect_json,
        wait_url,
        wait_change,
        wait_new_tab,
        deep: _,
    } = checks;
    let path = locate::action_path(path, &args.target, &locator)?;
    // 独立路由让旧 daemon 明确拒绝请求，避免忽略校验后直接点击。
    let path = if verify { "/click/verify" } else { path };
    ensure_server()?;
    request(
        "POST",
        path,
        Some(locate::merge(
            &locator,
            json!({
                "wait_response": wait_response,
                "match_request": match_request,
                "expect_text": expect_text,
                "expect_json": expect_json,
                "wait_url": wait_url,
                "wait_change": wait_change,
                "wait_new_tab": wait_new_tab,
                "target": args.target,
                "switch_tab_id": args.tab,
                "browser": args.browser,
                "profile": args.profile,
                "monitor": args.monitor,
                "wait_js": args.wait_js,
                "wait_timeout": args.wait_timeout,
                "wait_interval": args.wait_interval,
                "timeout": args.timeout,
            }),
        )),
        request_wait_secs(
            args.timeout,
            if args.monitor || verify {
                monitor_stages
            } else {
                1.0
            },
            args.wait_timeout
                * if verify && args.wait_js.is_some() {
                    2.0
                } else {
                    1.0
                },
        ),
    )
}

fn run_fill_command(args: FillCommandArgs) -> Result<Value> {
    let target = args.target.unwrap_or_default();
    let path = locate::action_path("/fill", &target, &args.locator)?;
    ensure_server()?;
    let has_value = args.value.is_some();
    let value = args.value.unwrap_or_default();
    request(
        "POST",
        path,
        Some(locate::merge(
            &args.locator,
            json!({
                "target": target,
                "value": value,
                "has_value": has_value,
                "switch_tab_id": args.tab,
                "browser": args.browser,
                "profile": args.profile,
                "append": args.append,
                "clear": args.clear,
                "monitor": args.monitor,
                "wait_js": args.wait_js,
                "wait_timeout": args.wait_timeout,
                "wait_interval": args.wait_interval,
                "timeout": args.timeout,
            }),
        )),
        request_wait_secs(
            args.timeout,
            if args.monitor {
                TARGET_MONITOR_STAGES
            } else {
                1.0
            },
            args.wait_timeout,
        ),
    )
}

fn run_send_keys_command(args: SendKeysCommandArgs) -> Result<()> {
    ensure_server()?;
    print_json(request(
        "POST",
        "/send-keys",
        Some(json!({
            "keys": args.keys,
            "target": args.target,
            "switch_tab_id": args.tab,
            "browser": args.browser,
            "profile": args.profile,
            "monitor": args.monitor,
            "wait_js": args.wait_js,
            "wait_timeout": args.wait_timeout,
            "wait_interval": args.wait_interval,
            "timeout": args.timeout,
        })),
        request_wait_secs(
            args.timeout,
            if args.monitor {
                TARGET_MONITOR_STAGES
            } else {
                1.0
            },
            args.wait_timeout,
        ),
    )?);
    Ok(())
}

fn run_network_command(args: NetworkCommand) -> Result<()> {
    ensure_server()?;
    match args.action {
        NetworkAction::Start(args) => print_json(request(
            "POST",
            "/network/start",
            Some(
                json!({ "switch_tab_id": args.tab, "browser": args.browser, "profile": args.profile }),
            ),
            args.timeout,
        )?),
        NetworkAction::List(args) => print_json(request(
            "POST",
            "/network/list",
            Some(json!({
                "switch_tab_id": args.tab,
                "browser": args.browser,
                "profile": args.profile,
                "filter": args.filter,
                "limit": args.limit,
            })),
            args.timeout,
        )?),
        NetworkAction::Detail(args) => print_json(request(
            "POST",
            "/network/detail",
            Some(json!({
                "switch_tab_id": args.tab,
                "browser": args.browser,
                "profile": args.profile,
                "request_id": args.request_id,
            })),
            args.timeout,
        )?),
        NetworkAction::Clear(args) => print_json(request(
            "POST",
            "/network/clear",
            Some(
                json!({ "switch_tab_id": args.tab, "browser": args.browser, "profile": args.profile }),
            ),
            args.timeout,
        )?),
        NetworkAction::Stop(args) => print_json(request(
            "POST",
            "/network/stop",
            Some(
                json!({ "switch_tab_id": args.tab, "browser": args.browser, "profile": args.profile }),
            ),
            args.timeout,
        )?),
    }
    Ok(())
}

fn run_console_command(args: ConsoleCommand) -> Result<()> {
    ensure_server()?;
    match args.action {
        ConsoleAction::Start(args) => print_json(request(
            "POST",
            "/console/start",
            Some(
                json!({ "switch_tab_id": args.tab, "browser": args.browser, "profile": args.profile }),
            ),
            args.timeout,
        )?),
        ConsoleAction::List(args) => print_json(request(
            "POST",
            "/console/list",
            Some(json!({
                "switch_tab_id": args.tab,
                "browser": args.browser,
                "profile": args.profile,
                "level": args.level,
                "limit": args.limit,
            })),
            args.timeout,
        )?),
        ConsoleAction::Clear(args) => print_json(request(
            "POST",
            "/console/clear",
            Some(
                json!({ "switch_tab_id": args.tab, "browser": args.browser, "profile": args.profile }),
            ),
            args.timeout,
        )?),
        ConsoleAction::Stop(args) => print_json(request(
            "POST",
            "/console/stop",
            Some(
                json!({ "switch_tab_id": args.tab, "browser": args.browser, "profile": args.profile }),
            ),
            args.timeout,
        )?),
    }
    Ok(())
}

fn run_screenshot_command(args: ScreenshotArgs) -> Result<()> {
    ensure_server()?;
    print_json(request(
        "POST",
        "/screenshot",
        Some(json!({
            "switch_tab_id": args.tab,
            "browser": args.browser,
            "profile": args.profile,
            "target": args.target,
            "selector": args.selector,
            "out": args.out,
            "format": args.format,
            "quality": args.quality,
            "full_page": args.full_page,
            "timeout": args.timeout,
        })),
        args.timeout + 5.0,
    )?);
    Ok(())
}

fn run_save_pdf_command(args: SavePdfArgs) -> Result<()> {
    ensure_server()?;
    print_json(request(
        "POST",
        "/save-pdf",
        Some(json!({
            "switch_tab_id": args.tab,
            "browser": args.browser,
            "profile": args.profile,
            "out": args.out,
            "paper": args.paper,
            "landscape": args.landscape,
            "scale": args.scale,
            "print_background": !args.no_print_background,
            "timeout": args.timeout,
        })),
        args.timeout + 5.0,
    )?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_preflight_reports_no_side_effects() {
        for input in ["[]", "invalid", r#"[{"action":"invalid"}]"#] {
            let failure = parse_batch(input).err().unwrap();
            assert_eq!(failure["completed"], 0);
            assert_eq!(failure["next_action"], "fix_request");
        }
        let failure = parse_batch(
            r##"[{"action":"click","target":"#save"},{"action":"wait","url":"x","js":"true"}]"##,
        )
        .err()
        .unwrap();
        assert_eq!(failure["failed_step"], 2);
        assert_eq!(failure["step_execution"], "not_executed");
        assert_eq!(failure["retryable"], true);
    }

    #[test]
    fn batch_summary_requires_receipt() {
        let args = ["abc", "batch", "--step-summary", "[]"];
        assert!(Cli::try_parse_from(args).is_err());
        let cli = Cli::try_parse_from(args.into_iter().chain(["--request-id", "one"])).unwrap();
        assert!(matches!(
            cli.command,
            CommandKind::Batch(BatchArgs {
                step_summary: true,
                ..
            })
        ));
    }

    #[test]
    fn compact_snapshot_keeps_state_and_escapes_untrusted_labels() {
        let text = compact_snapshot(&json!({"tab_id":"7","title":"测试","scope":"viewport",
            "tree":[{"role":"button","ref":"@e1","name":"查询\n@e2","disabled":true}],
            "pagination":{"next_offset":3}}));
        assert!(text.contains(r#"@e1 button "查询\n@e2" disabled=true"#));
        assert!(text.ends_with("... --offset 3\n"));
        let page = compact_snapshot(
            &json!({"tree":[],"pagination":{"next_offset":20,"total_operable":22}}),
        );
        assert!(page.ends_with("剩余 2 项 ... --offset 20\n"));
    }

    #[test]
    fn wait_and_click_verification_flags() {
        for flag in [
            "--selector",
            "--text",
            "--change",
            "--url",
            "--response",
            "--js",
        ] {
            Cli::try_parse_from(["cli", "wait", flag, "#ready", "--timeout", "2"]).unwrap();
        }
        Cli::try_parse_from([
            "cli",
            "click",
            "#save",
            "--ensure",
            "--wait-response",
            "/save",
            "--expect-text",
            "完成",
        ])
        .unwrap();
        Cli::try_parse_from([
            "cli",
            "click",
            "#save",
            "--wait-response",
            "/save",
            "--expect-json",
            r#"{"ok":true}"#,
            "--wait-url",
            "/done",
            "--wait-change",
            ".list",
            "--wait-new-tab",
        ])
        .unwrap();
        Cli::try_parse_from(["cli", "wait", "--selector", ".item", "--deep", "--timings"]).unwrap();
        Cli::try_parse_from(["cli", "wait", "--change", ".list", "--deep"]).unwrap();
        assert!(Cli::try_parse_from(["cli", "wait", "--url", "/done", "--deep"]).is_err());
        let mut rec = TimingRecorder::new(Instant::now());
        rec.health_check_ms = 0.8;
        rec.daemon_request_ms = 5.4;
        rec.daemon_handle_ms = 4.1;
        rec.bridge_roundtrip_ms = 3.1;
        let report = rec.format_report();
        assert!(report.contains("[timing]"));
        assert!(report.contains("cli_init"));
        assert!(report.contains("health_check"));
        assert!(report.contains("daemon_request"));
        assert!(report.contains("daemon_handle"));
        assert!(report.contains("bridge_roundtrip"));
        assert!(report.contains("total"));
        assert!(parse_expect_json(r#"{"ok":true}"#).unwrap().is_object());
        assert!(parse_expect_json("[]").is_err());
        assert!(parse_expect_json("not json").is_err());
        assert!(parse_expect_json(&format!("{{\"x\":\"{}\"}}", "a".repeat(70 * 1024))).is_err());
        assert!(
            Cli::try_parse_from(["cli", "mouse-click", "#save", "--expect-text", "x"]).is_err()
        );
    }

    #[test]
    fn fast_modes_reject_incompatible_flags() {
        for args in [
            vec!["cli", "snapshot", "--viewport", "--details"],
            vec!["cli", "exec", "--fast", "--monitor"],
            vec!["cli", "exec", "--raw", "return 1"],
            vec!["cli", "exec", "--fast", "--raw", "--compact", "return 1"],
            vec!["cli", "snapshot", "--controls", "--viewport"],
        ] {
            assert!(Cli::try_parse_from(args).is_err());
        }
        Cli::try_parse_from(["cli", "exec", "--fast", "--raw", "return document.title"]).unwrap();
        assert_eq!(format_exec_raw(&json!("QQ邮箱")), "QQ邮箱");
        assert_eq!(format_exec_raw(&json!("第一行\n第二行")), "第一行\n第二行");
        assert_eq!(format_exec_raw(&json!(123)), "123");
        assert_eq!(format_exec_raw(&json!(true)), "true");
        assert_eq!(format_exec_raw(&json!(null)), "null");
        assert_eq!(format_exec_raw(&json!([1, "a"])), r#"[1,"a"]"#);
        assert_eq!(format_exec_raw(&json!({"k":"v"})), r#"{"k":"v"}"#);
    }

    #[test]
    fn client_wait_covers_monitor_stages() {
        // 不开 monitor：只有一段脚本预算。
        assert_eq!(request_wait_secs(60.0, 1.0, 0.0), 65.0);
        // exec --monitor：前快照 + 脚本 + 后快照。
        assert_eq!(request_wait_secs(60.0, EXEC_MONITOR_STAGES, 0.0), 185.0);
        // click / fill / send-keys --monitor，外加 wait-js 的 3 秒。
        assert_eq!(request_wait_secs(30.0, TARGET_MONITOR_STAGES, 3.0), 158.0);
        // mouse-click --monitor：再多 3 次鼠标事件。
        assert_eq!(
            request_wait_secs(30.0, MOUSE_CLICK_MONITOR_STAGES, 3.0),
            248.0
        );
    }
}
