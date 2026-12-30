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
    outcome: Option<(Instant, Value)>,
}

#[derive(Deserialize)]
pub(super) struct Ticket {
    request_id: String,
    task: Option<String>,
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
    json!({"ok":false,"error":message.to_string()})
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
            None => json!({"ok":false,"status":"running","request_id":key.1}),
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
    Json(
        store
            .lookup(&key, None)
            .unwrap_or_else(|| json!({"ok":false,"status":"unknown","request_id":key.1})),
    )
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
    {
        let mut store = state.receipts.lock().await;
        let fingerprint = store.hash.hash_one(&input);
        if let Some(previous) = store.lookup(&key, Some(fingerprint)) {
            return Json(previous);
        }
        // 不能提前淘汰尚在有效期的条目，否则用户超时重试可能重复操作。
        if store.entries.len() >= 128 {
            return Json(failure("回执已满，未执行，请稍后再试"));
        }
        store.entries.insert(
            key.clone(),
            Entry {
                fingerprint,
                outcome: None,
            },
        );
    }
    // HTTP 客户端中途断开时，独立任务继续执行并提交回执。
    let job = tokio::spawn(async move {
        let Json(mut outcome) = batch_actions(State(state.clone()), Json(req)).await;
        outcome["request_id"] = json!(key.1);
        outcome["status"] = json!(if outcome["ok"] == true {
            "completed"
        } else {
            "failed"
        });
        let saved = if outcome.to_string().len() > 256 * 1024 {
            json!({"ok":false,"status":outcome["status"],"request_id":key.1,"error":"回执超过 256 KiB，仅记录状态，请核对页面"})
        } else {
            outcome.clone()
        };
        if let Some(entry) = state.receipts.lock().await.entries.get_mut(&key) {
            entry.outcome = Some((Instant::now(), saved));
        }
        outcome
    });
    Json(
        job.await
            .unwrap_or_else(|_| failure("执行状态未知，请先核对页面")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicates_do_not_reexecute_or_cross_task_boundaries() {
        let mut store = Registry::default();
        let key = ("a".into(), "1".into());
        store.entries.insert(
            key.clone(),
            Entry {
                fingerprint: 1,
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
