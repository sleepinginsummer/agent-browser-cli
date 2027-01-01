use super::*;

const SCRIPT: &str = include_str!("../../assets/locator.js");

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize, clap::Args)]
#[serde(default)]
pub(crate) struct Filters {
    /// 唯一的 CSS 容器，搜索其后代
    #[arg(long)]
    pub root: Option<String>,
    #[arg(long)]
    pub role: Option<String>,
    #[arg(long)]
    pub name: Option<String>,
    #[arg(long)]
    pub label: Option<String>,
    #[arg(long)]
    pub text: Option<String>,
    #[arg(long)]
    pub placeholder: Option<String>,
    /// 按所属行（article/tr/[role=row]/li）的上下文筛选
    #[arg(long)]
    pub context: Option<String>,
    /// 进入开放 Shadow DOM 和同源 iframe
    #[arg(long)]
    pub deep: bool,
    /// 要求恰好匹配一个元素（语义动作默认开启）
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, clap::Args)]
pub(crate) struct Options {
    // 仅由明确要求等待新标签的点击设置，不向任意脚本或表单操作传递用户激活。
    #[arg(skip)]
    #[serde(skip)]
    pub new_tab: bool,
    #[command(flatten)]
    #[serde(flatten)]
    pub filters: Filters,
    /// 等待可见、启用、位置稳定且中心未被遮挡
    #[arg(long)]
    pub ensure: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PageScope {
    pub origin: String,
    pub path: String,
}

impl PageScope {
    pub(crate) fn from_url(raw: &str) -> Result<Self> {
        let url = url::Url::parse(raw)
            .map_err(|_| anyhow!("无法解析当前页面 URL，不能校验命名定位器"))?;
        Ok(Self {
            origin: url.origin().ascii_serialization(),
            path: url.path().to_string(),
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct LocatorRule {
    pub query: Option<String>,
    pub filters: Filters,
    pub viewport: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct SavedLocator {
    pub rule: LocatorRule,
    pub scope: PageScope,
}

#[derive(Default)]
pub(crate) struct Registry {
    entries: HashMap<(String, String), SavedLocator>,
}

pub(crate) fn valid_locator_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn check_name(name: &str) -> Result<()> {
    if valid_locator_name(name) {
        Ok(())
    } else {
        Err(anyhow!(
            "无效的定位器名称 {name:?}：仅允许 1-80 个 ASCII 字母、数字、下划线或短横线"
        ))
    }
}

pub(crate) fn named_locator(raw: &str) -> Result<Option<&str>> {
    let Some(name) = raw.strip_prefix("locator=") else {
        return Ok(None);
    };
    check_name(name)?;
    Ok(Some(name))
}

impl Registry {
    pub(super) fn remove_session(&mut self, key: &str) {
        self.entries.retain(|(session, _), _| session != key);
    }
    pub(crate) fn save(&mut self, session_key: &str, name: &str, saved: SavedLocator) {
        self.entries
            .insert((session_key.to_string(), name.to_string()), saved);
    }

    pub(crate) fn get(&self, session_key: &str, name: &str) -> Result<&SavedLocator> {
        if let Some(saved) = self
            .entries
            .get(&(session_key.to_string(), name.to_string()))
        {
            return Ok(saved);
        }
        if self
            .entries
            .keys()
            .any(|(key, saved_name)| saved_name == name && key != session_key)
        {
            return Err(anyhow!(
                "命名定位器 {name:?} 不属于当前会话（仅在同一会话、origin 和页面路径有效）"
            ));
        }
        Err(anyhow!(
            "命名定位器 {name:?} 不在当前 daemon 会话缓存中（daemon 重启或会话结束后会失效，请重新 find --save-locator）"
        ))
    }
}

impl SavedLocator {
    pub(crate) fn check_scope(&self, name: &str, current: &PageScope) -> Result<()> {
        if self.scope.origin != current.origin {
            return Err(anyhow!(
                "命名定位器 {name:?} 已失效：origin 已从 {} 变为 {}，请重新 find --save-locator",
                self.scope.origin,
                current.origin
            ));
        }
        if self.scope.path != current.path {
            return Err(anyhow!(
                "命名定位器 {name:?} 已失效：页面路径已从 {} 变为 {}，请重新 find --save-locator",
                self.scope.path,
                current.path
            ));
        }
        Ok(())
    }
}

pub(crate) async fn save_named(
    state: &AppState,
    session_key: &str,
    name: &str,
    rule: LocatorRule,
    url: &str,
) -> Result<()> {
    check_name(name)?;
    let scope = PageScope::from_url(url)?;
    let saved = SavedLocator { scope, rule };
    state.locators.lock().await.save(session_key, name, saved);
    Ok(())
}

pub(crate) async fn resolve_named(
    state: &AppState,
    session_key: &str,
    name: &str,
    url: &str,
) -> Result<SavedLocator> {
    check_name(name)?;
    let current = PageScope::from_url(url)?;
    let registry = state.locators.lock().await;
    let saved = registry.get(session_key, name)?.clone();
    saved.check_scope(name, &current)?;
    Ok(saved)
}

pub(super) fn rule_from_snapshot(req: &SnapshotRequest) -> LocatorRule {
    LocatorRule {
        query: req.query.clone().filter(|query| !query.trim().is_empty()),
        filters: req.filters.clone(),
        viewport: req.viewport,
    }
}

/// Resolve `find locator=NAME` / validate `--save-locator` before executing a snapshot.
pub(super) async fn prepare_snapshot(
    state: &AppState,
    session_key: &str,
    req: &mut SnapshotRequest,
    timeout: Duration,
) -> Result<()> {
    if let Some(name) = named_locator(req.query.as_deref().unwrap_or_default())? {
        if req.save_locator.is_some() {
            return Err(anyhow!("--save-locator 不能和 locator=NAME 同时使用"));
        }
        if req.filters.deep || req.filters.root.is_some() || req.filters.has_target() {
            return Err(anyhow!(
                "locator=NAME 不能和 --root/--role/--name/--label/--text/--placeholder/--context/--deep 同时使用"
            ));
        }
        let url = current_location(state, session_key, timeout).await?;
        let saved = resolve_named(state, session_key, name, &url).await?;
        req.query = saved.rule.query;
        req.filters = saved.rule.filters;
        // 命名定位器始终指向唯一目标；执行/查看前都重新检查。
        req.filters.strict = true;
        req.viewport = saved.rule.viewport;
    }
    if let Some(name) = req.save_locator.as_deref() {
        if !req.find {
            return Err(anyhow!("--save-locator 只能用于 find"));
        }
        check_name(name)?;
        req.filters
            .params(req.query.as_deref().unwrap_or_default(), true)?;
    }
    Ok(())
}

pub(crate) fn semantic(target: &str) -> bool {
    target
        .split_once('=')
        .is_some_and(|(k, _)| matches!(k, "role" | "name" | "label" | "text" | "placeholder"))
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    for quote in ['\'', '"'] {
        if let Some(inner) = s.strip_prefix(quote).and_then(|v| v.strip_suffix(quote)) {
            return inner;
        }
    }
    s
}

impl Filters {
    pub fn has_target(&self) -> bool {
        self.role.is_some()
            || self.name.is_some()
            || self.text.is_some()
            || self.label.is_some()
            || self.placeholder.is_some()
            || self.context.is_some()
    }
    pub fn active(&self) -> bool {
        self.deep || self.strict || self.root.is_some() || self.has_target()
    }
    fn params(&self, target: &str, find: bool) -> Result<Value> {
        let mut data = serde_json::to_value(self)?;
        if semantic(target) {
            let (key, raw) = target.split_once('=').unwrap();
            let mut value = raw;
            if key == "role" {
                if let Some((role, name)) = raw.split_once("[name=") {
                    if self.name.is_some() {
                        return Err(anyhow!("duplicate name"));
                    }
                    data["name"] = json!(unquote(
                        name.strip_suffix(']')
                            .ok_or_else(|| anyhow!("expected role=button[name=...]"))?
                    ));
                    value = role;
                }
            }
            if !data[key].is_null() {
                return Err(anyhow!("duplicate {key}"));
            }
            data[key] = json!(unquote(value));
        } else if !target.is_empty() {
            if find && !target.starts_with("css=") {
                data["query"] = json!(target);
            } else {
                data["css"] = json!(target.strip_prefix("css=").unwrap_or(target));
            }
        } else if !find && !self.has_target() {
            return Err(anyhow!("missing target"));
        }
        for key in [
            "root",
            "role",
            "label",
            "name",
            "text",
            "placeholder",
            "context",
            "css",
            "query",
        ] {
            if data[key].as_str().is_some_and(|s| s.trim().is_empty()) {
                return Err(anyhow!("empty {key}"));
            }
        }
        Ok(data)
    }
}

// Include the normal response envelope and the CLI's trailing newline.
pub(crate) fn json_size(result: &Value) -> usize {
    json!({"ok":true,"result":result})
        .to_string()
        .chars()
        .count()
        + 1
}

/// Only truncate flat controls pages, always advancing the continuation cursor.
pub(crate) fn fit_page(
    result: &mut Value,
    max: usize,
    size: impl Fn(&Value) -> usize,
) -> Result<usize> {
    let total = result["tree"]
        .as_array()
        .ok_or_else(|| anyhow!("missing controls tree"))?
        .len();
    if size(result) <= max {
        return Ok(total);
    }
    let offset = result["pagination"]["offset"].as_u64().unwrap_or_default();
    let rows = result["tree"].take();
    let rows = rows.as_array().unwrap();
    let mut take = |n: usize| {
        result["tree"] = Value::Array(rows[..n].to_vec());
        let page = &mut result["pagination"];
        page["returned"] = json!(n);
        page["has_more"] = json!(true);
        page["next_offset"] = json!(offset + n as u64);
        size(result)
    };
    let (mut lo, mut hi) = (0, total);
    while hi > lo + 1 {
        let mid = (lo + hi) / 2;
        if take(mid) <= max {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        return Err(anyhow!(
            "--max-chars 太小，无法容纳完整结果行和分页信息，请增加预算或使用 --compact"
        ));
    }
    take(lo);
    Ok(lo)
}

pub(super) fn snapshot_expression(req: &SnapshotRequest, options: Value) -> Result<String> {
    let controls = include_str!("../../assets/controls.js");
    if !req.find && req.query.is_none() && !req.filters.active() {
        return Ok(format!("({controls})({options})"));
    }
    let mut params = req
        .filters
        .params(req.query.as_deref().unwrap_or_default(), true)?;
    params["viewport"] = json!(req.viewport);
    Ok(format!("({controls})({options},({SCRIPT})({params}))"))
}

pub(super) async fn find(
    state: State<AppState>,
    Json(mut req): Json<SnapshotRequest>,
) -> Json<Value> {
    req.find = true;
    snapshot(state, Json(req)).await
}

pub(super) enum Action {
    Click,
    Fill(Value),
    Text,
}

/// 仅在定位阶段明确拒绝操作时构造；不能根据页面返回的错误文案推断是否派发。
#[derive(Debug)]
pub(super) struct Miss(pub(super) u64);

impl std::fmt::Display for Miss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "strict locator matched {} elements, expected 1", self.0)
    }
}

pub(super) fn action_result(value: Value) -> Result<Value> {
    if let Some(count) = value["locatorMiss"].as_u64() {
        return Err(anyhow::Error::msg(Miss(count)));
    }
    Ok(value)
}
pub(super) async fn act(
    state: &AppState,
    key: &str,
    target: &str,
    action: Action,
    options: &Options,
    timeout: Duration,
) -> Result<Value> {
    if target.starts_with("@f") {
        if options.filters.active() {
            return Err(anyhow!("frame 引用不支持主文档的语义筛选"));
        }
        if options.ensure && !matches!(&action, Action::Click | Action::Fill(_)) {
            return Err(anyhow!("frame 引用 --ensure 仅支持 click/fill"));
        }
        return super::frames::act(state, key, target, action, options.ensure, timeout).await;
    }
    let mut options = options.clone();
    let mut named_query = None;
    let mut saved_viewport = None;
    let mut named_name = None;
    if let Some(name) = named_locator(target)? {
        if options.filters.deep || options.filters.root.is_some() || options.filters.has_target() {
            return Err(anyhow!(
                "locator=NAME 不能和 --root/--role/--name/--label/--text/--placeholder/--context/--deep 同时使用"
            ));
        }
        let explicit_strict = options.filters.strict;
        let url = current_location(state, key, timeout).await?;
        let saved = resolve_named(state, key, name, &url).await?;
        options.filters = saved.rule.filters;
        if explicit_strict {
            options.filters.strict = true;
        }
        named_query = Some(saved.rule.query.unwrap_or_default());
        saved_viewport = Some(saved.rule.viewport);
        named_name = Some(name.to_string());
    }
    if named_name.is_none()
        && !options.ensure
        && !options.new_tab
        && !options.filters.active()
        && !semantic(target)
        && !target.starts_with("css=")
    {
        if target.is_empty() {
            return Err(anyhow!("missing target"));
        }
        let object = resolve_target_object(state, key, target, timeout).await?;
        return match action {
            Action::Click => dom_click(state, key, &object, timeout).await,
            Action::Fill(payload) => dom_fill(state, key, &object, payload, timeout).await,
            Action::Text => {
                call_function_resolved(
                    state,
                    key,
                    &object,
                    "function(){return this.innerText ?? this.textContent}",
                    timeout,
                )
                .await
            }
        };
    }
    let mut params = if let Some(query) = named_query.as_deref() {
        options.filters.params(query, true)?
    } else {
        options.filters.params(target, false)?
    };
    if let Some(viewport) = saved_viewport {
        params["viewport"] = json!(viewport);
    }
    params["ensure"] = json!(options.ensure);
    params["intervalMs"] = json!(50);
    params["action"] = match action {
        Action::Click => json!("click"),
        Action::Text => json!("text"),
        Action::Fill(payload) => {
            params["value"] = json!(payload["value"]
                .as_str()
                .ok_or_else(|| anyhow!("missing fill value"))?);
            params["append"] = json!(payload["append"] == true);
            json!("fill")
        }
    };
    let start = Instant::now();
    let expected_row = if is_ref_target(target) && options.ensure {
        ref_row_guard(state, key, target).await
    } else {
        None
    };
    if let Some(guard) = expected_row {
        params["expectedRow"] = guard;
        params["refId"] = json!(target);
    }
    let backend = if is_ref_target(target) {
        if options.filters.root.is_some() || options.filters.has_target() {
            return Err(anyhow!("cannot combine @ref with root or semantic filters"));
        }
        let object = resolve_target_object(state, key, target, timeout).await?;
        Some(object.trim_start_matches("__backend:").parse::<i64>()?)
    } else {
        None
    };
    let timeout = timeout
        .checked_sub(start.elapsed())
        .ok_or_else(|| anyhow!("locator timeout"))?;
    let ms = timeout.as_secs_f64() * 1000.;
    params["waitMs"] = json!(ms - (ms * 0.1).min(100.));
    let Some(id) = backend else {
        let run = evaluate_with_gesture(
            state,
            key,
            &format!("({SCRIPT})({params}).run(true)"),
            timeout,
            options.new_tab,
        )
        .await
        .and_then(action_result);
        return match named_name.as_deref() {
            Some(name) => run.map_err(|err| {
                let message = format!("命名定位器 {name:?}: {err}");
                err.context(message)
            }),
            None => run,
        };
    };
    let group = Uuid::new_v4().to_string();
    let declaration = format!("function(){{return ({SCRIPT})({params},this).run(true)}}");
    let result = batch_cdp_call(state, key, vec![
        json!({"cmd":"cdp","method":"DOM.resolveNode","params":{"backendNodeId":id,"objectGroup":group}}),
        json!({"cmd":"cdp","method":"Runtime.callFunctionOn","params":{"objectId":"$0.object.objectId","functionDeclaration":declaration,"awaitPromise":true,"returnByValue":true,"userGesture":options.new_tab}}),
        json!({"cmd":"cdp","method":"Runtime.releaseObjectGroup","params":{"objectGroup":group}}),
    ], timeout).await?;
    let data = &result.get("results").unwrap_or(&result)[1];
    check_evaluation(data)?;
    data.pointer("/result/value")
        .cloned()
        .ok_or_else(|| anyhow!("missing locator result"))
        .and_then(action_result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_and_target_grammar() {
        let req: TargetActionRequest = serde_json::from_value(
            json!({"target":"", "root":"form", "role":"button", "name":"保存", "ensure":true}),
        )
        .unwrap();
        assert!(req.locator.ensure);
        let data = req.locator.filters.params("", false).unwrap();
        assert_eq!(data["root"], "form");
        assert_eq!(data["name"], "保存");
        let filters = Filters::default();
        let data = filters
            .params(r#"role=button[name="保存"]"#, false)
            .unwrap();
        assert_eq!(data["role"], "button");
        assert_eq!(data["name"], "保存");
        assert_eq!(
            filters.params("[name='q']", false).unwrap()["css"],
            "[name='q']"
        );
        assert!(filters.params("role=button[name=oops", false).is_err());
        assert!(filters.params("text=  ", false).is_err());
    }
    #[test]
    fn default_controls_dont_load_locator() {
        let mut req: SnapshotRequest = serde_json::from_value(json!({"controls":true})).unwrap();
        assert!(!snapshot_expression(&req, json!({}))
            .unwrap()
            .contains(SCRIPT));
        req.find = true;
        assert!(snapshot_expression(&req, json!({}))
            .unwrap()
            .contains(SCRIPT));
    }
    #[test]
    fn context_filter_and_named_locator_scope() {
        let filters = Filters {
            context: Some("订单 5".to_string()),
            root: Some("main".to_string()),
            ..Default::default()
        };
        assert!(filters.has_target());
        let data = filters.params("", true).unwrap();
        assert_eq!(data["context"], "订单 5");
        assert_eq!(data["root"], "main");
        assert!(Filters {
            context: Some("  ".to_string()),
            ..Default::default()
        }
        .params("", true)
        .is_err());
        assert_eq!(named_locator("locator=order-5").unwrap(), Some("order-5"));
        assert!(named_locator("locator=bad name").is_err());
        assert!(named_locator("locator=").is_err());
        assert_eq!(named_locator("css=button").unwrap(), None);
    }

    #[test]
    fn named_locators_keep_only_rule_and_origin_path() {
        let mut registry = Registry::default();
        let rule = LocatorRule {
            query: Some("详情".to_string()),
            filters: Filters {
                context: Some("订单 5".to_string()),
                root: Some("main".to_string()),
                ..Default::default()
            },
            viewport: false,
        };
        let saved = SavedLocator {
            rule: rule.clone(),
            scope: PageScope::from_url("https://example.test/orders?token=secret#top").unwrap(),
        };
        registry.save("session-a", "order-5", saved);
        let got = registry.get("session-a", "order-5").unwrap();
        assert_eq!(got.rule, rule);
        assert_eq!(got.scope.origin, "https://example.test");
        assert_eq!(got.scope.path, "/orders");
        let serialized = serde_json::to_string(got).unwrap();
        assert!(!serialized.contains("secret"));
        assert!(!serialized.contains("token"));
        assert!(!serialized.contains('?'));
        got.check_scope(
            "order-5",
            &PageScope::from_url("https://example.test/orders?page=2").unwrap(),
        )
        .unwrap();
        assert!(got
            .check_scope(
                "order-5",
                &PageScope::from_url("https://example.test/other").unwrap()
            )
            .unwrap_err()
            .to_string()
            .contains("页面路径"));
        assert!(got
            .check_scope(
                "order-5",
                &PageScope::from_url("https://other.test/orders").unwrap()
            )
            .unwrap_err()
            .to_string()
            .contains("origin"));
        assert!(registry
            .get("session-b", "order-5")
            .unwrap_err()
            .to_string()
            .contains("不属于当前会话"));
        assert!(registry
            .get("session-a", "missing")
            .unwrap_err()
            .to_string()
            .contains("缓存"));
    }
}
