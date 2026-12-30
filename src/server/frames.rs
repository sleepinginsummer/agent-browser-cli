use super::*;

#[derive(Deserialize)]
pub(super) struct Request {
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    frame: Option<String>,
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_snapshot_limit")]
    limit: usize,
    timeout: f64,
}

async fn send(
    state: &AppState,
    key: &str,
    frame: Value,
    options: Value,
    timeout: Duration,
) -> Result<Vec<Value>> {
    let tab = parse_tab_id(&session_tab_id(state, key).await?)?;
    let msg = json!({"cmd":"frameControls","tabId":tab,"frame":frame,"options":options});
    let result = execute_raw_js_on_tab(state, &msg.to_string(), key, timeout)
        .await
        .map_err(|err| {
            // 扩展把页面/操作错误放在 {"error": "..."} 里，取出可读信息避免把整段 JSON 抛给用户。
            let text = err.to_string();
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| {
                    value
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .map(anyhow::Error::msg)
                .unwrap_or(err)
        })?;
    if let Some(text) = result
        .data
        .as_ref()
        .or(result.result.as_ref())
        .and_then(Value::as_str)
    {
        if text.starts_with("No response data in") {
            return Err(anyhow!("frame 操作超时"));
        }
    }
    serde_json::from_value(result.data.or(result.result).unwrap_or_default())
        .map_err(|_| anyhow!("无法读取 frame，请确认扩展已升级并允许访问该页面"))
}

#[derive(Deserialize)]
pub(super) struct FrameWait {
    switch_tab_id: Option<String>,
    browser: Option<String>,
    profile: Option<String>,
    frame: u32,
    condition: WaitCondition,
}

pub(super) async fn wait(State(state): State<AppState>, Json(req): Json<FrameWait>) -> Json<Value> {
    touch(&state).await;
    let result:Result<Value>=async {
        let c=req.condition;
        c.validate()?;
        if c.target.is_none() && c.text.is_none() {
            return Err(anyhow!("frame 仅支持等待 --selector 或 --text"));
        }
        let key=select_tab(&state,SessionSelector::new(req.switch_tab_id,req.browser,req.profile)).await?;
        let timeout=actions::duration(c.timeout.unwrap_or(30.))?;
        let options=json!({"mode":"wait","selector":c.target,"text":c.text,"timeout":timeout.as_millis(),"interval":(c.interval*1000.).clamp(20.,1000.)});
        let rows=send(&state,&key,json!(req.frame),options,timeout+Duration::from_secs(1)).await?;
        if rows.first().is_none_or(|row|row["matched"]!=true || row["frameId"]!=req.frame) {
            return Err(anyhow!("frame 等待未确认，请检查扩展版本"));
        }
        Ok(json!({"session_key":key,"frame":req.frame,"matched":true}))
    }.await;
    Json(match result {
        Ok(v) => json!({"ok":true,"result":v}),
        Err(e) => json!({"ok":false,"error":e.to_string()}),
    })
}
pub(super) async fn read(State(state): State<AppState>, Json(req): Json<Request>) -> Json<Value> {
    touch(&state).await;
    let result:Result<Value>=async {
        let key=select_tab(&state, SessionSelector::new(req.switch_tab_id,req.browser,req.profile)).await?;
        let frame=match req.frame.as_deref() {
            None|Some("all")=>json!("all"),
            Some(s)=>json!(s.trim_start_matches('f').parse::<u32>().map_err(|_|anyhow!("frame 应为编号或 all"))?),
        };
        let list=req.frame.is_none();
        let limit=req.limit.clamp(1,1000);
        let options=json!({"mode":if list{"list"}else{"snapshot"},"limit":limit,"offset":req.offset});
        let mut frames=send(&state,&key,frame,options,actions::duration(req.timeout)?).await?;
        frames.sort_by_key(|v|v["frameId"].as_u64());
        if list {return Ok(json!({"session_key":key,"frames":frames}));}
        for frame in &mut frames {
            frame["role"]=json!("frame");
            frame["children"]=frame["rows"].take();
            frame.as_object_mut().unwrap().remove("rows");
            let end=req.offset.saturating_add(limit);
            if frame["total"].as_u64().unwrap_or_default()>end as u64 {frame["next_offset"]=json!(end);}
        }
        Ok(json!({"scope":"frames","tree":frames,"session_key":key,"tab_id":session_tab_id(&state,&key).await?}))
    }.await;
    Json(match result {
        Ok(v) => json!({"ok":true,"result":v}),
        Err(e) => json!({"ok":false,"error":e.to_string()}),
    })
}

pub(super) async fn act(
    state: &AppState,
    key: &str,
    target: &str,
    action: locator::Action,
    ensure: bool,
    timeout: Duration,
) -> Result<Value> {
    let parts = target
        .trim_start_matches("@f")
        .split('-')
        .collect::<Vec<_>>();
    let [frame, nonce, index] = parts.as_slice() else {
        return Err(anyhow!("frame 引用无效"));
    };
    let (mode, payload) = match action {
        locator::Action::Click => ("click", Value::Null),
        locator::Action::Text => ("text", Value::Null),
        locator::Action::Fill(payload) => ("fill", payload),
    };
    let mut options = json!({
        "mode":mode,
        "payload":payload,
        "nonce":nonce,
        "index":index.parse::<usize>()?,
        "ensure":ensure,
    });
    if ensure {
        // 与主文档定位器一致，给扩展返回/序列化留出余量，避免服务端先超时。
        let ms = timeout.as_secs_f64() * 1000.;
        let wait_ms = (ms - (ms * 0.1).min(100.)).max(1.);
        options["waitMs"] = json!(wait_ms);
        options["intervalMs"] = json!(50);
    }
    let mut results = send(state, key, json!(frame.parse::<u32>()?), options, timeout).await?;
    results
        .first_mut()
        .and_then(|v| v.get_mut("value"))
        .map(Value::take)
        .ok_or_else(|| anyhow!("frame 操作未返回结果"))
}
