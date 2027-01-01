use super::*;
use std::future::Future;
mod batch;
pub(crate) use batch::BatchStep;

/// 期望 JSON 的最大序列化字节数，避免把过大的匹配条件带进扩展。
pub(super) const MAX_EXPECT_JSON_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ClickChecks {
    pub wait_response: Option<String>,
    pub match_request: Option<Value>,
    pub expect_text: Option<String>,
    pub expect_json: Option<Value>,
    pub wait_url: Option<String>,
    pub wait_change: Option<String>,
    pub wait_new_tab: bool,
    pub deep: bool,
}

impl ClickChecks {
    pub(super) fn from_value(value: &Value) -> Result<Self> {
        serde_json::from_value(value.clone())
            .map_err(|err| anyhow!("click: invalid checks payload: {err}"))
    }

    pub(super) fn validate(&self) -> Result<()> {
        for (name, value) in [
            ("wait_response", &self.wait_response),
            ("expect_text", &self.expect_text),
            ("wait_url", &self.wait_url),
            ("wait_change", &self.wait_change),
        ] {
            if let Some(value) = value {
                if value.trim().is_empty() {
                    return Err(anyhow!("click: {name} must not be empty"));
                }
            }
        }
        if self.wait_change.as_deref().is_some_and(is_ref_target) {
            return Err(anyhow!("click: wait_change requires a CSS selector"));
        }
        if let Some(matched) = &self.match_request {
            if self.wait_response.is_none() {
                return Err(anyhow!("click: match_request requires wait_response"));
            }
            match matched {
                Value::String(s) if !s.trim().is_empty() => {
                    if s.len() > MAX_EXPECT_JSON_BYTES {
                        return Err(anyhow!(
                            "click: match_request exceeds {MAX_EXPECT_JSON_BYTES} bytes"
                        ));
                    }
                }
                Value::Object(_) => {
                    let size = serde_json::to_vec(matched)?.len();
                    if size > MAX_EXPECT_JSON_BYTES {
                        return Err(anyhow!(
                            "click: match_request exceeds {MAX_EXPECT_JSON_BYTES} bytes"
                        ));
                    }
                }
                _ => {
                    return Err(anyhow!(
                        "click: match_request must be a non-empty string or JSON object"
                    ));
                }
            }
        }
        if let Some(expected) = &self.expect_json {
            if self.wait_response.is_none() {
                return Err(anyhow!("click: expect_json requires wait_response"));
            }
            if !expected.is_object() {
                return Err(anyhow!("click: expect_json must be a JSON object"));
            }
            let size = serde_json::to_vec(expected)?.len();
            if size > MAX_EXPECT_JSON_BYTES {
                return Err(anyhow!(
                    "click: expect_json exceeds {MAX_EXPECT_JSON_BYTES} bytes"
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn has_checks(&self) -> bool {
        self.wait_response.is_some()
            || self.expect_text.is_some()
            || self.wait_url.is_some()
            || self.wait_change.is_some()
            || self.wait_new_tab
    }
}
#[derive(Deserialize)]
pub(super) struct WaitRequest {
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    condition: WaitCondition,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WaitCondition {
    #[serde(alias = "selector")]
    pub target: Option<String>,
    pub change: Option<String>,
    pub text: Option<String>,
    pub url: Option<String>,
    pub js: Option<String>,
    #[serde(alias = "wait_response")]
    pub response: Option<String>,
    #[serde(default)]
    pub deep: bool,
    pub stable_ms: Option<u64>,
    pub timeout: Option<f64>,
    #[serde(default = "default_wait_interval")]
    pub interval: f64,
}

pub(super) fn duration(seconds: f64) -> Result<Duration> {
    if !(0.0 < seconds && seconds <= 2_147_483.0) {
        return Err(anyhow!("timeout must be positive and fit a browser timer"));
    }
    Ok(Duration::from_secs_f64(seconds.max(0.001)))
}

fn nonempty(value: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(anyhow!("empty target or condition"));
    }
    Ok(())
}

pub(super) async fn wait(
    State(state): State<AppState>,
    Json(req): Json<WaitRequest>,
) -> Json<Value> {
    touch(&state).await;
    let result: Result<Value> = async {
        req.condition.validate()?;
        let key = select_tab(
            &state,
            SessionSelector::new(req.switch_tab_id, req.browser, req.profile),
        )
        .await?;
        let outcome = req
            .condition
            .run(
                &state,
                &key,
                duration(req.condition.timeout.unwrap_or(30.0))?,
            )
            .await?;
        Ok(json!({"session_key":key,"matched":true,"value":outcome}))
    }
    .await;
    Json(match result {
        Ok(value) => json!({"ok":true,"result":value}),
        Err(e) => json!({"ok":false,"error":e.to_string()}),
    })
}

impl WaitCondition {
    pub(crate) fn validate(&self) -> Result<()> {
        let mut count = 0;
        for value in [
            &self.target,
            &self.change,
            &self.text,
            &self.url,
            &self.js,
            &self.response,
        ]
        .into_iter()
        .flatten()
        {
            nonempty(value)?;
            count += 1;
        }
        if self.target.is_some() && self.text.is_some() {
            count -= 1;
        }
        if count != 1 {
            return Err(anyhow!(
                "wait: specify selector (optional text), change, text, url, js or response"
            ));
        }
        if self.target.as_deref().is_some_and(is_ref_target)
            || self.change.as_deref().is_some_and(is_ref_target)
        {
            return Err(anyhow!("wait requires a CSS selector"));
        }
        if self.deep && (self.url.is_some() || self.js.is_some() || self.response.is_some()) {
            return Err(anyhow!(
                "wait: deep only supports selector, change or text conditions"
            ));
        }
        if let Some(stable) = self.stable_ms {
            if !(1..=60_000).contains(&stable) {
                return Err(anyhow!("wait: stable_ms must be between 1 and 60000"));
            }
            if self.change.is_some()
                || self.url.is_some()
                || self.js.is_some()
                || self.response.is_some()
            {
                return Err(anyhow!(
                    "wait: stable_ms only supports selector and/or text conditions"
                ));
            }
        }
        duration(self.interval)?;
        if let Some(t) = self.timeout {
            duration(t)?;
        }
        Ok(())
    }

    async fn run(&self, state: &AppState, key: &str, limit: Duration) -> Result<Value> {
        let timeout = self
            .timeout
            .map(duration)
            .transpose()?
            .unwrap_or(limit)
            .min(limit);
        if let Some(url) = &self.response {
            let id = arm(state, key, url, None, None, false, timeout).await?;
            return take(state, key, &id, timeout).await;
        }
        let outcome = if let Some(js) = &self.js {
            wait_for_js_condition(state, key, js, timeout.as_secs_f64(), self.interval).await?
        } else {
            let predicate = if let Some(selector) = &self.change {
                serde_json::to_string(selector)?
            } else if let Some(url) = &self.url {
                format!(
                    "() => location.href.includes({}) && location.href",
                    json!(url)
                )
            } else {
                text_predicate(self.target.as_deref(), self.text.as_deref(), self.deep)
            };
            observe_with_stability(
                state,
                key,
                &predicate,
                timeout,
                self.interval,
                self.stable_ms.unwrap_or(0),
                self.deep,
            )
            .await?
        };
        matched(outcome)
    }
}

fn wait_error(err: anyhow::Error) -> anyhow::Error {
    let Ok(value) = serde_json::from_str::<Value>(&err.to_string()) else {
        return err;
    };
    match value["error"].as_str() {
        Some(message) => anyhow!("{}", message),
        None => err,
    }
}
fn text_predicate(target: Option<&str>, text: Option<&str>, deep: bool) -> String {
    let node = match (target, deep) {
        (Some(s), true) => format!("__abcDomQuery.queryOne(document, {}, true)", json!(s)),
        (Some(s), false) => format!("document.querySelector({})", json!(s)),
        (None, _) => "document.body".into(),
    };
    match (text, deep) {
        (Some(text), true) => format!(
            "() => __abcDomQuery.readText({node}, true).includes({})",
            json!(text)
        ),
        (Some(text), false) => format!("() => ({node}?.innerText ?? '').includes({})", json!(text)),
        (None, _) => format!("() => !!{node}"),
    }
}

fn matched(outcome: Value) -> Result<Value> {
    if outcome["matched"] != true {
        return Err(anyhow!(
            "wait failed: {}",
            outcome["error"].as_str().unwrap_or("timeout")
        ));
    }
    Ok(outcome["value"].clone())
}

pub(super) async fn observe(
    state: &AppState,
    key: &str,
    predicate: &str,
    timeout: Duration,
    interval: f64,
) -> Result<Value> {
    observe_with_stability(state, key, predicate, timeout, interval, 0, false).await
}

async fn observe_with_stability(
    state: &AppState,
    key: &str,
    predicate: &str,
    timeout: Duration,
    interval: f64,
    stable_ms: u64,
    deep: bool,
) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(json!({"ok":false,"matched":false,"error":"timeout"}));
        }
        let body = format!(
            "({})({predicate},{},{},{stable_ms},{deep})",
            include_str!("wait.js"),
            remaining.as_millis(),
            (interval.max(0.02) * 1000.).min(i32::MAX as f64) as u64
        );
        let expression = if deep {
            format!("(() => {{ {DOM_QUERY_JS} return {body}; }})()")
        } else {
            body
        };
        match evaluate_value(state, key, &expression, remaining + Duration::from_secs(1)).await {
            Err(e)
                if [
                    "context was destroyed",
                    "Cannot find context",
                    "Inspected target navigated",
                    "Promise was collected",
                ]
                .iter()
                .any(|s| e.to_string().contains(s)) =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            result => return result,
        }
    }
}

struct ResponseFilter<'a> {
    url: &'a str,
    match_request: Option<&'a Value>,
    expect_json: Option<&'a Value>,
    fresh: bool,
}
async fn network(
    state: &AppState,
    key: &str,
    id: &str,
    phase: &str,
    filter: Option<ResponseFilter<'_>>,
    timeout: Duration,
) -> Result<Value> {
    let tab = parse_tab_id(&session_tab_id(state, key).await?)?;
    let mut command = json!({"cmd":"networkWait","tabId":tab,"phase":phase,"id":id,"ttl":timeout.as_millis().clamp(1,i32::MAX as u128) as u64});
    if let Some(filter) = filter {
        command["url"] = json!(filter.url);
        if let Some(matched) = filter.match_request {
            command["matchRequest"] = matched.clone();
        }
        if let Some(expected) = filter.expect_json {
            command["expectJson"] = expected.clone();
        }
        if filter.fresh {
            command["fresh"] = json!(true);
        }
    }
    let budget = if phase == "take" {
        timeout + Duration::from_secs(1)
    } else {
        Duration::from_secs(5)
    };

    // 扩展错误可能包在 JSON 里，向 CLI 返回可直接阅读的原因。
    let reply = execute_raw_js_on_tab(state, &command.to_string(), key, budget)
        .await
        .map_err(wait_error)?;
    reply
        .data
        .or(reply.result)
        .ok_or_else(|| anyhow!("missing networkWait reply"))
}

async fn arm(
    state: &AppState,
    key: &str,
    url: &str,
    match_request: Option<&Value>,
    expect_json: Option<&Value>,
    fresh: bool,
    timeout: Duration,
) -> Result<String> {
    let id = Uuid::new_v4().to_string();
    let reply = network(
        state,
        key,
        &id,
        "arm",
        Some(ResponseFilter {
            url,
            match_request,
            expect_json,
            fresh,
        }),
        timeout + Duration::from_secs(1),
    )
    .await?;
    if reply["armed"] != id {
        return Err(anyhow!("extension did not arm networkWait: {reply}"));
    }
    Ok(id)
}

async fn take(state: &AppState, key: &str, id: &str, timeout: Duration) -> Result<Value> {
    let reply = network(state, key, id, "take", None, timeout).await?;
    if reply["ok"] == false {
        let error = reply["error"].as_str().unwrap_or("network wait failed");
        let response = &reply["response"];
        if response["status"].is_number() {
            return Err(anyhow!(
                "network wait failed: {error}; response: {response}"
            ));
        }
        return Err(anyhow!("network wait failed: {error}"));
    }
    if !reply["response"]["status"].is_number() {
        return Err(anyhow!("network wait failed: {reply}"));
    }
    Ok(reply["response"].clone())
}

// 标签页等待与网络等待一样，先注册、再点击、最后取结果。
async fn tab_wait(
    state: &AppState,
    key: &str,
    id: &str,
    phase: &str,
    kind: Option<&str>,
    url: Option<&str>,
    timeout: Duration,
) -> Result<Value> {
    let tab = parse_tab_id(&session_tab_id(state, key).await?)?;
    let mut command = json!({"cmd":"tabWait","tabId":tab,"phase":phase,"id":id,"ttl":timeout.as_millis().clamp(1,i32::MAX as u128) as u64});
    if let Some(kind) = kind {
        command["kind"] = json!(kind);
    }
    if let Some(url) = url {
        command["url"] = json!(url);
    }
    let budget = if phase == "take" {
        timeout + Duration::from_secs(1)
    } else {
        Duration::from_secs(5)
    };
    let reply = execute_raw_js_on_tab(state, &command.to_string(), key, budget)
        .await
        .map_err(wait_error)?;
    reply
        .data
        .or(reply.result)
        .ok_or_else(|| anyhow!("missing tabWait reply"))
}

async fn arm_tab_wait(
    state: &AppState,
    key: &str,
    kind: &str,
    url: Option<&str>,
    timeout: Duration,
) -> Result<String> {
    let id = Uuid::new_v4().to_string();
    let reply = tab_wait(
        state,
        key,
        &id,
        "arm",
        Some(kind),
        url,
        timeout + Duration::from_secs(1),
    )
    .await?;
    if reply["armed"] != id {
        return Err(anyhow!("extension did not arm tabWait: {reply}"));
    }
    Ok(id)
}

async fn take_tab_wait(state: &AppState, key: &str, id: &str, timeout: Duration) -> Result<Value> {
    let reply = tab_wait(state, key, id, "take", None, None, timeout).await?;
    if reply["ok"] == false {
        let error = reply["error"].as_str().unwrap_or("tab wait failed");
        return Err(anyhow!("tab wait failed: {error}"));
    }
    let tab = if let Some(tab) = reply.get("tab").filter(|tab| tab.is_object()) {
        tab.clone()
    } else if reply.get("url").is_some() || reply.get("id").is_some() {
        // 兼容直接返回 {id,url,title} 的协议形态。
        let mut tab = reply.clone();
        if let Some(map) = tab.as_object_mut() {
            map.remove("ok");
            map.remove("error");
        }
        tab
    } else {
        return Err(anyhow!("tab wait reply missing tab: {reply}"));
    };
    Ok(tab)
}

async fn cleanup_click_waits(
    state: &AppState,
    key: &str,
    token: &Value,
    text_requested: bool,
    network_id: Option<&str>,
    tab_id: Option<&str>,
    wait: Duration,
) {
    if text_requested {
        let _ = evaluate_value(
            state,
            key,
            &format!("window[{token}]?.()"),
            Duration::from_secs(1),
        )
        .await;
    }
    if let Some(id) = network_id {
        let _ = network(state, key, id, "cancel", None, wait).await;
    }
    if let Some(id) = tab_id {
        let _ = tab_wait(state, key, id, "cancel", None, None, wait).await;
    }
}

async fn new_tab_result(state: &AppState, key: &str, tab: &Value) -> Result<Value> {
    let (browser_id, profile_id) = {
        let driver = state.driver.lock().await;
        let session = driver
            .sessions
            .get(key)
            .filter(|session| session.is_active())
            .ok_or_else(|| anyhow!("click: 当前会话未连接"))?;
        (session.browser_id.clone(), session.profile_id.clone())
    };
    let id = tab
        .get("id")
        .and_then(Value::as_i64)
        .or_else(|| tab.get("id").and_then(Value::as_u64).map(|id| id as i64))
        .ok_or_else(|| anyhow!("click: wait_new_tab reply missing tab id"))?;
    let tab_id = id.to_string();
    let session_key = crate::protocol::make_session_key(&browser_id, &profile_id, &tab_id);
    let mut info = json!({
        "id": id,
        "tab_id": tab_id,
        "session_key": session_key,
        "url": tab.get("url").and_then(Value::as_str).unwrap_or_default(),
        "title": tab.get("title").and_then(Value::as_str).unwrap_or_default(),
    });
    if let Some(window_id) = tab.get("windowId") {
        info["window_id"] = window_id.clone();
    }
    if let Some(opener) = tab.get("openerTabId") {
        info["opener_tab_id"] = opener.clone();
    }
    Ok(info)
}

/// 在触发动作前注册，页面只返回注册结果，避免把列表正文传回并拼入下一次请求。
async fn arm_change(
    state: &AppState,
    key: &str,
    selector: &str,
    deep: bool,
    timeout: Duration,
) -> Result<Value> {
    let id = json!(format!("__abc_change_{}", Uuid::new_v4().simple()));
    let ttl = (timeout.as_millis() + 1000).min(i32::MAX as u128);
    let script = format!(
        "(() => {{ {DOM_QUERY_JS} return ({})({}, {ttl}, {}, 0, {deep}, {id}); }})()",
        include_str!("wait.js"),
        json!(selector),
        (default_wait_interval() * 1000.) as u64
    );
    if evaluate_value(state, key, &script, timeout).await? != true {
        return Err(anyhow!("could not arm change observer"));
    }
    Ok(id)
}

async fn cancel_change(state: &AppState, key: &str, id: Option<&Value>) {
    if let Some(id) = id {
        // 页面导航后原执行上下文可能已销毁，保留动作本身的错误。
        let _ = evaluate_value(
            state,
            key,
            &format!("window[{id}]?.cancel()"),
            Duration::from_secs(1),
        )
        .await;
    }
}

async fn take_change(state: &AppState, key: &str, id: &Value, wait: Duration) -> Result<()> {
    let script = format!(
        "window[{id}]?.take({}) ?? ({{matched:false,error:'change observer expired or page navigated'}})",
        wait.as_millis().min(i32::MAX as u128)
    );
    matched(evaluate_value(state, key, &script, wait + Duration::from_secs(1)).await?)?;
    Ok(())
}
// 监听注册成功后才能轮询 trigger。点击确认后立即更新状态，供外层截止时间到达时读取。
pub(super) async fn checked_click(
    state: &AppState,
    key: &str,
    checks: ClickChecks,
    wait_timeout: f64,
    timeout: Duration,
    execution: &mut StepExecution,
    trigger: impl Future<Output = Result<Value>>,
) -> Result<Value> {
    *execution = StepExecution::Arming;
    checks.validate()?;
    if !checks.has_checks() {
        *execution = StepExecution::Unknown;
        return trigger.await;
    }
    let wait = duration(wait_timeout)?;
    let token = json!(format!("__abc_{}", Uuid::new_v4().simple()));
    let mut network_id: Option<String> = None;
    let mut tab_wait_id: Option<String> = None;
    let mut text_armed = false;
    let mut change_id = None;
    let arm_result: Result<()> = async {
        if checks.wait_new_tab || checks.wait_url.is_some() {
            let (kind, url) = if checks.wait_new_tab {
                ("newTab", checks.wait_url.as_deref())
            } else {
                ("url", checks.wait_url.as_deref())
            };
            tab_wait_id = Some(arm_tab_wait(state, key, kind, url, timeout + wait).await?);
        }
        if let Some(text) = checks.expect_text.as_deref() {
            let script = format!(
                "({})({token},{},{})",
                include_str!("click_text.js"),
                json!(text),
                (timeout + wait + Duration::from_secs(1))
                    .as_millis()
                    .min(i32::MAX as u128)
            );
            if evaluate_value(state, key, &script, timeout).await? != true {
                return Err(anyhow!("could not arm text observer"));
            }
            text_armed = true;
        }
        if let Some(selector) = checks.wait_change.as_deref() {
            change_id = Some(arm_change(state, key, selector, checks.deep, timeout).await?);
        }
        // 网络等待最后注册，尽量靠近点击触发点，避免把点击前的旧请求算进来。
        if let Some(url) = checks.wait_response.as_deref() {
            network_id = Some(
                arm(
                    state,
                    key,
                    url,
                    checks.match_request.as_ref(),
                    checks.expect_json.as_ref(),
                    true,
                    timeout + wait,
                )
                .await?,
            );
        }
        Ok(())
    }
    .await;
    if let Err(err) = arm_result {
        cancel_change(state, key, change_id.as_ref()).await;
        cleanup_click_waits(
            state,
            key,
            &token,
            checks.expect_text.is_some(),
            network_id.as_deref(),
            tab_wait_id.as_deref(),
            wait,
        )
        .await;
        return Err(err);
    }
    *execution = StepExecution::Unknown;
    let dispatch = async {
        let result = trigger.await?;
        if !result.is_object() || result["success"] == false {
            return Err(anyhow!("unexpected click result: {result}"));
        }
        Ok(result)
    };
    let mut operation = match dispatch.await {
        Ok(value) => {
            *execution = StepExecution::Executed;
            value
        }
        Err(err) => {
            cancel_change(state, key, change_id.as_ref()).await;
            cleanup_click_waits(
                state,
                key,
                &token,
                text_armed,
                network_id.as_deref(),
                tab_wait_id.as_deref(),
                wait,
            )
            .await;
            return Err(err);
        }
    };
    let expect_text = checks.expect_text.clone();
    let expect_json = checks.expect_json.clone();
    let wait_url = checks.wait_url.clone();
    let wait_change = checks.wait_change.clone();
    let wait_new_tab = checks.wait_new_tab;
    let response_id = network_id.clone();
    let tab_armed_id = tab_wait_id.clone();
    let (received, tab_outcome, text_outcome, change_outcome) = tokio::join!(
        async {
            if let Some(id) = response_id.as_deref() {
                return take(state, key, id, wait).await.map(Some);
            }
            Ok(None)
        },
        async {
            if let Some(id) = tab_armed_id.as_deref() {
                return take_tab_wait(state, key, id, wait).await.map(Some);
            }
            Ok(None)
        },
        async {
            if expect_text.is_some() {
                matched(
                    observe(
                        state,
                        key,
                        &format!("() => window[{token}]?.peek?.() === true && window[{token}]()"),
                        wait,
                        default_wait_interval(),
                    )
                    .await?,
                )?;
            }
            Ok::<_, anyhow::Error>(())
        },
        async {
            if let Some(id) = &change_id {
                take_change(state, key, id, wait).await?;
            }
            Ok::<_, anyhow::Error>(())
        }
    );
    let verified: Result<Value> = async {
        if let Some(response) = received.map_err(|e| anyhow!("click executed, response: {e}"))? {
            if !(200.0..400.0).contains(&response["status"].as_f64().unwrap_or_default()) {
                return Err(anyhow!("click executed, HTTP failure: {response}"));
            }
            operation["response"] = response;
        }
        if let Some(tab) = tab_outcome.map_err(|e| {
            if wait_new_tab {
                anyhow!("click executed, wait-new-tab: {e}")
            } else {
                anyhow!("click executed, wait-url: {e}")
            }
        })? {
            if wait_new_tab {
                operation["new_tab"] = new_tab_result(state, key, &tab).await?;
            }
            if let Some(expected_url) = wait_url.as_deref() {
                let actual = tab.get("url").and_then(Value::as_str).unwrap_or_default();
                if !actual.contains(expected_url) {
                    return Err(anyhow!(
                        "click executed, wait-url {expected_url:?} not matched: {actual:?}"
                    ));
                }
                operation["url"] = json!(actual);
            }
        }
        if let Some(text) = expect_text.as_deref() {
            text_outcome.map_err(|e| anyhow!("click executed, expect-text {text:?}: {e}"))?;
            operation["expected_text"] = json!(text);
        } else {
            text_outcome.map_err(|e| anyhow!("click executed, expect-text: {e}"))?;
        }
        if let Some(selector) = wait_change.as_deref() {
            change_outcome.map_err(|e| anyhow!("click executed, wait-change {selector:?}: {e}"))?;
            operation["changed"] = json!(selector);
        } else {
            change_outcome.map_err(|e| anyhow!("click executed, wait-change: {e}"))?;
        }
        if let Some(expected) = expect_json {
            operation["expected_json"] = expected;
        }
        Ok(operation)
    }
    .await;
    verified.map_err(|err| anyhow::Error::msg(ClickVerificationError(err.to_string())))
}

#[derive(Debug)]
pub(super) struct ClickVerificationError(pub(super) String);
impl std::fmt::Display for ClickVerificationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
