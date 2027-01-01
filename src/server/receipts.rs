//! 同一个 daemon 内的短时批处理回执。只缓存请求指纹和返回值，不持久化用户输入。
use super::*;
use std::hash::{BuildHasher, RandomState};

#[derive(Default)]
pub(super) struct Registry {
    hash: RandomState,
    entries: HashMap<(String, String), Entry>,
}
struct Entry {
    fingerprint: u64,
    progress: tokio::sync::watch::Receiver<Progress>,
    total_steps: usize,
    outcome: Option<(Instant, Value)>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Progress {
    pub(super) completed: usize,
    pub(super) current_step: Option<usize>,
}

impl Entry {
    fn snapshot(&self, id: &str, status: &str) -> Value {
        let progress = *self.progress.borrow();
        json!({
            "ok":false, "status":status, "request_id":id,
            "completed":progress.completed, "current_step":progress.current_step,
            "total_steps":self.total_steps, "retryable":false,
            "next_action":if status == "running" { "poll_result" } else { "verify_state" }
        })
    }
}

#[derive(Deserialize)]
pub(super) struct Ticket {
    request_id: String,
    task: Option<String>,
    #[serde(default)]
    step_summary: bool,
}

impl Ticket {
    fn key(&self) -> Result<(String, String)> {
        let task = self.task.as_deref().unwrap_or_default();
        if self.request_id.trim().is_empty() || self.request_id.len() > 128 || task.len() > 80 {
            return Err(anyhow!("请求 ID 不能为空且最多 128 字节"));
        }
        Ok((task.to_owned(), self.request_id.clone()))
    }
}

fn failure(message: impl ToString) -> Value {
    json!({"ok":false,"error":message.to_string(),"retryable":false,"next_action":"fix_request"})
}

impl Registry {
    fn prune(&mut self) {
        self.entries.retain(|_, entry| {
            entry
                .outcome
                .as_ref()
                .is_none_or(|(time, _)| time.elapsed() < Duration::from_secs(600))
        });
    }

    fn lookup(&mut self, key: &(String, String), fingerprint: Option<u64>) -> Option<Value> {
        self.prune();
        let entry = self.entries.get(key)?;
        if fingerprint.is_some_and(|hash| hash != entry.fingerprint) {
            return Some(failure("同一请求 ID 的参数不一致，未执行"));
        }
        let mut result = match &entry.outcome {
            Some((_, v)) => v.clone(),
            None => entry.snapshot(&key.1, "running"),
        };
        result["replayed"] = json!(true);
        // 兼容原有 replayed 字段，明确本次查询或重试没有重新执行动作。
        result["reexecuted"] = json!(false);
        Some(result)
    }
}

pub(super) async fn query(
    State(state): State<AppState>,
    Json(ticket): Json<Ticket>,
) -> Json<Value> {
    touch(&state).await;
    let key = match ticket.key() {
        Ok(k) => k,
        Err(e) => return Json(failure(e)),
    };
    let mut store = state.receipts.lock().await;
    Json(store.lookup(&key, None).unwrap_or_else(|| unknown(&key.1)))
}

fn unknown(id: &str) -> Value {
    json!({"ok":false,"status":"unknown","request_id":id,"retryable":false,"next_action":"verify_state"})
}

pub(super) async fn submit(State(state): State<AppState>, Json(input): Json<Value>) -> Json<Value> {
    touch(&state).await;
    let ticket: Ticket = match serde_json::from_value(input.clone()) {
        Ok(t) => t,
        Err(e) => return Json(failure(e)),
    };
    let key = match ticket.key() {
        Ok(k) => k,
        Err(e) => return Json(failure(e)),
    };
    let req: BatchRequest = match serde_json::from_value(input.clone()) {
        Ok(r) => r,
        Err(e) => return Json(failure(e)),
    };
    // 只规范化指纹输入，是否生成摘要仍由首次提交的 Ticket 决定。
    let mut input = input;
    if let Some(fields) = input.as_object_mut() {
        if !ticket.step_summary {
            fields.remove("step_summary");
        }
    }
    let (tx, progress) = tokio::sync::watch::channel(Progress::default());
    {
        let mut store = state.receipts.lock().await;
        let fingerprint = store.hash.hash_one(&input);
        if let Some(previous) = store.lookup(&key, Some(fingerprint)) {
            return Json(previous);
        }
        // 不能提前淘汰尚在有效期的条目，否则用户超时重试可能重复操作。
        if store.entries.len() >= 128 {
            return Json(json!({"ok":false,"error":"回执已满，未执行，请稍后再试",
                "retryable":true,"next_action":"retry_later","step_execution":"not_executed"}));
        }
        store.entries.insert(
            key.clone(),
            Entry {
                fingerprint,
                progress,
                total_steps: req.steps.len(),
                outcome: None,
            },
        );
    }
    // 只保留已通过 BatchStep 反序列化的动作名，不把参数或页面内容复制到摘要。
    let actions = ticket.step_summary.then(|| {
        req.steps
            .iter()
            .enumerate()
            .map(|(i, _)| input["steps"][i]["action"].clone())
            .collect::<Vec<_>>()
    });
    // 由独立任务等待执行结果并写回，HTTP 断开后仍能处理执行任务的 panic。
    let worker = tokio::spawn(run_batch(state.clone(), req, Some(tx)));
    let id = key.1.clone();
    let job = tokio::spawn(finish(state, key, worker, actions));
    Json(job.await.unwrap_or_else(|_| unknown(&id)))
}

fn step_summary(actions: Vec<Value>, outcome: &Value) -> Value {
    let completed = outcome["completed"]
        .as_u64()
        .or_else(|| outcome["result"]["completed"].as_u64())
        .unwrap_or_default();
    Value::Array(
        actions
            .into_iter()
            .enumerate()
            .map(|(index, action)| {
                let step = index + 1;
                let status = if step as u64 <= completed {
                    "completed"
                } else if outcome["current_step"] == step {
                    "unknown"
                } else if outcome["failed_step"] == step
                    && outcome["step_execution"] != "not_executed"
                {
                    "failed"
                } else {
                    "not_executed"
                };
                json!({"step":step,"action":action,"status":status})
            })
            .collect(),
    )
}

const MAX_RECEIPT_BYTES: usize = 256 * 1024;

fn saved_receipt(outcome: &Value) -> Value {
    if outcome.to_string().len() <= MAX_RECEIPT_BYTES {
        return outcome.clone();
    }

    // 仅缓存服务端生成的状态字段，舍弃页面内容和可能很长的错误详情。
    let mut saved = json!({"result_truncated":true});
    for field in [
        "ok",
        "status",
        "request_id",
        "completed",
        "failed_step",
        "step_execution",
        "executed",
        "error_code",
        "next_action",
        "matched",
        "retryable",
        "current_step",
        "total_steps",
    ] {
        if let Some(value) = outcome.get(field) {
            saved[field] = value.clone();
        }
    }
    if let Some(completed) = outcome["result"].get("completed") {
        saved["result"] = json!({"completed":completed});
    }
    if let Some(summary) = outcome.get("step_summary") {
        // 连同字段名和分隔符一起计入上限，超限时不复制摘要。
        let overhead = saved.to_string().len() + r#","step_summary":"#.len();
        if overhead + summary.to_string().len() <= MAX_RECEIPT_BYTES {
            saved["step_summary"] = summary.clone();
        }
    }
    saved
}

async fn finish(
    state: AppState,
    key: (String, String),
    worker: tokio::task::JoinHandle<Value>,
    actions: Option<Vec<Value>>,
) -> Value {
    let mut outcome = match worker.await {
        Ok(mut result) => {
            result["status"] = json!(if result["ok"] == true {
                "completed"
            } else {
                "failed"
            });
            result
        }
        Err(err) => {
            eprintln!("batch 执行任务异常退出，panic={}", err.is_panic());
            let store = state.receipts.lock().await;
            let mut result = store.entries[&key].snapshot(&key.1, "unknown");
            result["error"] = json!("执行状态未知，请先核对页面");
            result["step_execution"] = json!("unknown");
            result
        }
    };
    outcome["request_id"] = json!(key.1);
    if let Some(actions) = actions {
        outcome["step_summary"] = step_summary(actions, &outcome);
    }
    let saved = saved_receipt(&outcome);
    if let Some(entry) = state.receipts.lock().await.entries.get_mut(&key) {
        entry.outcome = Some((Instant::now(), saved));
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn summary_default_and_false_replay_but_true_is_distinct() {
        let state = super::super::tests::test_state();
        // 空步骤在预检时失败，无需连接浏览器也能检查首次提交和回放。
        let mut input = json!({"request_id":"default", "steps":[]});
        let first = submit(State(state.clone()), Json(input.clone())).await.0;
        assert_eq!(first["status"], "failed");
        assert!(first.get("step_summary").is_none());
        input["step_summary"] = json!(false);
        let replay = submit(State(state.clone()), Json(input.clone())).await.0;
        assert_eq!(replay["replayed"], true);
        assert!(replay.get("step_summary").is_none());
        input["step_summary"] = json!(true);
        let conflict = submit(State(state.clone()), Json(input.clone())).await.0;
        assert_eq!(conflict["error"], "同一请求 ID 的参数不一致，未执行");
        input["request_id"] = json!("with-summary");
        let first = submit(State(state.clone()), Json(input.clone())).await.0;
        assert_eq!(first["step_summary"], json!([]));
        let replay = submit(State(state), Json(input)).await.0;
        assert_eq!(replay["step_summary"], json!([]));
    }

    #[test]
    fn oversized_success_keeps_completion_and_fitting_summary() {
        let mut outcome = json!({
            "ok":true, "status":"completed", "request_id":"large",
            "result":{"completed":1,"last":""},
            "step_summary":[{"step":1,"action":"click","status":"completed"}]
        });
        let remaining = MAX_RECEIPT_BYTES - outcome.to_string().len();
        outcome["result"]["last"] = json!("x".repeat(remaining));
        assert_eq!(saved_receipt(&outcome), outcome);
        outcome["result"]["last"] = json!("x".repeat(remaining + 1));
        assert_eq!(
            saved_receipt(&outcome),
            json!({"ok":true,"status":"completed","request_id":"large",
                "result":{"completed":1},"result_truncated":true,
                "step_summary":outcome["step_summary"]})
        );
    }

    #[test]
    fn oversized_failure_keeps_retry_context_and_bounds_summary() {
        let mut outcome = json!({
            "ok":false,"status":"failed","request_id":"failed","completed":1,
            "failed_step":2,"step_execution":"executed","executed":true,
            "error_code":"CLICK_VERIFICATION_FAILED","next_action":"verify_state",
            "retryable":false
        });
        let mut expected = outcome.clone();
        expected["result_truncated"] = json!(true);
        outcome["error"] = json!("x".repeat(MAX_RECEIPT_BYTES));
        // 摘要单独能放下，加上状态字段后超限。
        outcome["step_summary"] = json!(["x".repeat(MAX_RECEIPT_BYTES - 10)]);
        let saved = saved_receipt(&outcome);
        assert!(saved.to_string().len() <= MAX_RECEIPT_BYTES);
        assert_eq!(saved, expected);
    }

    #[tokio::test]
    async fn panic_becomes_unknown_and_expires_without_losing_progress() {
        let state = super::super::tests::test_state();
        let key = (String::new(), "panic".to_owned());
        let (_, progress) = tokio::sync::watch::channel(Progress {
            completed: 1,
            current_step: Some(2),
        });
        state.receipts.lock().await.entries.insert(
            key.clone(),
            Entry {
                fingerprint: 1,
                progress,
                total_steps: 2,
                outcome: None,
            },
        );
        let worker = tokio::spawn(async { panic!("模拟执行任务异常") });
        let result = finish(state.clone(), key.clone(), worker, None).await;
        assert_eq!(result["status"], "unknown");
        assert_eq!(result["completed"], 1);
        assert_eq!(result["retryable"], false);
        let mut store = state.receipts.lock().await;
        let replay = store.lookup(&key, Some(1)).unwrap();
        assert_eq!(replay["status"], "unknown");
        assert_eq!(replay["reexecuted"], false);
        let entry = store.entries.get_mut(&key).unwrap();
        entry.outcome.as_mut().unwrap().0 = Instant::now() - Duration::from_secs(601);
        assert!(store.lookup(&key, None).is_none());
    }

    #[test]
    fn summary_handles_success_and_preflight_rejection() {
        let actions = vec![json!("click"), json!("wait")];
        let success = step_summary(actions.clone(), &json!({"result":{"completed":2}}));
        assert_eq!(success[1]["status"], "completed");
        let rejected = step_summary(
            actions,
            &json!({"completed":0,"failed_step":2,"step_execution":"not_executed"}),
        );
        assert_eq!(rejected[0]["status"], "not_executed");
        assert_eq!(rejected[1]["status"], "not_executed");
    }
    #[test]
    fn duplicates_do_not_reexecute_or_cross_task_boundaries() {
        let mut store = Registry::default();
        let key = ("a".into(), "1".into());
        store.entries.insert(
            key.clone(),
            Entry {
                fingerprint: 1,
                progress: tokio::sync::watch::channel(Progress::default()).1,
                total_steps: 1,
                outcome: None,
            },
        );
        assert_eq!(store.lookup(&key, Some(1)).unwrap()["status"], "running");
        assert!(store.lookup(&key, Some(2)).unwrap()["error"].is_string());
        assert!(store.lookup(&("b".into(), "1".into()), None).is_none());
        store.entries.get_mut(&key).unwrap().outcome = Some((Instant::now(), json!({"ok":true})));
        assert_eq!(store.lookup(&key, Some(1)).unwrap()["replayed"], true);
    }
}
