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

// 先反序列化并校验整个数组，再执行第一步写入。
#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum BatchStep {
    Fill {
        target: String,
        value: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ensure: bool,
    },
    Click {
        target: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ensure: bool,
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
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wait_new_tab: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        wait_timeout: Option<f64>,
    },
    Text {
        target: String,
    },
    Select {
        target: String,
        value: String,
    },
    Check {
        target: String,
        #[serde(default = "yes", alias = "value")]
        checked: bool,
    },
    Press {
        target: Option<String>,
        #[serde(alias = "keys")]
        key: String,
    },
    Wait(WaitCondition),
    Extract {
        target: String,
        field: Option<String>,
        #[serde(alias = "attr")]
        attribute: Option<String>,
        #[serde(default)]
        all: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fields: Option<BTreeMap<String, String>>,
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
    },
    Scroll {
        target: Option<String>,
        #[serde(alias = "delta_x")]
        x: Option<f64>,
        #[serde(alias = "delta_y")]
        y: Option<f64>,
    },
    Hover {
        target: String,
    },
    Find(SnapshotStep),
    Snapshot(SnapshotStep),
}

impl BatchStep {
    fn target(&self) -> Option<&str> {
        match self {
            Self::Click { target, .. }
            | Self::Fill { target, .. }
            | Self::Text { target }
            | Self::Select { target, .. }
            | Self::Check { target, .. }
            | Self::Extract { target, .. }
            | Self::Hover { target } => Some(target),
            Self::Press { target, .. }
            | Self::Scroll { target, .. }
            | Self::Assert { target, .. } => target.as_deref(),
            _ => None,
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if let Some(s) = self.target() {
            nonempty(s)?;
        }
        match self {
            Self::Wait(condition) => condition.validate()?,
            Self::Press { key, .. } => {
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
            }
            Self::Click {
                wait_response,
                match_request,
                expect_text,
                expect_json,
                wait_url,
                wait_new_tab,
                wait_timeout,
                ..
            } => {
                ClickChecks {
                    wait_response: wait_response.clone(),
                    match_request: match_request.clone(),
                    expect_text: expect_text.clone(),
                    expect_json: expect_json.clone(),
                    wait_url: wait_url.clone(),
                    wait_new_tab: *wait_new_tab,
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
                limit,
            } => {
                if *all && is_ref_target(target) {
                    return Err(anyhow!("extract all requires CSS"));
                }
                if *limit == Some(0) {
                    return Err(anyhow!("extract: limit must be positive"));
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
                wait_response,
                match_request,
                expect_text,
                expect_json,
                wait_url,
                wait_new_tab,
                wait_timeout,
            } => {
                let options = locator::Options {
                    new_tab: *wait_new_tab,
                    ensure: *ensure,
                    ..Default::default()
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
                        wait_new_tab: *wait_new_tab,
                    },
                    wait_timeout
                        .unwrap_or(default_wait_timeout())
                        .min(timeout.as_secs_f64()),
                    timeout,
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
            } => {
                locator::act(
                    state,
                    key,
                    target,
                    locator::Action::Fill(json!({"value":value})),
                    &locator::Options {
                        ensure: *ensure,
                        ..Default::default()
                    },
                    timeout,
                )
                .await
            }
            Self::Text { target } => {
                locator::act(
                    state,
                    key,
                    target,
                    locator::Action::Text,
                    &Default::default(),
                    timeout,
                )
                .await
            }
            Self::Press { target, key: keys } => {
                if let Some(target) = target {
                    let object = resolve_target_object(state, key, target, timeout).await?;
                    focus_object(state, key, &object, timeout).await?;
                }
                dispatch_keys(state, key, keys, timeout).await
            }
            Self::Hover { target } => {
                let r = target_rect(state, key, target, timeout).await?;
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
                evaluate_value(
                    state,
                    key,
                    &format!("({script}).call({receiver},{step})"),
                    timeout,
                )
                .await?
            }
            _ => {
                let target = self.target().ok_or_else(|| anyhow!("missing target"))?;
                let object = resolve_target_object(state, key, target, timeout).await?;
                let function = format!("function(){{return ({script}).call(this,{step})}}");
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
            "action":"click","target":"#save","wait_response":"/save",
            "expect_json":{"ok":true},"wait_url":"/done","wait_new_tab":true,"wait_timeout":2
        }))
        .unwrap();
        valid.validate().unwrap();
        let wire = serde_json::to_value(&valid).unwrap();
        assert_eq!(wire["expect_json"], json!({"ok": true}));
        assert_eq!(wire["wait_url"], "/done");
        assert_eq!(wire["wait_new_tab"], true);
        for invalid in [
            json!({"action":"click","target":"#save","expect_json":{"ok":true}}),
            json!({"action":"click","target":"#save","wait_response":"/save","expect_json":[]}),
            json!({"action":"click","target":"#save","wait_response":"/save","expect_json":"x"}),
            json!({"action":"click","target":"#save","wait_url":" "}),
            json!({"action":"click","target":"#save","wait_response":"/save","expect_json":{"blob":"x".repeat(66 * 1024)}}),
        ] {
            assert!(parse(invalid).validate().is_err());
        }
    }
}
