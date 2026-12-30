use super::*;

// 只保留上次返回的控件，至多一页。会话关闭或重新导航时不跨文档复用引用。
#[derive(Debug, Clone)]
pub(crate) struct Baseline {
    scope: Value,
    rows: HashMap<i64, Value>,
    next: usize,
    order: Vec<i64>,
    control_version: Option<String>,
}

fn collect(rows: &Value, refs: &HashMap<String, ElementRef>, out: &mut Vec<(i64, Value)>) {
    if let Some(nodes) = rows.as_array() {
        for node in nodes {
            if let Some(entry) = node["ref"].as_str().and_then(|id| refs.get(id)) {
                // 不复制后代，否则父控件也会随子控件的改动重复输出。
                let mut row = serde_json::Map::new();
                for (key, value) in node.as_object().unwrap() {
                    if key != "children" {
                        row.insert(key.clone(), value.clone());
                    }
                }
                out.push((entry.backend_dom_node_id, Value::Object(row)));
            }
            collect(&node["children"], refs, out);
        }
    }
}

fn update(
    previous: Option<&Baseline>,
    scope: Value,
    result: &mut Value,
    refs: &mut HashMap<String, ElementRef>,
    diff: bool,
) -> Baseline {
    let mut items = Vec::new();
    collect(&result["tree"], refs, &mut items);
    let order: Vec<_> = items.iter().map(|(id, _)| *id).collect();
    let previous = previous.filter(|base| {
        if !diff || base.scope != scope {
            return false;
        }
        // 只比较仍在范围内的节点，新增和删除不影响其余引用。发生重排则重发有序树。
        let ids: std::collections::HashSet<_> = order.iter().copied().collect();
        ids.len() == order.len()
            && base
                .order
                .iter()
                .filter(|id| ids.contains(*id))
                .eq(order.iter().filter(|id| base.rows.contains_key(*id)))
    });
    let mut next = previous.map_or_else(
        || refs.values().map(|r| r.index + 2).max().unwrap_or(1),
        |base| base.next,
    );
    let mut rows = HashMap::new();
    if let Some(base) = previous {
        let mut changed = Vec::new();
        let mut new_refs = HashMap::new();
        for (backend, mut row) in items {
            let mut entry = refs.remove(row["ref"].as_str().unwrap()).unwrap();
            let before = base.rows.get(&backend);
            // 列表头部插入或删除不会让其余引用整体漂移。已删除的编号不分配给新节点。
            let id = match before {
                Some(old) => old["ref"].as_str().unwrap().to_owned(),
                None => {
                    let id = format!("@e{next}");
                    next += 1;
                    id
                }
            };
            row["ref"] = json!(id);
            entry.ref_id = id.clone();
            new_refs.insert(id, entry);
            rows.insert(backend, row.clone());
            if before != Some(&row) {
                row["change"] = json!(if before.is_some() { "updated" } else { "added" });
                changed.push(row);
            }
        }
        let mut removed: Vec<_> = base
            .rows
            .iter()
            .filter(|(backend, _)| !rows.contains_key(backend))
            .filter_map(|(_, row)| row["ref"].as_str())
            .collect();
        removed.sort_unstable();
        *refs = new_refs;
        result["delta"] = json!({"reset":false, "removed":removed, "changed":changed.len()});
        result["tree"] = Value::Array(changed);
    } else {
        rows.extend(items);
        if diff {
            result["delta"] = json!({"reset":true});
        }
    }
    Baseline {
        scope,
        rows,
        next,
        order,
        control_version: None,
    }
}

fn snapshot_scope(document: Value, result: &Value, req: &SnapshotRequest) -> Value {
    json!([
        document,
        result["scope"],
        req.offset,
        req.limit,
        req.filters,
        req.query,
        req.details,
        req.max_chars
    ])
}

pub(super) async fn commit(
    state: &AppState,
    key: &str,
    url: String,
    mut refs: HashMap<String, ElementRef>,
    req: &SnapshotRequest,
    document: Value,
    mut result: Value,
) -> Value {
    let scope = snapshot_scope(document, &result, req);
    let mut driver = state.driver.lock().await;
    let old = driver.snapshots.get(key);
    let generation = old.map_or(1, |s| s.generation + 1);
    let previous = old
        .filter(|s| !url.is_empty() && s.url == url && !scope[0].is_null())
        .map(|s| &s.baseline);
    let mut baseline = update(previous, scope, &mut result, &mut refs, req.diff);
    baseline.control_version = result
        .as_object_mut()
        .and_then(|o| o.remove("_control_version"))
        .and_then(|v| v.as_str().map(str::to_owned));
    if req.diff {
        result["delta"]["generation"] = json!(generation);
    }
    driver.snapshots.insert(
        key.to_owned(),
        SnapshotCache {
            generation,
            url,
            refs,
            baseline,
        },
    );
    result
}

/// 浏览器证明页面与控件结果未变化时，复用现有基线、引用和真实 backendNodeId，只推进 generation。
/// 任一会话状态不匹配都返回 None，让调用方回退完整采集，避免把“未变”套到旧范围或旧页面上。
pub(super) async fn commit_unchanged(
    state: &AppState,
    key: &str,
    url: String,
    req: &SnapshotRequest,
    document: Value,
    mut result: Value,
) -> Option<Value> {
    if !req.diff {
        return None;
    }
    let scope = snapshot_scope(document, &result, req);
    let mut driver = state.driver.lock().await;
    let old = driver.snapshots.get_mut(key)?;
    // 并发重采或客户端中断可能只更新浏览器侧，同样数量的控件不代表同一批节点。
    let version = result.as_object_mut()?.remove("_control_version")?;
    if old.baseline.control_version.as_deref()? != version.as_str()? {
        return None;
    }
    if url.is_empty() || old.url != url || scope[0].is_null() || old.baseline.scope != scope {
        return None;
    }
    let returned = result["pagination"]["returned"].as_u64()? as usize;
    // 只有基线行、顺序和页内引用都与当前分页完全一致时才可复用。
    if old.baseline.rows.len() != returned
        || old.baseline.order.len() != returned
        || old.refs.len() != returned
    {
        return None;
    }
    old.generation += 1;
    let generation = old.generation;
    result["delta"] = json!({
        "reset": false,
        "removed": [],
        "changed": 0,
        "generation": generation
    });
    result["tree"] = Value::Array(Vec::new());
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(data: &[(i64, &str)]) -> (Value, HashMap<String, ElementRef>) {
        let mut refs = HashMap::new();
        let mut rows = Vec::new();
        for (index, (backend, name)) in data.iter().enumerate() {
            let id = format!("@e{}", index + 1);
            refs.insert(
                id.clone(),
                ElementRef {
                    index,
                    backend_dom_node_id: *backend,
                    ref_id: id.clone(),
                    role: "button".into(),
                    name: name.to_string(),
                    value: None,
                    description: None,
                    dom: None,
                },
            );
            rows.push(json!({"name":name,"ref":id,"role":"button"}));
        }
        (json!({"tree":rows}), refs)
    }
    #[test]
    fn delta_tracks_identity_across_insert_delete_and_rename() {
        let (mut r, mut refs) = sample(&[(1, "甲"), (2, "乙"), (3, "丙")]);
        let first = update(None, json!(1), &mut r, &mut refs, false);
        let (mut r, mut refs) = sample(&[(4, "丁"), (2, "乙"), (3, "新丙")]);
        let second = update(Some(&first), json!(1), &mut r, &mut refs, true);
        assert_eq!(r["delta"]["removed"], json!(["@e1"]));
        assert_eq!(r["tree"][0]["ref"], "@e4");
        assert_eq!(r["tree"][1]["change"], "updated");
        assert_eq!(refs["@e2"].backend_dom_node_id, 2);
        assert!(!refs.contains_key("@e1"));
        let (mut r, mut refs) = sample(&[(4, "丁"), (2, "乙"), (3, "新丙")]);
        update(Some(&second), json!(1), &mut r, &mut refs, true);
        assert_eq!(r["tree"], json!([]));
        let (mut r, mut refs) = sample(&[(2, "乙"), (4, "丁"), (3, "新丙")]);
        update(Some(&second), json!(1), &mut r, &mut refs, true);
        assert_eq!(r["delta"]["reset"], true);
        let (mut r, mut refs) = sample(&[(4, "丁")]);
        update(Some(&second), json!(2), &mut r, &mut refs, true);
        assert_eq!(r["delta"]["reset"], true);
    }
    fn test_state() -> AppState {
        let (shutdown, _shutdown_rx) = mpsc::unbounded_channel();
        AppState {
            driver: Arc::new(Mutex::new(DriverState::default())),
            receipts: Default::default(),
            ax_cache: Default::default(),
            locators: Default::default(),
            started_at: SystemTime::now(),
            last_activity: Arc::new(Mutex::new(Instant::now())),
            shutdown,
            sessions_ready: Arc::new(Notify::new()),
            extension_port: config::DEFAULT_EXTENSION_PORT,
            api_token: "test-token".to_string(),
            ws_binding: Arc::new(Mutex::new(WsBinding::default())),
            conn_seq: Arc::new(AtomicU64::new(1)),
            cleanup_started: Arc::new(AtomicBool::new(false)),
        }
    }

    fn controls_req(diff: bool) -> SnapshotRequest {
        serde_json::from_value(json!({
            "controls": true,
            "diff": diff,
        }))
        .unwrap()
    }

    fn controls_result(returned: usize, total: usize, rows: Option<Value>) -> Value {
        let mut result = json!({
            "scope": "controls",
            "_control_version": "v1",
            "pagination": {
                "total_operable": total,
                "offset": 0,
                "limit": 200,
                "returned": returned,
                "has_more": false,
                "next_offset": null
            }
        });
        if let Some(rows) = rows {
            result["tree"] = rows;
        }
        result
    }

    #[tokio::test]
    async fn unchanged_reuses_refs_and_keeps_generation() {
        let state = test_state();
        let req = controls_req(true);
        let url = "https://example.test/orders".to_string();
        let (mut rows, refs) = sample(&[(11, "甲"), (22, "乙")]);
        let mut first = controls_result(2, 2, None);
        first["tree"] = rows["tree"].take();
        let committed = commit(
            &state,
            "tab-1",
            url.clone(),
            refs,
            &req,
            json!(123.5),
            first,
        )
        .await;
        assert_eq!(committed["delta"]["reset"], json!(true));
        assert_eq!(committed["delta"]["generation"], json!(1));

        let mut stale = controls_result(2, 2, Some(json!([])));
        stale["_control_version"] = json!("v2");
        assert!(
            commit_unchanged(&state, "tab-1", url.clone(), &req, json!(123.5), stale)
                .await
                .is_none()
        );
        let hit = controls_result(2, 2, Some(json!([])));
        let done = commit_unchanged(&state, "tab-1", url.clone(), &req, json!(123.5), hit)
            .await
            .expect("基线一致时应命中增量");
        assert_eq!(done["tree"], json!([]));
        assert_eq!(
            done["delta"],
            json!({"reset": false, "removed": [], "changed": 0, "generation": 2})
        );
        {
            let driver = state.driver.lock().await;
            let cache = driver.snapshots.get("tab-1").unwrap();
            assert_eq!(cache.generation, 2);
            assert_eq!(cache.refs["@e1"].backend_dom_node_id, 11);
            assert_eq!(cache.refs["@e2"].backend_dom_node_id, 22);
            assert_eq!(cache.refs["@e1"].index, 0);
            assert_eq!(cache.baseline.order, vec![11, 22]);
        }

        // 命中后继续完整采集，仍沿用原引用并正确输出 updated。
        let (mut rows, refs) = sample(&[(11, "新甲"), (22, "乙")]);
        let mut next = controls_result(2, 2, None);
        next["tree"] = rows["tree"].take();
        let changed = commit(&state, "tab-1", url, refs, &req, json!(123.5), next).await;
        assert_eq!(changed["delta"]["generation"], json!(3));
        assert_eq!(changed["delta"]["changed"], json!(1));
        assert_eq!(changed["tree"][0]["ref"], json!("@e1"));
        assert_eq!(changed["tree"][0]["change"], json!("updated"));
    }

    #[tokio::test]
    async fn unchanged_rejects_mismatched_cache_scope_or_page() {
        let state = test_state();
        let req = controls_req(true);
        let url = "https://example.test/orders".to_string();
        let (mut rows, refs) = sample(&[(7, "保存")]);
        let mut first = controls_result(1, 1, None);
        first["tree"] = rows["tree"].take();
        commit(&state, "tab-1", url.clone(), refs, &req, json!(9.5), first).await;

        let hit = || controls_result(1, 1, Some(json!([])));
        assert!(
            commit_unchanged(&state, "missing", url.clone(), &req, json!(9.5), hit())
                .await
                .is_none()
        );
        assert!(commit_unchanged(
            &state,
            "tab-1",
            "https://example.test/other".to_string(),
            &req,
            json!(9.5),
            hit()
        )
        .await
        .is_none());
        assert!(
            commit_unchanged(&state, "tab-1", url.clone(), &req, json!(10.5), hit())
                .await
                .is_none()
        );
        let non_diff = controls_req(false);
        assert!(
            commit_unchanged(&state, "tab-1", url.clone(), &non_diff, json!(9.5), hit())
                .await
                .is_none()
        );
        let other_offset: SnapshotRequest =
            serde_json::from_value(json!({"controls": true, "diff": true, "offset": 1})).unwrap();
        assert!(commit_unchanged(
            &state,
            "tab-1",
            url.clone(),
            &other_offset,
            json!(9.5),
            hit()
        )
        .await
        .is_none());
        assert!(commit_unchanged(
            &state,
            "tab-1",
            url.clone(),
            &req,
            json!(9.5),
            controls_result(2, 1, Some(json!([])))
        )
        .await
        .is_none());
        let mut wrong_scope = controls_result(1, 1, Some(json!([])));
        wrong_scope["scope"] = json!("viewport");
        assert!(
            commit_unchanged(&state, "tab-1", url, &req, json!(9.5), wrong_scope)
                .await
                .is_none()
        );

        let driver = state.driver.lock().await;
        let cache = driver.snapshots.get("tab-1").unwrap();
        assert_eq!(cache.generation, 1);
        assert_eq!(cache.refs["@e1"].backend_dom_node_id, 7);
    }
}
