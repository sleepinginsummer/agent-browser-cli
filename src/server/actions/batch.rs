use super::*;
use std::collections::BTreeMap;

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SnapshotStep {
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_snapshot_limit")]
    limit: usize,
    #[serde(default)]
    controls: bool,
    #[serde(default)]
    viewport: bool,
    #[serde(default)]
    details: bool,
    max_chars: Option<usize>,
    query: Option<String>,
    root: Option<String>,
    role: Option<String>,
    name: Option<String>,
    label: Option<String>,
    text: Option<String>,
    placeholder: Option<String>,
    #[serde(default)]
    deep: bool,
    #[serde(default)]
    strict: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtractFilter {
    #[serde(skip_serializing_if = "Option::is_none")]
    contains: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    contains_any: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exclude: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    ignore_case: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<String>,
}

// 先反序列化并校验整个数组，再执行第一步写入。
#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum BatchStep {
    Fill {
        target: String,
        value: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ensure: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deep: bool,
    },
    Click {
        target: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ensure: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deep: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        wait_response: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        match_request: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        expect_text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        expect_json: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        wait_url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        wait_change: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wait_new_tab: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        wait_timeout: Option<f64>,
    },
    Text {
        target: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deep: bool,
    },
    Select {
        target: String,
        value: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deep: bool,
    },
    Check {
        target: String,
        #[serde(default = "yes", alias = "value")]
        checked: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deep: bool,
    },
    Press {
        target: Option<String>,
        #[serde(alias = "keys")]
        key: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deep: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        wait_change: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        wait_timeout: Option<f64>,
    },
    Wait(WaitCondition),
    Extract {
        target: String,
        field: Option<String>,
        #[serde(alias = "attr")]
        attribute: Option<String>,
        #[serde(default)]
        all: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deep: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fields: Option<BTreeMap<String, String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter: Option<ExtractFilter>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    Assert {
        target: Option<String>,
        text: Option<String>,
        equals: Option<String>,
        value: Option<String>,
        checked: Option<bool>,
        url: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deep: bool,
    },
    Scroll {
        target: Option<String>,
        #[serde(alias = "delta_x")]
        x: Option<f64>,
        #[serde(alias = "delta_y")]
        y: Option<f64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deep: bool,
    },
    Hover {
        target: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deep: bool,
    },
    Find(SnapshotStep),
    Snapshot(SnapshotStep),
}

impl BatchStep {
    fn target(&self) -> Option<&str> {
        match self {
            Self::Click { target, .. }
            | Self::Fill { target, .. }
            | Self::Text { target, .. }
            | Self::Select { target, .. }
            | Self::Check { target, .. }
            | Self::Extract { target, .. }
            | Self::Hover { target, .. } => Some(target),
            Self::Press { target, .. }
            | Self::Scroll { target, .. }
            | Self::Assert { target, .. } => target.as_deref(),
            _ => None,
        }
    }

    fn deep(&self) -> bool {
        match self {
            Self::Click { deep, .. }
            | Self::Fill { deep, .. }
            | Self::Text { deep, .. }
            | Self::Select { deep, .. }
            | Self::Check { deep, .. }
            | Self::Press { deep, .. }
            | Self::Extract { deep, .. }
            | Self::Assert { deep, .. }
            | Self::Scroll { deep, .. }
            | Self::Hover { deep, .. } => *deep,
            Self::Wait(condition) => condition.deep,
            Self::Find(s) | Self::Snapshot(s) => s.deep,
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if let Some(s) = self.target() {
            nonempty(s)?;
        }
        match self {
            Self::Wait(condition) => condition.validate()?,
            Self::Press {
                key,
                wait_change,
                wait_timeout,
                ..
            } => {
                nonempty(key)?;
                for part in key.split_whitespace() {
                    parse_key_segment(
                        part,
                        if cfg!(target_os = "macos") {
                            "mac"
                        } else {
                            "other"
                        },
                    )?;
                }
                if let Some(selector) = wait_change {
                    nonempty(selector)?;
                    if is_ref_target(selector) {
                        return Err(anyhow!("press: wait_change requires a CSS selector"));
                    }
                }
                if let Some(t) = wait_timeout {
                    duration(*t)?;
                }
            }
            Self::Click {
                wait_response,
                match_request,
                expect_text,
                expect_json,
                wait_url,
                wait_change,
                wait_new_tab,
                wait_timeout,
                deep,
                ..
            } => {
                ClickChecks {
                    wait_response: wait_response.clone(),
                    match_request: match_request.clone(),
                    expect_text: expect_text.clone(),
                    expect_json: expect_json.clone(),
                    wait_url: wait_url.clone(),
                    wait_change: wait_change.clone(),
                    wait_new_tab: *wait_new_tab,
                    deep: *deep,
                }
                .validate()?;
                if let Some(t) = wait_timeout {
                    duration(*t)?;
                }
            }
            Self::Extract {
                target,
                field,
                attribute,
                all,
                fields,
                filter,
                limit,
                ..
            } => {
                if *all && is_ref_target(target) {
                    return Err(anyhow!("extract all requires CSS"));
                }
                if *limit == Some(0) {
                    return Err(anyhow!("extract: limit must be positive"));
                }
                if let Some(filter) = filter {
                    if !*all && fields.is_none() {
                        return Err(anyhow!("extract: filter requires fields or all"));
                    }
                    if filter.contains.is_none()
                        && filter.contains_any.is_none()
                        && filter.exclude.is_none()
                    {
                        return Err(anyhow!(
                            "extract: filter requires contains, contains_any or exclude"
                        ));
                    }
                    if let Some(s) = &filter.contains {
                        nonempty(s)?;
                    }
                    if let Some(s) = &filter.exclude {
                        nonempty(s)?;
                    }
                    if let Some(list) = &filter.contains_any {
                        if list.is_empty() {
                            return Err(anyhow!("extract: filter.contains_any must not be empty"));
                        }
                        for item in list {
                            nonempty(item)?;
                        }
                    }
                    if let Some(filter_field) = &filter.field {
                        nonempty(filter_field)?;
                        match fields {
                            Some(map) if map.contains_key(filter_field) => {}
                            Some(_) => {
                                return Err(anyhow!(
                                    "extract: filter.field {filter_field} not found in fields"
                                ));
                            }
                            None => {
                                return Err(anyhow!("extract: filter.field requires fields"));
                            }
                        }
                    }
                }
                if let Some(fields) = fields {
                    if is_ref_target(target) {
                        return Err(anyhow!("extract fields requires CSS"));
                    }
                    if fields.is_empty() {
                        return Err(anyhow!("extract: fields requires at least one selector"));
                    }
                    if field.is_some() || attribute.is_some() || *all {
                        return Err(anyhow!(
                            "extract: fields cannot be combined with field, attribute or all"
                        ));
                    }
                    for (name, selector) in fields {
                        if name.trim().is_empty() {
                            return Err(anyhow!("extract: field name must not be empty"));
                        }
                        if selector.trim().is_empty() {
                            return Err(anyhow!(
                                "extract: selector for field {name} must not be empty"
                            ));
                        }
                    }
                } else if limit.is_some() && !*all {
                    return Err(anyhow!("extract: limit requires fields or all"));
                }
                if let Some(s) = attribute {
                    nonempty(s)?;
                }
                if field.is_some() && attribute.is_some()
                    || !matches!(
                        field.as_deref(),
                        None | Some("text" | "html" | "value" | "checked")
                    )
                {
                    return Err(anyhow!(
                        "extract: specify attribute or field (text/html/value/checked)"
                    ));
                }
            }
            Self::Assert {
                target,
                text,
                equals,
                value,
                checked,
                url,
                ..
            } => {
                if [
                    text.is_some(),
                    equals.is_some(),
                    value.is_some(),
                    checked.is_some(),
                    url.is_some(),
                ]
                .into_iter()
                .filter(|v| *v)
                .count()
                    != 1
                    || (url.is_some() && target.is_some())
                    || (target.is_none() && (checked.is_some() || value.is_some()))
                {
                    return Err(anyhow!(
                        "assert: specify text/equals, target with value/checked, or url"
                    ));
                }
                for s in [url, text].into_iter().flatten() {
                    nonempty(s)?;
                }
            }
            Self::Scroll {
                target: None,
                x: None,
                y: None,
                ..
            } => return Err(anyhow!("scroll requires target or x/y")),
            Self::Find(s) | Self::Snapshot(s) => {
                for field in [
                    &s.query,
                    &s.root,
                    &s.role,
                    &s.name,
                    &s.label,
                    &s.text,
                    &s.placeholder,
                ]
                .into_iter()
                .flatten()
                {
                    nonempty(field)?;
                }
                let controls = matches!(self, Self::Find(_))
                    || s.query.is_some()
                    || s.root.is_some()
                    || s.role.is_some()
                    || s.name.is_some()
                    || s.label.is_some()
                    || s.text.is_some()
                    || s.placeholder.is_some()
                    || s.deep
                    || s.strict
                    || s.max_chars.is_some();
                if s.controls as u8 + s.viewport as u8 + s.details as u8 > 1
                    || controls && s.details
                    || s.max_chars == Some(0)
                {
                    return Err(anyhow!("incompatible snapshot options"));
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(in crate::server) async fn run(
        &self,
        state: &AppState,
        key: &str,
        timeout: Duration,
        execution: &mut StepExecution,
    ) -> Result<Value> {
        match self {
            Self::Wait(condition) => condition.run(state, key, timeout).await,
            Self::Snapshot(s) | Self::Find(s) => {
                let mut req: SnapshotRequest = serde_json::from_value(serde_json::to_value(s)?)?;
                req.find = matches!(self, Self::Find(_));
                req.switch_tab_id = Some(key.to_owned());
                req.timeout = timeout.as_secs_f64();
                snapshot_page(state, req).await
            }
            Self::Click {
                target,
                ensure,
                deep,
                wait_response,
                match_request,
                expect_text,
                expect_json,
                wait_url,
                wait_change,
                wait_new_tab,
                wait_timeout,
            } => {
                let options = locator::Options {
                    new_tab: *wait_new_tab,
                    ensure: *ensure,
                    filters: locator::Filters {
                        deep: *deep,
                        ..Default::default()
                    },
                };
                checked_click(
                    state,
                    key,
                    ClickChecks {
                        wait_response: wait_response.clone(),
                        match_request: match_request.clone(),
                        expect_text: expect_text.clone(),
                        expect_json: expect_json.clone(),
                        wait_url: wait_url.clone(),
                        wait_change: wait_change.clone(),
                        wait_new_tab: *wait_new_tab,
                        deep: *deep,
                    },
                    wait_timeout
                        .unwrap_or(default_wait_timeout())
                        .min(timeout.as_secs_f64()),
                    timeout,
                    execution,
                    locator::act(
                        state,
                        key,
                        target,
                        locator::Action::Click,
                        &options,
                        timeout,
                    ),
                )
                .await
            }
            Self::Fill {
                target,
                value,
                ensure,
                deep,
            } => {
                locator::act(
                    state,
                    key,
                    target,
                    locator::Action::Fill(json!({"value":value})),
                    &locator::Options {
                        ensure: *ensure,
                        filters: locator::Filters {
                            deep: *deep,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    timeout,
                )
                .await
            }
            Self::Text { target, deep } => {
                locator::act(
                    state,
                    key,
                    target,
                    locator::Action::Text,
                    &locator::Options {
                        filters: locator::Filters {
                            deep: *deep,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    timeout,
                )
                .await
            }
            Self::Press {
                target,
                key: keys,
                deep,
                wait_change,
                wait_timeout,
            } => {
                if let Some(target) = target {
                    let object =
                        resolve_target_object_with_deep(state, key, target, *deep, timeout).await?;
                    focus_object(state, key, &object, timeout).await?;
                }
                let change_id = if let Some(selector) = wait_change.as_deref() {
                    Some(arm_change(state, key, selector, *deep, timeout).await?)
                } else {
                    None
                };
                let mut outcome = match dispatch_keys(state, key, keys, timeout).await {
                    Ok(value) => value,
                    Err(err) => {
                        cancel_change(state, key, change_id.as_ref()).await;
                        return Err(err);
                    }
                };
                *execution = StepExecution::Executed;
                if let (Some(selector), Some(id)) = (wait_change.as_deref(), change_id.as_ref()) {
                    let wait = duration(
                        wait_timeout
                            .unwrap_or(default_wait_timeout())
                            .min(timeout.as_secs_f64()),
                    )?;
                    take_change(state, key, id, wait)
                        .await
                        .map_err(|e| anyhow!("press executed, wait-change {selector:?}: {e}"))?;
                    if let Some(obj) = outcome.as_object_mut() {
                        obj.insert("changed".to_string(), json!(selector));
                    }
                }
                Ok(outcome)
            }
            Self::Hover { target, deep } => {
                let r = target_rect_with_deep(state, key, target, *deep, timeout).await?;
                let point = json!({"type":"mouseMoved","x":r.x+r.width/2.,"y":r.y+r.height/2.});
                let reply = cdp_call(
                    state,
                    key,
                    "Input.dispatchMouseEvent",
                    point.clone(),
                    timeout,
                )
                .await?;
                if !reply.ok {
                    return Err(anyhow!("hover failed: {:?}", reply.error));
                }
                Ok(point)
            }
            _ => self.element(state, key, timeout).await,
        }
    }

    async fn element(&self, state: &AppState, key: &str, timeout: Duration) -> Result<Value> {
        let script = include_str!("../batch_element.js");
        let step = serde_json::to_string(self)?;
        let deep = self.deep();
        let value = match self {
            Self::Extract { all: true, .. }
            | Self::Extract {
                fields: Some(_), ..
            }
            | Self::Scroll { target: None, .. }
            | Self::Assert { target: None, .. } => {
                let receiver = if matches!(self, Self::Assert { .. }) {
                    "document.body"
                } else {
                    "window"
                };
                let expr = if deep {
                    format!(
                        "(() => {{ {DOM_QUERY_JS} return ({script}).call({receiver},{step}); }})()"
                    )
                } else {
                    format!("({script}).call({receiver},{step})")
                };
                evaluate_value(state, key, &expr, timeout).await?
            }
            _ => {
                let target = self.target().ok_or_else(|| anyhow!("missing target"))?;
                let object =
                    resolve_target_object_with_deep(state, key, target, deep, timeout).await?;
                let function = if deep {
                    format!("function(){{ {DOM_QUERY_JS} return ({script}).call(this,{step}); }}")
                } else {
                    format!("function(){{return ({script}).call(this,{step})}}")
                };
                call_function_resolved(state, key, &object, &function, timeout).await?
            }
        };
        if let Some(error) = value["error"].as_str() {
            return Err(anyhow!("{error}"));
        }
        if matches!(self, Self::Extract { .. }) {
            return value
                .get("data")
                .cloned()
                .ok_or_else(|| anyhow!("extract: missing field"));
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(value: Value) -> BatchStep {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn extract_fields_accepts_selector_and_limit() {
        let step = parse(json!({
            "action": "extract",
            "target": ".product",
            "fields": {"name": ".title", "price": ".price"},
            "limit": 3
        }));
        step.validate().unwrap();
        assert!(matches!(
            step,
            BatchStep::Extract {
                fields: Some(_),
                limit: Some(3),
                ..
            }
        ));
    }

    #[test]
    fn extract_legacy_forms_remain_valid() {
        for value in [
            json!({"action":"extract","target":"#name"}),
            json!({"action":"extract","target":"#name","field":"value"}),
            json!({"action":"extract","target":"#name","field":"html"}),
            json!({"action":"extract","target":"#name","attribute":"href"}),
            json!({"action":"extract","target":".item","all":true}),
            json!({"action":"extract","target":".item","all":true,"limit":2}),
            json!({"action":"extract","target":".item","fields":{"name":".title"}}),
        ] {
            parse(value).validate().unwrap();
        }
    }

    #[test]
    fn extract_fields_rejects_invalid_selector_and_limit() {
        for value in [
            json!({"action":"extract","target":"@e1","fields":{"name":".title"}}),
            json!({"action":"extract","target":".product","fields":{}}),
            json!({"action":"extract","target":".product","fields":{" " : ".title"}}),
            json!({"action":"extract","target":".product","fields":{"name":" "}}),
            json!({"action":"extract","target":".product","fields":{"name":".title"},"all":true}),
            json!({"action":"extract","target":".product","fields":{"name":".title"},"field":"text"}),
            json!({"action":"extract","target":".product","fields":{"name":".title"},"attribute":"title"}),
            json!({"action":"extract","target":".product","fields":{"name":".title"},"limit":0}),
            json!({"action":"extract","target":"#name","limit":3}),
            json!({"action":"extract","target":"@e1","all":true}),
            json!({"action":"extract","target":"#name","field":"text","attribute":"title"}),
            json!({"action":"extract","target":"#name","field":"other"}),
        ] {
            assert!(parse(value).validate().is_err());
        }
    }

    #[test]
    fn click_new_checks_validate_objects_and_roundtrip() {
        let valid: BatchStep = serde_json::from_value(json!({
            "action":"click","target":"#save","deep":true,"wait_response":"/save",
            "expect_json":{"ok":true},"wait_url":"/done","wait_change":".list","wait_new_tab":true,"wait_timeout":2
        }))
        .unwrap();
        valid.validate().unwrap();
        let wire = serde_json::to_value(&valid).unwrap();
        assert_eq!(wire["expect_json"], json!({"ok": true}));
        assert_eq!(wire["wait_url"], "/done");
        assert_eq!(wire["wait_change"], ".list");
        assert_eq!(wire["wait_new_tab"], true);
        assert_eq!(wire["deep"], true);
        for invalid in [
            json!({"action":"click","target":"#save","expect_json":{"ok":true}}),
            json!({"action":"click","target":"#save","wait_response":"/save","expect_json":[]}),
            json!({"action":"click","target":"#save","wait_response":"/save","expect_json":"x"}),
            json!({"action":"click","target":"#save","wait_url":" "}),
            json!({"action":"click","target":"#save","wait_change":" "}),
            json!({"action":"click","target":"#save","wait_change":"@e1"}),
            json!({"action":"click","target":"#save","wait_response":"/save","expect_json":{"blob":"x".repeat(66 * 1024)}}),
        ] {
            assert!(parse(invalid).validate().is_err());
        }
    }

    #[test]
    fn extract_filter_and_deep_steps_validate() {
        for valid in [
            json!({
                "action": "extract",
                "target": ".mail-item",
                "all": true,
                "deep": true,
                "filter": {"contains_any": ["赞助", "合作"], "ignore_case": true},
                "limit": 10
            }),
            json!({
                "action": "extract",
                "target": ".mail-item",
                "deep": true,
                "fields": {"subject": ".subject", "sender": ".sender"},
                "filter": {"field": "subject", "contains": "合作", "exclude": "退订", "ignore_case": true},
                "limit": 5
            }),
            json!({
                "action": "extract",
                "target": ".mail-item",
                "fields": {"subject": ".subject"},
                "filter": {"contains_any": ["sponsor"]}
            }),
            json!({"action": "press", "target": "#search", "key": "Enter", "deep": true, "wait_change": ".list", "wait_timeout": 5}),
            json!({"action": "wait", "selector": ".mail-item", "deep": true, "stable_ms": 150}),
            json!({"action": "wait", "change": ".mail-list", "deep": true}),
            json!({"action": "fill", "target": "#q", "value": "合作", "deep": true}),
            json!({"action": "text", "target": ".summary", "deep": true}),
            json!({"action": "select", "target": "#type", "value": "a", "deep": true}),
            json!({"action": "check", "target": "#ok", "checked": true, "deep": true}),
            json!({"action": "hover", "target": ".tip", "deep": true}),
            json!({"action": "scroll", "target": ".panel", "deep": true}),
            json!({"action": "assert", "target": ".status", "text": "完成", "deep": true}),
        ] {
            parse(valid).validate().unwrap();
        }
        for invalid in [
            json!({"action": "extract", "target": "#one", "filter": {"contains": "x"}}),
            json!({"action": "extract", "target": ".item", "all": true, "filter": {}}),
            json!({"action": "extract", "target": ".item", "all": true, "filter": {"contains": " "}}),
            json!({"action": "extract", "target": ".item", "all": true, "filter": {"contains_any": []}}),
            json!({"action": "extract", "target": ".item", "all": true, "filter": {"contains_any": [""]}}),
            json!({"action": "extract", "target": ".item", "all": true, "filter": {"contains": "a", "field": "subject"}}),
            json!({"action": "extract", "target": ".item", "fields": {"subject": ".s"}, "filter": {"contains": "a", "field": "missing"}}),
            json!({"action": "press", "key": "Enter", "wait_change": " "}),
            json!({"action": "press", "key": "Enter", "wait_change": "@e2"}),
            json!({"action": "wait", "url": "/done", "deep": true}),
        ] {
            assert!(
                parse(invalid.clone()).validate().is_err(),
                "expected invalid: {invalid}"
            );
        }
    }
}
