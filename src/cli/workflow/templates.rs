use super::*;
use server::BatchStep;
use std::collections::BTreeMap;

#[derive(Debug, Subcommand)]
pub(in crate::cli) enum WorkflowAction {
    /// 从参数或标准输入保存 batch JSON 模板
    Save {
        name: String,
        steps: Option<String>,
        #[arg(long)]
        force: bool,
    },
    /// 用 --param NAME=VALUE 或 --params -（stdin JSON 对象）运行
    Run {
        name: String,
        #[arg(long = "param")]
        params: Vec<String>,
        #[arg(long = "params")]
        object: Option<String>,
        #[arg(long)]
        tab: Option<String>,
        #[arg(long)]
        browser: Option<String>,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long, default_value_t = 30.)]
        timeout: f64,
        #[arg(long)]
        compact: bool,
        /// 传给 batch 回执，重复请求不重放
        #[arg(long)]
        request_id: Option<String>,
    },
}
#[derive(Debug, Subcommand)]
pub(in crate::cli) enum RecordAction {
    /// 仅开始录制指定任务的一个页面
    Start {
        name: String,
        #[arg(long)]
        tab: Option<String>,
        /// 录制浏览器中的人工 click/change 操作（默认录制 CLI 操作）
        #[arg(long)]
        manual: bool,
        /// 人工录制自动限时秒数，默认 600
        #[arg(long)]
        timeout: Option<f64>,
    },
    Status,
    Stop,
    Cancel,
}

type Params = BTreeMap<String, String>;
fn bind(steps: &mut [Value], params: Option<&Params>) -> Result<BTreeSet<String>> {
    ensure!(!steps.is_empty(), "工作流至少需要一步");
    let mut used = BTreeSet::new();
    for step in steps {
        for (field, val) in step.as_object_mut().context("步骤必须为 JSON 对象")? {
            let Some(mut rest) = val.as_str() else {
                continue;
            };
            let mut out = String::new();
            while let Some((prefix, tail)) = rest.split_once("{{") {
                ensure!(
                    !matches!(field.as_str(), "action" | "js") && !prefix.contains("}}"),
                    "非法占位符或字段"
                );
                let (key, suffix) = tail.split_once("}}").context("缺少占位符结束符")?;
                ensure!(valid_name(key), "非法参数名");
                used.insert(key.to_owned());
                if let Some(params) = params {
                    out.push_str(prefix);
                    out.push_str(params.get(key).with_context(|| format!("缺少参数 {key}"))?);
                }
                rest = suffix;
            }
            ensure!(!rest.contains("}}"), "非法占位符");
            if params.is_some() {
                out.push_str(rest);
                *val = Value::String(out);
            }
        }
    }
    if let Some(params) = params {
        ensure!(used.len() == params.len(), "存在未使用的参数");
    }
    Ok(used)
}
fn save(name: &str, mut steps: Vec<Value>, force: bool) -> Result<Value> {
    let params = bind(&mut steps, None)?;
    for step in &steps {
        let _: BatchStep = serde_json::from_value(step.clone()).context("无效 batch 模板")?;
    }
    let store = Store::open("workflows", name)?;
    ensure!(force || !store.path.try_exists()?, "工作流已存在");
    store.save(&steps)?;
    Ok(json!({"ok":true,"workflow":name,"steps":steps.len(),"params":params}))
}

pub(super) fn workflow(action: WorkflowAction, scoped: bool) -> Result<Option<BatchArgs>> {
    match action {
        WorkflowAction::Save { name, steps, force } => {
            ensure!(!scoped, "workflow save 不接受 --task");
            let data = match steps {
                Some(data) => data,
                None => io::read_to_string(io::stdin())?,
            };
            print_json(save(&name, serde_json::from_str(&data)?, force)?);
            Ok(None)
        }
        WorkflowAction::Run {
            name,
            params,
            object,
            tab,
            browser,
            profile,
            timeout,
            compact,
            request_id,
        } => {
            let mut steps: Vec<Value> = Store::open("workflows", &name)?.read()?;
            let mut values: Params = match object {
                Some(data) if data == "-" => serde_json::from_reader(io::stdin())?,
                Some(data) => serde_json::from_str(&data)?,
                None => Params::new(),
            };
            for param in params {
                let (key, value) = param.split_once('=').context("请使用 --param NAME=VALUE")?;
                ensure!(
                    values.insert(key.to_string(), value.to_string()).is_none(),
                    "重复参数"
                );
            }
            bind(&mut steps, Some(&values))?;
            Ok(Some(BatchArgs {
                request_id,
                step_summary: false,
                steps: Some(serde_json::to_string(&steps)?),
                tab,
                browser,
                profile,
                timeout,
                compact,
            }))
        }
    }
}

// Deliberately incapable of holding selectors, values, keys, page data or HTTP payloads.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Action {
    Click,
    Fill,
    Text,
    Select,
    Hover,
}
#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Recording {
    name: String,
    session_key: String,
    actions: Vec<Action>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manual: Option<manual::Session>,
}
impl Recording {
    fn template(&self) -> Vec<Value> {
        self.actions
            .iter()
            .enumerate()
            .map(|(i, action)| {
                let n = i + 1;
                let mut step = json!({"action":action,"target":format!("{{{{target_{n}}}}}")});
                if matches!(action, Action::Fill | Action::Select) {
                    step["value"] = json!(format!("{{{{value_{n}}}}}"));
                }
                step
            })
            .collect()
    }

    fn template_for_manual(actions: &[manual::RecordedAction]) -> Vec<Value> {
        actions
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let n = i + 1;
                let mut step = json!({"action": entry.action, "target": entry.target});
                if matches!(entry.action, Action::Fill | Action::Select) {
                    step["value"] = json!(format!("{{{{value_{n}}}}}"));
                }
                step
            })
            .collect()
    }
}
impl Task {
    fn append(
        &mut self,
        response: &Value,
        actions: impl IntoIterator<Item = Action>,
    ) -> Result<()> {
        if let Some(rec) = &mut self.state.recording {
            if rec.manual.is_none()
                && response["ok"] == true
                && response["result"]["session_key"] == rec.session_key
            {
                rec.actions.extend(actions);
                self.store.save(&self.state)?;
            }
        }
        Ok(())
    }
    pub(in crate::cli) fn record_batch(
        &mut self,
        response: &Value,
        steps: &[BatchStep],
    ) -> Result<()> {
        if self
            .state
            .recording
            .as_ref()
            .is_none_or(|rec| rec.manual.is_some())
        {
            return Ok(());
        }
        let actions: Option<Vec<_>> = steps
            .iter()
            .map(|s| match s {
                BatchStep::Click { .. } => Some(Action::Click),
                BatchStep::Fill { .. } => Some(Action::Fill),
                BatchStep::Text { .. } => Some(Action::Text),
                BatchStep::Select { .. } => Some(Action::Select),
                BatchStep::Hover { .. } => Some(Action::Hover),
                _ => None,
            })
            .collect();
        if let Some(actions) = actions {
            self.append(response, actions)?;
        }
        Ok(())
    }
}
pub(in crate::cli) fn report(
    task: Option<&mut Task>,
    response: Value,
    action: &str,
    compact: bool,
) -> Result<()> {
    if let Some(task) = task {
        task.append(
            &response,
            [match action {
                "click" => Action::Click,
                "fill" => Action::Fill,
                _ => bail!("未知录制操作"),
            }],
        )?;
    }
    if compact && response["ok"] == true {
        // 录制使用原始返回值。仅精简终端输出，不丢失等待结果、新标签或监控信息。
        let mut result = response["result"].clone();
        if let Some(fields) = result.as_object_mut() {
            for key in ["session_key", "status", "tab_id"] {
                fields.remove(key);
            }
        }
        println!("{}", json!({"ok":true,"result":result}));
    } else {
        print_json(response);
    }
    Ok(())
}
pub(super) fn record(action: RecordAction, mut task: Task) -> Result<()> {
    match action {
        RecordAction::Start {
            name,
            mut tab,
            manual,
            timeout,
        } => {
            ensure!(task.state.recording.is_none(), "正在录制");
            ensure!(
                !Store::open("workflows", &name)?.path.try_exists()?,
                "工作流已存在"
            );
            let timeout_secs = if manual {
                Some(manual::timeout_seconds(timeout)?)
            } else {
                ensure!(timeout.is_none(), "--timeout 仅用于 record start --manual");
                None
            };
            task.pin(&mut tab, &None, &None)?;
            let session_key = tab.unwrap();
            let manual_session = match timeout_secs {
                Some(secs) => Some(manual::start(&session_key, secs)?),
                None => None,
            };
            let expires_at = manual_session
                .as_ref()
                .map(|session| session.expires_at_ms / 1000);
            task.state.recording = Some(Recording {
                name,
                session_key,
                actions: vec![],
                manual: manual_session,
            });
            if let Err(error) = task.store.save(&task.state) {
                if let Some(rec) = task.state.recording.as_ref() {
                    if let Some(session) = &rec.manual {
                        let _ = manual::take(&rec.session_key, session, "start-save-failed");
                    }
                }
                task.state.recording = None;
                return Err(error);
            }
            let result = match timeout_secs {
                Some(secs) => json!({
                    "ok": true,
                    "recording": true,
                    "mode": "manual",
                    "timeout": secs,
                    "expires_at": expires_at,
                }),
                None => json!({"ok": true, "recording": true}),
            };
            print_json(result);
            Ok(())
        }
        RecordAction::Status => {
            let manual_recording = task.state.recording.as_ref().and_then(|rec| {
                rec.manual
                    .clone()
                    .map(|session| (rec.session_key.clone(), session))
            });
            if let Some((session_key, session)) = manual_recording {
                match manual::inspect(&session_key, &session) {
                    Ok(manual::Inspect::Missing) => {
                        task.state.recording = None;
                        task.store.save(&task.state)?;
                        bail!("人工录制失败：页面已导航或无法定位录制上下文，监听已失效");
                    }
                    Ok(manual::Inspect::Snapshot(snapshot)) => {
                        if snapshot.expired || manual::now_ms()? >= session.expires_at_ms {
                            let _ = manual::take(&session_key, &session, "timeout");
                            task.state.recording = None;
                            task.store.save(&task.state)?;
                            bail!("人工录制已超时，监听已解除");
                        }
                        if let Some(error) = snapshot.error {
                            let _ = manual::take(&session_key, &session, "locate-error");
                            task.state.recording = None;
                            task.store.save(&task.state)?;
                            bail!("人工录制失败：{error}");
                        }
                        print_json(json!({
                            "ok": true,
                            "recording": true,
                            "mode": "manual",
                            "steps": snapshot.actions.len(),
                            "expires_at": session.expires_at_ms / 1000,
                        }));
                        return Ok(());
                    }
                    Err(error) => {
                        return Err(error.context(
                            "人工录制无法读取页面状态，页面可能已导航或无法定位隔离世界",
                        ));
                    }
                }
            }
            let rec = task.state.recording.as_ref();
            print_json(
                json!({"ok":true,"recording":rec.is_some(),"steps":rec.map(|r|r.actions.len())}),
            );
            Ok(())
        }
        RecordAction::Cancel => {
            let manual_recording = task.state.recording.as_ref().and_then(|rec| {
                rec.manual
                    .clone()
                    .map(|session| (rec.session_key.clone(), session))
            });
            if let Some((session_key, session)) = manual_recording {
                match manual::take(&session_key, &session, "cancel") {
                    Ok(manual::Take::Snapshot(snapshot)) => {
                        task.state.recording = None;
                        task.store.save(&task.state)?;
                        if let Some(error) = snapshot.error {
                            bail!("人工录制失败：{error}，监听已解除，录制已取消");
                        }
                        print_json(json!({"ok":true,"recording":false}));
                        Ok(())
                    }
                    Ok(manual::Take::Missing) => {
                        // 文档已经替换，旧监听随之消失；清掉本地状态避免任务被卡住。
                        task.state.recording = None;
                        task.store.save(&task.state)?;
                        bail!("页面已导航或无法定位人工录制上下文，原监听已失效，录制已取消");
                    }
                    Err(error) => {
                        // 不能确认监听已解除时保留录制状态，允许用户再次取消。
                        Err(error.context("无法解除人工录制监听，录制状态已保留"))
                    }
                }
            } else {
                task.state.recording = None;
                task.store.save(&task.state)?;
                print_json(json!({"ok":true,"recording":false}));
                Ok(())
            }
        }
        RecordAction::Stop => {
            let manual_recording = task.state.recording.as_ref().and_then(|rec| {
                rec.manual
                    .clone()
                    .map(|session| (rec.name.clone(), rec.session_key.clone(), session))
            });
            if let Some((name, session_key, session)) = manual_recording {
                match manual::take(&session_key, &session, "stop") {
                    Ok(manual::Take::Missing) => {
                        task.state.recording = None;
                        task.store.save(&task.state)?;
                        bail!("页面已导航或无法定位人工录制上下文，监听已失效，未生成工作流");
                    }
                    Ok(manual::Take::Snapshot(snapshot)) => {
                        // 监听已解除后再清理任务状态，避免导出失败留下仍在录制的假象。
                        task.state.recording = None;
                        task.store.save(&task.state)?;
                        if snapshot.expired || manual::now_ms()? >= session.expires_at_ms {
                            bail!("人工录制已超时，监听已解除，未生成工作流");
                        }
                        if let Some(error) = snapshot.error {
                            bail!("人工录制失败：{error}，监听已解除，未生成工作流");
                        }
                        let result = if snapshot.actions.is_empty() {
                            json!({"ok":true,"recording":false,"steps":0})
                        } else {
                            save(
                                &name,
                                Recording::template_for_manual(&snapshot.actions),
                                false,
                            )
                            .context("人工录制已停止，监听已解除，工作流未保存")?
                        };
                        print_json(result);
                        Ok(())
                    }
                    Err(error) => {
                        Err(error
                            .context("无法解除人工录制监听，录制状态已保留，可重试 record cancel"))
                    }
                }
            } else {
                let rec = task.state.recording.take().context("未开启录制")?;
                // Stop before exporting so a conflicting workflow name cannot leave recording on.
                task.store.save(&task.state)?;
                let result = if rec.actions.is_empty() {
                    json!({"ok":true,"recording":false,"steps":0})
                } else {
                    save(&rec.name, rec.template(), false).context("录制已停止，工作流未保存")?
                };
                print_json(result);
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_pass_typed_substitution() {
        let mut steps = [json!({"action":"fill","target":"#{{id}}","value":"{{v}}"})];
        let value = "\"},{\"action\":\"click\"}{{id}}";
        let p = Params::from([("id".into(), "x".into()), ("v".into(), value.into())]);
        assert!(bind(&mut steps.clone(), Some(&Params::new())).is_err());
        bind(&mut steps, Some(&p)).unwrap();
        assert_eq!(steps[0]["value"], value);
        assert_eq!(steps[0]["target"], "#x");
        assert!(bind(&mut [json!({"action":"{{v}}"})], None).is_err());
        assert!(bind(&mut [json!({"action":"wait","js":"{{v}}"})], None).is_err());
    }
    #[test]
    fn only_record_confirmed_actions_on_the_selected_session() -> Result<()> {
        let base = env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&base)?;
        let mut task = Task {
            store: Store {
                path: base.join("task.json"),
                _lock: fs::File::create(base.join("lock"))?,
            },
            state: State::default(),
            before: vec![],
        };
        let steps = serde_json::from_value::<Vec<BatchStep>>(json!([
            {"action":"fill","target":"[data-secret]","value":"secret-input"},
            {"action":"click","target":"#secret-button"}
        ]))?;
        let response = json!({"ok":true,"result":{"session_key":"b:p:1","last":"secret-result"}});
        task.record_batch(&response, &steps)?;
        assert!(!task.store.path.exists());
        task.state.recording = Some(Recording {
            name: "demo".into(),
            session_key: "b:p:1".into(),
            actions: vec![],
            manual: None,
        });
        task.record_batch(
            &json!({"ok":false,"result":{"session_key":"b:p:1"}}),
            &steps,
        )?;
        task.record_batch(&json!({"ok":true,"result":{"session_key":"x:p:1"}}), &steps)?;
        assert!(!task.store.path.exists());
        task.record_batch(&response, &steps)?;
        let saved: State = task.store.read()?;
        assert_eq!(saved.recording.unwrap().actions.len(), 2);
        assert!(!fs::read_to_string(&task.store.path)?.contains("secret"));
        drop(task);
        fs::remove_dir_all(base)?;
        Ok(())
    }
    #[test]
    fn template_has_only_placeholders() {
        let rec = Recording {
            name: "demo".into(),
            session_key: "b:p:1".into(),
            actions: vec![Action::Fill, Action::Click],
            manual: None,
        };
        assert_eq!(
            json!(rec.template()),
            json!([{"action":"fill","target":"{{target_1}}","value":"{{value_1}}"},{"action":"click","target":"{{target_2}}"}])
        );
    }
    #[test]
    fn manual_template_keeps_safe_paths_and_parameterizes_inputs() {
        let actions = [
            manual::RecordedAction {
                action: Action::Click,
                target: "html:nth-of-type(1) > body:nth-of-type(1) > button:nth-of-type(1)".into(),
            },
            manual::RecordedAction {
                action: Action::Fill,
                target: "html:nth-of-type(1) > body:nth-of-type(1) > input:nth-of-type(1)".into(),
            },
            manual::RecordedAction {
                action: Action::Select,
                target: "html:nth-of-type(1) > body:nth-of-type(1) > select:nth-of-type(1)".into(),
            },
        ];
        let template = Recording::template_for_manual(&actions);
        assert_eq!(
            json!(template),
            json!([
                {"action":"click","target":"html:nth-of-type(1) > body:nth-of-type(1) > button:nth-of-type(1)"},
                {"action":"fill","target":"html:nth-of-type(1) > body:nth-of-type(1) > input:nth-of-type(1)","value":"{{value_2}}"},
                {"action":"select","target":"html:nth-of-type(1) > body:nth-of-type(1) > select:nth-of-type(1)","value":"{{value_3}}"}
            ])
        );
        let mut rendered = template.clone();
        let params = Params::from([
            ("value_2".into(), "orange".into()),
            ("value_3".into(), "B".into()),
        ]);
        bind(&mut rendered, Some(&params)).unwrap();
        for step in &rendered {
            let _: BatchStep = serde_json::from_value(step.clone()).unwrap();
        }
        assert!(!serde_json::to_string(&template).unwrap().contains("orange"));
    }
}
