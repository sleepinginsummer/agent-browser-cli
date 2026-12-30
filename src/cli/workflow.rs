use super::*;
use crate::protocol::{make_session_key, TabInfo};
use anyhow::{bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

mod manual;
pub(super) mod scan;
mod templates;
#[cfg(test)]
mod tests;
pub(super) use scan::{scan, search, SearchArgs};
pub(super) use templates::{report, RecordAction, WorkflowAction};

#[derive(Debug, Subcommand)]
pub(super) enum TaskAction {
    Create {
        name: Option<String>,
    },
    Tabs {
        name: Option<String>,
    },
    Finish {
        name: Option<String>,
        /// 只关闭此任务创建且仍在线的页面，默认保留
        #[arg(long)]
        close: bool,
    },
}

fn valid_name(s: &str) -> bool {
    (1..=80).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

// Lock a stable sibling, since each successful commit replaces the data file.
struct Store {
    path: PathBuf,
    _lock: fs::File,
}
impl Store {
    fn open(kind: &str, name: &str) -> Result<Self> {
        ensure!(valid_name(name), "名称限 1–80 位字母、数字、下划线或短横线");
        let dir = config::user_config_dir()?.join(kind);
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{name}.json"));
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.lock_exclusive()?;
        Ok(Self { path, _lock: lock })
    }
    fn read<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        let data =
            fs::read(&self.path).with_context(|| format!("无法读取 {}", self.path.display()))?;
        Ok(serde_json::from_slice(&data)?)
    }
    fn save(&self, data: &impl Serialize) -> Result<()> {
        let temp = self.path.with_extension(Uuid::new_v4().to_string());
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        let result = (|| -> Result<()> {
            serde_json::to_writer_pretty(&mut file, data)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, &self.path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    keys: BTreeSet<String>,
    recording: Option<templates::Recording>,
}
pub(super) struct Task {
    store: Store,
    state: State,
    before: Vec<TabInfo>,
}

fn live(browser: Option<&str>, profile: Option<&str>) -> Result<Vec<TabInfo>> {
    let mut query = vec![];
    for (field, value) in [("browser", browser), ("profile", profile)] {
        if let Some(value) = value {
            query.push(format!("{field}={}", query_escape(value)));
        }
    }
    let mut path = "/tabs".to_owned();
    if !query.is_empty() {
        path.push('?');
        path.push_str(&query.join("&"));
    }
    let mut response = request("GET", &path, None, 30.)?;
    ensure!(
        response["ok"] == true,
        "无法列出标签页: {}",
        response["error"]
    );
    let mut rows: Vec<TabInfo> =
        serde_json::from_value(response["result"]["metadata"]["tabs"].take())?;
    rows.sort_by(|a, b| a.session_key.cmp(&b.session_key));
    Ok(rows)
}
fn verified(t: &TabInfo) -> bool {
    [&t.browser_id, &t.profile_id, &t.tab_id]
        .iter()
        .all(|s| !s.is_empty() && !s.contains(':'))
        && t.session_key == make_session_key(&t.browser_id, &t.profile_id, &t.tab_id)
}
fn candidates(
    task: Option<&Task>,
    browser: Option<&str>,
    profile: Option<&str>,
) -> Result<Vec<TabInfo>> {
    ensure_server()?;
    let mut rows = live(browser, profile)?;
    rows.retain(|t| verified(t) && task.is_none_or(|s| s.state.keys.contains(&t.session_key)));
    Ok(rows)
}
fn resolve(rows: &[TabInfo], id: Option<&str>) -> Result<String> {
    let mut found = rows
        .iter()
        .filter(|t| id.is_none_or(|id| t.tab_id == id || t.session_key == id));
    let t = found.next().context("没有匹配的在线标签页或不属于该任务")?;
    ensure!(
        found.next().is_none(),
        "存在多个匹配页面，请用 --tab 指定完整 session_key"
    );
    Ok(t.session_key.clone())
}

pub(super) fn tabs(args: TabsArgs, task: Option<&Task>) -> Result<()> {
    let rows = candidates(task, args.browser.as_deref(), args.profile.as_deref())?;
    print_json(
        json!({"ok":true,"result":{"status":"success","metadata":{"tabs_count":rows.len(),"tabs":rows}}}),
    );
    Ok(())
}
fn task_command(action: TaskAction, global: Option<String>) -> Result<()> {
    let (name, finish) = match action {
        TaskAction::Create { name } => {
            ensure!(global.is_none(), "创建任务请使用 task create [NAME]");
            let name = name.unwrap_or_else(|| Uuid::new_v4().to_string());
            let store = Store::open("tasks", &name)?;
            ensure!(!store.path.try_exists()?, "任务已存在");
            store.save(&State::default())?;
            print_json(json!({"ok":true,"task":name}));
            return Ok(());
        }
        TaskAction::Tabs { name } => (name, None),
        TaskAction::Finish { name, close } => (name, Some(close)),
    };
    ensure!(name.is_none() || global.is_none(), "只指定一次任务名称");
    let mut task = Task::load(&name.or(global).context("请指定任务名称")?)?;
    let Some(close) = finish else {
        return tabs(
            TabsArgs {
                browser: None,
                profile: None,
            },
            Some(&task),
        );
    };
    ensure!(
        task.state.recording.is_none(),
        "请先 record stop 或 record cancel"
    );
    let mut closed = vec![];
    if close && !task.state.keys.is_empty() {
        for row in candidates(Some(&task), None, None)? {
            let key = row.session_key;
            let mut response = request("POST", "/close", Some(json!({"tab_id":key})), 30.)?;
            ensure!(response["ok"] == true, "关闭 {key} 失败，任务已保留");
            task.closed(&key, &mut response)?;
            closed.push(key);
        }
    }
    fs::remove_file(&task.store.path)?;
    print_json(json!({"ok":true,"closed":closed,"not_closed":task.state.keys}));
    Ok(())
}
impl Task {
    fn load(name: &str) -> Result<Self> {
        let store = Store::open("tasks", name)?;
        let state = store.read()?;
        Ok(Self {
            store,
            state,
            before: vec![],
        })
    }
    fn pin(
        &self,
        tab: &mut Option<String>,
        browser: &Option<String>,
        profile: &Option<String>,
    ) -> Result<()> {
        let rows = candidates(Some(self), browser.as_deref(), profile.as_deref())?;
        *tab = Some(resolve(&rows, tab.as_deref())?);
        Ok(())
    }
    fn restrict(&mut self, cmd: &mut CommandKind) -> Result<()> {
        use CommandKind::*;
        macro_rules! pin {
            ($a:expr) => {
                self.pin(&mut $a.tab, &$a.browser, &$a.profile)
            };
        }
        match cmd {
            Tabs(_) | Scan(_) | SearchTabs(_) => Ok(()),
            Open(a) => {
                if a.tab.is_some() {
                    pin!(a)?;
                }
                ensure_server()?;
                self.before = live(None, None)?;
                Ok(())
            }
            Close(a) => {
                let mut id = Some(a.tab.clone());
                self.pin(&mut id, &a.browser, &a.profile)?;
                a.tab = id.unwrap();
                Ok(())
            }
            Find(a) => pin!(a),
            Tabtree(a) => pin!(a),
            Lookup(LookupCommand {
                target: LookupTarget::Tab(a),
            }) => {
                let rows = candidates(Some(self), a.browser.as_deref(), a.profile.as_deref())?;
                a.tab = resolve(&rows, Some(&a.tab))?;
                Ok(())
            }
            Click(a) => pin!(a.target_args),
            MouseClick(a) => pin!(a),
            Fill(a) => pin!(a),
            SendKeys(a) => pin!(a),
            Wait(a) => pin!(a),
            Snapshot(a) => pin!(a),
            Frames(a) => pin!(a),
            Exec(a) => pin!(a),
            Batch(a) => pin!(a),
            Screenshot(a) => pin!(a),
            SavePdf(a) => pin!(a),
            Network(a) => match &mut a.action {
                NetworkAction::Start(a) | NetworkAction::Clear(a) | NetworkAction::Stop(a) => {
                    pin!(a)
                }
                NetworkAction::List(a) => pin!(a),
                NetworkAction::Detail(a) => pin!(a),
            },
            Console(a) => match &mut a.action {
                ConsoleAction::Start(a) | ConsoleAction::Clear(a) | ConsoleAction::Stop(a) => {
                    pin!(a)
                }
                ConsoleAction::List(a) => pin!(a),
            },
            _ => bail!("此命令不支持 --task"),
        }
    }
    pub(super) fn opened(&mut self, response: &mut Value) -> Result<()> {
        if response["ok"] != true {
            return Ok(());
        }
        let result = &mut response["result"];
        let key = new_key(&self.before, result)?;
        // A late or unobservable registration is never a reason to claim a different tab.
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if live(None, None)?
                .iter()
                .any(|t| verified(t) && t.session_key == key)
            {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "新页 {key} 尚未上线，未登记或关闭"
            );
            sleep(Duration::from_millis(100));
        }
        self.state.keys.insert(key);
        self.store.save(&self.state)?;
        if let Some(obj) = result.as_object_mut() {
            obj.remove("metadata");
        }
        Ok(())
    }
    pub(super) fn closed(&mut self, key: &str, response: &mut Value) -> Result<()> {
        strip_new_tabs(response);
        if response["ok"] == true {
            ensure!(
                response["result"]["session_key"] == key,
                "关闭响应与任务页面不一致"
            );
            self.state.keys.remove(key);
            self.store.save(&self.state)?;
        }
        Ok(())
    }
}
fn new_key(before: &[TabInfo], result: &Value) -> Result<String> {
    let key = result["opened_session_key"]
        .as_str()
        .context("新页缺少 session_key，未登记")?;
    let id = result["opened_tab_id"]
        .as_str()
        .context("新页缺少 tab_id")?;
    let executor = before
        .iter()
        .find(|t| verified(t) && result["metadata"]["executor"]["session_key"] == t.session_key)
        .context("无法确认执行页，未登记")?;
    ensure!(
        id.parse::<i64>()
            .is_ok_and(|n| n > 0 && n.to_string() == id)
            && key == make_session_key(&executor.browser_id, &executor.profile_id, id)
            && !before.iter().any(|t| t.session_key == key),
        "无法确认新页归属，未登记"
    );
    Ok(key.to_string())
}
pub(super) fn check_script(script: &str) -> Result<()> {
    ensure!(
        !script.trim_start().starts_with(['{', '[']),
        "任务内 exec 不允许扩展指令或以 {{、[ 开头的脚本，请使用 return"
    );
    Ok(())
}
pub(super) fn strip_new_tabs(response: &mut Value) {
    if let Some(obj) = response["result"].as_object_mut() {
        obj.remove("newTabs");
    }
}

pub(super) fn prepare(cli: Cli) -> Result<Option<(CommandKind, Option<Task>)>> {
    if let CommandKind::Task(action) = cli.command {
        task_command(action, cli.task)?;
        return Ok(None);
    }
    let mut task = cli.task.as_deref().map(Task::load).transpose()?;
    let mut command = match cli.command {
        CommandKind::Workflow(action) => match templates::workflow(action, task.is_some())? {
            Some(args) => CommandKind::Batch(args),
            None => return Ok(None),
        },
        CommandKind::Record(action) => {
            templates::record(action, task.context("录制需要 --task")?)?;
            return Ok(None);
        }
        other => other,
    };
    if let Some(scope) = &mut task {
        scope.restrict(&mut command)?;
    }
    Ok(Some((command, task)))
}
