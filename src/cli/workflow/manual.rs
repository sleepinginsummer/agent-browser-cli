use super::templates::Action;
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

const CDP_TIMEOUT_SECS: f64 = 10.0;
pub(super) const DEFAULT_TIMEOUT_SECS: f64 = 600.0;
const MAX_TIMEOUT_SECS: f64 = 2_147_483.0;
const WORLD_PREFIX: &str = "agent-browser-cli-manual-";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Session {
    pub world: String,
    pub expires_at_ms: u64,
}

impl Session {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.world.starts_with(WORLD_PREFIX)
                && self.world.len() <= 128
                && self
                    .world
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "人工录制隔离世界标识无效"
        );
        ensure!(self.expires_at_ms > 0, "人工录制时限无效");
        Ok(())
    }
}

// 只包含动作类型和结构路径；反序列化拒绝任何额外字段（例如 value/text/id/url）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct RecordedAction {
    pub action: Action,
    pub target: String,
}

#[derive(Debug)]
pub(super) struct Snapshot {
    pub actions: Vec<RecordedAction>,
    pub expired: bool,
    pub error: Option<String>,
}

pub(super) enum Inspect {
    Missing,
    Snapshot(Snapshot),
}

pub(super) enum Take {
    Missing,
    Snapshot(Snapshot),
}

pub(super) fn timeout_seconds(value: Option<f64>) -> Result<f64> {
    let secs = value.unwrap_or(DEFAULT_TIMEOUT_SECS);
    ensure!(
        secs.is_finite() && secs > 0.0 && secs <= MAX_TIMEOUT_SECS,
        "人工录制 --timeout 必须是大于 0 且不超过 2147483 秒的有限秒数"
    );
    Ok(secs)
}

pub(super) fn now_ms() -> Result<u64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("系统时间异常，无法计算录制时限")?;
    u64::try_from(elapsed.as_millis()).context("系统时间超出录制时限范围")
}

pub(super) fn start(session_key: &str, timeout_secs: f64) -> Result<Session> {
    let secs = timeout_seconds(Some(timeout_secs))?;
    let duration_ms = (secs * 1000.0).ceil() as u64;
    let session = Session {
        world: format!("{WORLD_PREFIX}{}", Uuid::new_v4().simple()),
        expires_at_ms: now_ms()?.saturating_add(duration_ms),
    };
    session.validate()?;
    let result = call_recorder(
        session_key,
        &session.world,
        json!({
            "op": "start",
            "marker": session.world,
            "expiresAt": session.expires_at_ms,
        }),
    )?;
    ensure!(
        result["ok"] == true,
        "无法安装人工录制监听: {}",
        result["error"].as_str().unwrap_or("页面拒绝安装监听")
    );
    Ok(session)
}

pub(super) fn inspect(session_key: &str, session: &Session) -> Result<Inspect> {
    session.validate()?;
    let value = match call_recorder(
        session_key,
        &session.world,
        json!({"op": "read", "marker": session.world}),
    ) {
        Ok(value) => value,
        Err(error) if target_unavailable(&error) => return Ok(Inspect::Missing),
        Err(error) => {
            return Err(
                error.context("无法定位人工录制隔离世界，页面可能已导航、关闭或录制上下文失效")
            )
        }
    };
    Ok(match parse_snapshot(value)? {
        None => Inspect::Missing,
        Some(snapshot) => Inspect::Snapshot(snapshot),
    })
}

pub(super) fn take(session_key: &str, session: &Session, reason: &str) -> Result<Take> {
    session.validate()?;
    let value = match call_recorder(
        session_key,
        &session.world,
        json!({"op": "stop", "marker": session.world, "reason": reason}),
    ) {
        Ok(value) => value,
        Err(error) if target_unavailable(&error) => return Ok(Take::Missing),
        Err(error) => {
            return Err(
                error.context("无法定位人工录制隔离世界，页面可能已导航、关闭或录制上下文失效")
            )
        }
    };
    Ok(match parse_snapshot(value)? {
        None => Take::Missing,
        Some(snapshot) => Take::Snapshot(snapshot),
    })
}

fn call_recorder(session_key: &str, world: &str, op: Value) -> Result<Value> {
    let context_id = create_isolated_world(session_key, world)?;
    let expression = format!(
        "({})({})",
        include_str!("manual.js"),
        serde_json::to_string(&op)?
    );
    eval_in_context(session_key, context_id, &expression)
}

fn create_isolated_world(session_key: &str, world: &str) -> Result<i64> {
    let tree = cdp_call(session_key, "Page.getFrameTree", json!({}))
        .context("无法定位测试页面主文档，页面可能已导航或关闭")?;
    let frame_id = tree
        .pointer("/frameTree/frame/id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .context("无法定位测试页面主文档，页面可能已导航或关闭")?;
    let reply = cdp_call(
        session_key,
        "Page.createIsolatedWorld",
        json!({"frameId": frame_id, "worldName": world}),
    )
    .context("无法创建或定位人工录制隔离世界，页面可能已导航")?;
    reply
        .get("executionContextId")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .context("无法定位人工录制隔离世界")
}

fn eval_in_context(session_key: &str, context_id: i64, expression: &str) -> Result<Value> {
    let reply = cdp_call(
        session_key,
        "Runtime.evaluate",
        json!({
            "expression": expression,
            "contextId": context_id,
            "returnByValue": true,
            "awaitPromise": true,
        }),
    )?;
    if let Some(exception) = reply.get("exceptionDetails") {
        let message = exception
            .pointer("/exception/description")
            .or_else(|| exception.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("隔离世界脚本执行失败");
        bail!("隔离世界脚本执行失败: {message}");
    }
    let result = &reply["result"];
    if result["type"] == "undefined" {
        return Ok(Value::Null);
    }
    result
        .get("value")
        .cloned()
        .context("隔离世界未返回可序列化结果")
}

fn cdp_call(session_key: &str, method: &str, params: Value) -> Result<Value> {
    ensure_server()?;
    let command = json!({"cmd": "cdp", "method": method, "params": params});
    let response = request(
        "POST",
        "/exec",
        Some(json!({
            "script": command.to_string(),
            "switch_tab_id": session_key,
            "no_monitor": true,
            "timeout": CDP_TIMEOUT_SECS,
        })),
        request_wait_secs(CDP_TIMEOUT_SECS, 1.0, 0.0),
    )?;
    ensure!(
        response["ok"] == true,
        "无法定位测试页面或执行 CDP: {}",
        response_error_text(&response)
    );
    ensure!(
        response["result"]["session_key"].as_str() == Some(session_key),
        "目标任务页面已变化或无法定位指定标签页"
    );
    Ok(response["result"]["js_return"].clone())
}

fn response_error_text(response: &Value) -> String {
    match &response["error"] {
        Value::String(text) => text.clone(),
        Value::Null => response.to_string(),
        other => other.to_string(),
    }
}
fn target_unavailable(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}");
    [
        "未连接",
        "没有可用",
        "目标页面已变化",
        "未找到标签页",
        "No tab with id",
        "No tabId",
        "no tabId",
        "tab was closed",
        "Cannot find context",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn parse_snapshot(value: Value) -> Result<Option<Snapshot>> {
    let object = value.as_object().context("隔离世界返回无效人工录制结果")?;
    if object.get("missing").and_then(Value::as_bool) == Some(true) {
        ensure!(object.len() == 1, "隔离世界返回无效人工录制结果");
        return Ok(None);
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawSnapshot {
        #[serde(default)]
        missing: bool,
        actions: Vec<RecordedAction>,
        #[serde(default)]
        expired: bool,
        #[serde(default)]
        error: Option<String>,
    }
    let raw: RawSnapshot =
        serde_json::from_value(value).context("人工录制结果格式无效或包含不允许的字段")?;
    ensure!(!raw.missing, "隔离世界返回无效人工录制结果");
    for entry in &raw.actions {
        ensure!(
            matches!(entry.action, Action::Click | Action::Fill | Action::Select),
            "人工录制包含不支持的动作"
        );
        ensure!(
            valid_selector(&entry.target),
            "人工录制包含无法定位或非安全结构路径"
        );
    }
    Ok(Some(Snapshot {
        actions: raw.actions,
        expired: raw.expired,
        error: raw.error,
    }))
}

// 固定路径只允许 tag:nth-of-type(N) 通过 " > " 连接，首段必须为 html。
pub(super) fn valid_selector(selector: &str) -> bool {
    if selector.is_empty() || selector.len() > 4096 {
        return false;
    }
    let mut first = true;
    for part in selector.split(" > ") {
        let Some((tag, rest)) = part.split_once(":nth-of-type(") else {
            return false;
        };
        let Some(index) = rest.strip_suffix(')') else {
            return false;
        };
        if tag.is_empty()
            || !tag.as_bytes()[0].is_ascii_lowercase()
            || !tag
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return false;
        }
        if index.is_empty()
            || index.starts_with('0')
            || !index.bytes().all(|b| b.is_ascii_digit())
            || index.parse::<u64>().map_or(true, |n| n == 0)
        {
            return false;
        }
        if first && tag != "html" {
            return false;
        }
        first = false;
    }
    !first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selector_only_allows_safe_structural_path() {
        assert!(valid_selector(
            "html:nth-of-type(1) > body:nth-of-type(1) > div:nth-of-type(2) > input:nth-of-type(1)"
        ));
        assert!(valid_selector("html:nth-of-type(1)"));
        for bad in [
            "",
            "#submit",
            "div:nth-of-type(1)",
            "html:nth-of-type(0)",
            "html:nth-of-type(01)",
            "html:nth-of-type(1) > div#secret",
            "html:nth-of-type(1) > input[value=\"x\"]",
            "html:nth-of-type(1) > div:nth-of-type(1) > .item",
            "html:nth-of-type(1) > div:nth-of-type(1) > 按钮",
            "html:nth-of-type(1) > div:nth-of-type(1) > svg:path",
            "html:nth-of-type(1) >> body:nth-of-type(1)",
        ] {
            assert!(!valid_selector(bad), "应拒绝 {bad}");
        }
    }

    #[test]
    fn timeout_default_and_bounds() {
        assert_eq!(timeout_seconds(None).unwrap(), DEFAULT_TIMEOUT_SECS);
        assert_eq!(timeout_seconds(Some(1.5)).unwrap(), 1.5);
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, MAX_TIMEOUT_SECS + 1.0] {
            assert!(timeout_seconds(Some(bad)).is_err());
        }
    }

    #[test]
    fn snapshot_rejects_values_extra_fields_and_bad_actions() {
        let good = json!({
            "missing": false,
            "actions": [
                {"action": "click", "target": "html:nth-of-type(1) > body:nth-of-type(1) > button:nth-of-type(1)"},
                {"action": "fill", "target": "html:nth-of-type(1) > body:nth-of-type(1) > input:nth-of-type(1)"}
            ],
            "expired": false,
            "error": null
        });
        let parsed = parse_snapshot(good).unwrap().unwrap();
        assert_eq!(parsed.actions.len(), 2);
        assert_eq!(parsed.actions[0].action, Action::Click);
        assert!(parse_snapshot(json!({"missing": true})).unwrap().is_none());
        for bad in [
            json!({"missing": true, "actions": []}),
            json!({"missing": false, "actions": [{"action": "click", "target": "html:nth-of-type(1) > button:nth-of-type(1)", "value": "secret"}], "expired": false, "error": null}),
            json!({"missing": false, "actions": [{"action": "click", "target": "html:nth-of-type(1) > button:nth-of-type(1)", "text": "secret"}], "expired": false, "error": null}),
            json!({"missing": false, "actions": [{"action": "text", "target": "html:nth-of-type(1) > button:nth-of-type(1)"}], "expired": false, "error": null}),
            json!({"missing": false, "actions": [{"action": "click", "target": "#secret"}], "expired": false, "error": null}),
            json!({"missing": false, "actions": [{"action": "hover", "target": "html:nth-of-type(1) > button:nth-of-type(1)"}], "expired": false, "error": null}),
        ] {
            assert!(parse_snapshot(bad).is_err());
        }
    }
}
