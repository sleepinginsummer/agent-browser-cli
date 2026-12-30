use super::*;

// 只有扩展确认同一文档、同一版本且未过期时才允许使用此副本。
#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<String, Arc<Entry>>,
}

struct Entry {
    id: String,
    nodes: Arc<Vec<AxNode>>,
}

pub(super) async fn fetch(
    state: &AppState,
    session_key: &str,
    timeout: Duration,
    fresh: bool,
    max_age: Option<u32>,
    depth: Option<u32>,
) -> Result<(Arc<Vec<AxNode>>, bool)> {
    // 旧扩展忽略 snapshotAX，返回原始 nodes。自定义参数不能透传给 CDP。
    let tab_id = session_tab_id(state, session_key).await?;
    let compact = std::env::var("AGENT_BROWSER_CLI_AX_COMPACT").as_deref() != Ok("0");
    let ttl = max_age.unwrap_or(2000).clamp(1, 30000);
    // 局部深度快照不参与完整树缓存，避免浅层树与完整树串用。
    let cacheable = compact && !fresh && depth.is_none();
    // 保存本次请求的副本，防止另一并发请求替换缓存后版本与内容错配。
    let previous = if cacheable {
        state
            .ax_cache
            .lock()
            .await
            .entries
            .get(session_key)
            .cloned()
    } else {
        None
    };
    let params = match depth {
        Some(d) => json!({ "depth": d }),
        None => json!({}),
    };
    let script = json!({
        "cmd": "cdp", "tabId": parse_tab_id(&tab_id)?,
        "method": "Accessibility.getFullAXTree", "params": params,
        "snapshotAX": if compact { 1 } else { 0 },
        "fresh": fresh,
        "axMaxAge":ttl, "axKnown":previous.as_ref().map(|entry|&entry.id),
    });
    let response = execute_raw_js_on_tab(state, &script.to_string(), session_key, timeout).await?;
    let reply = response.data.or(response.result).unwrap_or(Value::Null);
    let hit = reply["cacheHit"] == true || reply["data"]["cacheHit"] == true;
    let data = reply.get("data").unwrap_or(&reply);
    let id = data["axId"].as_str().map(str::to_owned);
    if data["unchanged"] == true {
        let matched = previous
            .filter(|entry| hit && id.as_ref() == Some(&entry.id))
            .ok_or_else(|| anyhow!("AX 缓存版本不匹配，请用 snapshot --fresh 重新采集"))?;
        return Ok((matched.nodes.clone(), true));
    }
    let nodes = Arc::new(decode(reply)?);
    if let Some(id) = id.filter(|_| compact && depth.is_none() && nodes.len() <= 30000) {
        let mut cache = state.ax_cache.lock().await;
        if cache.entries.len() < 8 || cache.entries.contains_key(session_key) {
            cache.entries.insert(
                session_key.to_owned(),
                Arc::new(Entry {
                    id: id.clone(),
                    nodes: nodes.clone(),
                }),
            );
            let store = Arc::downgrade(&state.ax_cache);
            let key = session_key.to_owned();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(ttl.into())).await;
                if let Some(store) = store.upgrade() {
                    let mut cache = store.lock().await;
                    if cache.entries.get(&key).is_some_and(|entry| entry.id == id) {
                        cache.entries.remove(&key);
                    }
                }
            });
        }
    }
    Ok((nodes, hit))
}

fn decode(mut reply: Value) -> Result<Vec<AxNode>> {
    match reply.get("ok").and_then(Value::as_bool) {
        Some(false) => {
            return Err(anyhow!(reply["error"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| reply.to_string())))
        }
        Some(true) => reply = reply["data"].take(),
        None => {}
    }
    let nodes = reply
        .get_mut("nodes")
        .map(Value::take)
        .ok_or_else(|| anyhow!("snapshot: CDP response missing nodes"))?;
    Ok(serde_json::from_value(nodes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_and_compact_preserve_postorder_refs_context_and_details() {
        let long = "😀".repeat(170);
        let raw = json!({"nodes": [
            {"nodeId":"root", "role":{"value":"main"}, "childIds":["g", "t"]},
            {"nodeId":"g", "role":{"value":"generic"}, "childIds":["link", "h"]},
            {"nodeId":"link", "role":{"value":"link"}, "backendDOMNodeId":9,
             "childIds":["button"], "name":{"type":"computedString","value":"outer", "sources":[]}},
            {"nodeId":"h", "role":{"value":"heading"}},
            {"nodeId":"button", "role":{"value":"button"}, "backendDOMNodeId":7,
             "name":{"value":long}, "description":{"value":long}, "value":{"type":"boolean","value":false}},
            {"nodeId":"t", "role":{"value":"StaticText"}, "name":{"value":"ignored"}}
        ]});
        let mut compact = raw.clone();
        compact["nodes"].as_array_mut().unwrap().pop();
        compact["nodes"][0]["childIds"] = json!(["g"]);
        compact["nodes"][2]["name"] = json!({"value":"outer"});
        for offset in [0, 1, 2, usize::MAX] {
            let mut old = SnapshotBuilder::new(offset, 1, true);
            let mut new = SnapshotBuilder::new(offset, 1, true);
            let expected = old.build(decode(json!({"ok":true, "data":raw})).unwrap());
            let tree = new.build(decode(compact.clone()).unwrap());
            assert_eq!(tree, expected);
            assert_eq!(json!(new.refs), json!(old.refs));
            assert_eq!(new.refs.len(), 2);
            assert_eq!(new.refs["@e1"].backend_dom_node_id, 7);
            assert_eq!(new.refs["@e1"].description.as_ref(), Some(&long));
            assert_eq!(new.refs["@e2"].index, 1);
            let children = tree[0]["children"].as_array().unwrap();
            assert_eq!(children.last().unwrap()["role"], "heading");
            match offset {
                0 => {
                    assert!(children[0].get("ref").is_none());
                    let button = &children[0]["children"][0];
                    assert_eq!(button["ref"], "@e1");
                    assert_eq!(button["value"], "false");
                    assert_eq!(button["name"], format!("{}...", "😀".repeat(160)));
                    new.refs.get_mut("@e1").unwrap().dom =
                        Some(parse_dom_info_value(&json!({"tag":"BUTTON"})));
                    let enriched = attach_details_to_tree(tree, &new.refs);
                    assert_eq!(enriched[0]["children"][0]["children"][0]["tag"], "BUTTON");
                }
                1 => assert_eq!(children[0]["ref"], "@e2"),
                _ => assert_eq!(children.len(), 1),
            }
        }
    }

    #[test]
    fn rejects_missing_nodes_and_propagates_bridge_errors() {
        assert!(decode(json!({})).is_err());
        assert_eq!(
            decode(json!({"ok":false,"error":"detached"}))
                .unwrap_err()
                .to_string(),
            "detached"
        );
        assert!(decode(json!({"nodes":[]})).unwrap().is_empty());
    }
}
