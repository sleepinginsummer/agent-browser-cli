use super::*;
use crate::protocol::Extension;

pub(super) async fn wait_connected(state: &AppState) {
    let deadline = tokio::time::Instant::now() + SESSION_WAIT_TIMEOUT;
    loop {
        let notified = state.sessions_ready.notified();
        if has_extension_connection(state).await
            || tokio::time::timeout_at(deadline, notified).await.is_err()
        {
            return;
        }
    }
}

pub(super) struct Target {
    pub extension: Extension,
    pub executor: Option<(String, String)>,
}

/// 有网页时沿用原来的选页规则。没有网页时只允许唯一匹配的后台连接，不能猜测用户身份。
pub(super) async fn select(state: &AppState, selector: SessionSelector) -> Result<Target> {
    if selector.tab_id.is_none() {
        wait_connected(state).await;
        let driver = state.driver.lock().await;
        let candidates: Vec<_> = driver
            .extensions
            .values()
            .filter(|ext| {
                selector
                    .browser
                    .as_ref()
                    .is_none_or(|b| b == &ext.browser_id)
                    && selector.profile.as_ref().is_none_or(|p| {
                        p == &ext.profile_id || ext.profile_label.as_ref() == Some(p)
                    })
            })
            .collect();
        if candidates.is_empty() {
            return Err(anyhow!(if driver.extensions.is_empty() {
                "浏览器扩展未连接，请检查 Chrome 和扩展状态"
            } else {
                "没有匹配 --browser/--profile 的浏览器扩展连接"
            }));
        }
        if selector.profile.is_some()
            && candidates
                .iter()
                .any(|e| e.profile_id != candidates[0].profile_id)
        {
            return Err(anyhow!("profile 存在歧义，请指定 --browser 或 profile ID"));
        }
        if !driver
            .sessions
            .values()
            .any(|s| s.is_active() && candidates.iter().any(|e| e.conn_id == s.conn_id))
        {
            if candidates.len() != 1 {
                return Err(anyhow!(
                    "存在多个可用的扩展连接，请指定 --browser 或 --profile"
                ));
            }
            return Ok(Target {
                extension: candidates[0].clone(),
                executor: None,
            });
        }
    }
    let key = select_tab(state, selector).await?;
    let driver = state.driver.lock().await;
    let session = driver
        .sessions
        .get(&key)
        .filter(|s| s.is_active())
        .ok_or_else(|| anyhow!("会话ID {key} 未连接"))?;
    let extension = driver
        .extensions
        .get(&(session.browser_id.clone(), session.profile_id.clone()))
        .filter(|e| e.conn_id == session.conn_id)
        .ok_or_else(|| anyhow!("浏览器扩展连接已断开"))?;
    Ok(Target {
        extension: extension.clone(),
        executor: Some((key, session.tab_id.clone())),
    })
}

impl Target {
    /// 后台命令只绑定连接，不构造虚假标签页。文件权限检查与实际打开共用同一连接。
    pub async fn send(&self, state: &AppState, code: Value, timeout: Duration) -> Result<Value> {
        let id = Uuid::new_v4().to_string();
        let mut payload = json!({"id":id,"code":code.to_string()});
        if let Some((_, tab)) = &self.executor {
            payload["tabId"] = json!(parse_tab_id(tab)?);
        }
        let (tx, rx) = oneshot::channel();
        let ext = &self.extension;
        {
            let mut driver = state.driver.lock().await;
            if !driver.extensions.values().any(|e| e.conn_id == ext.conn_id) {
                return Err(anyhow!("浏览器扩展连接已断开"));
            }
            ext.sender
                .send(payload.to_string())
                .map_err(|_| anyhow!("浏览器扩展连接已断开"))?;
            driver.pending.insert(
                id.clone(),
                crate::protocol::PendingExec {
                    conn_id: ext.conn_id,
                    delivered_at: None,
                    tx,
                },
            );
        }
        let bridge_started = Instant::now();
        let outcome = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result?.data.ok_or_else(|| anyhow!("扩展未返回数据")),
            Ok(Err(_)) => Err(anyhow!("执行结果通道已关闭")),
            Err(_) => {
                let mut driver = state.driver.lock().await;
                driver.pending.remove(&id);
                driver.acked.remove(&id);
                Err(anyhow!("扩展命令 {} 超时", code["cmd"]))
            }
        };
        record_bridge_duration(bridge_started.elapsed());
        outcome
    }
}
