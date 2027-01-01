#[test]
fn batch_legacy_wire_format_and_new_actions_roundtrip() {
    let legacy = json!([
        {"action":"fill","target":"#name","value":"a"},
        {"action":"click","target":"@e1"},
        {"action":"text","target":"#result"}
    ]);
    let parsed: Vec<BatchStep> = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(json!(parsed), legacy);
    let steps: Vec<BatchStep> = serde_json::from_value(json!([
        {"action":"select","target":"select","value":"abc"},
        {"action":"check","target":"#box"},
        {"action":"press","key":"Enter"},
        {"action":"wait","selector":"#ok","text":"done"},
        {"action":"extract","target":".item","all":true},
        {"action":"assert","target":"#box","checked":true},
        {"action":"scroll","y":500},
        {"action":"hover","target":"#help"},
        {"action":"find","role":"button"},
        {"action":"snapshot","controls":true},
        {"action":"click","target":"#save","ensure":true,"wait_response":"/save","expect_text":"done"}
    ])).unwrap();
    for step in serde_json::from_value::<Vec<BatchStep>>(json!(steps)).unwrap() {
        step.validate().unwrap();
    }
    for invalid in [
        json!({"action":"wait","typo":true}),
        json!({"action":"find","unknown":12}),
        json!({"action":"check","target":"#q","cheked":false}),
    ] {
        assert!(serde_json::from_value::<BatchStep>(invalid).is_err());
    }
}

#[tokio::test]
async fn tracked_batch_survives_disconnect_and_reports_progress_without_reexecution() {
    let state = test_state();
    let mut rx = insert_test_session(&mut *state.driver.lock().await, "b", "p", "1");
    let input = json!({"request_id":"progress","switch_tab_id":"1","step_summary":true,
        "steps":[{"action":"click","target":"#private"},{"action":"assert","text":"ok"},
                 {"action":"click","target":"#never"}]});
    let query = || {
        receipts::query(
            State(state.clone()),
            Json(serde_json::from_value(json!({"request_id":"progress"})).unwrap()),
        )
    };
    assert_eq!(query().await.0["next_action"], "verify_state");
    let client = tokio::spawn(receipts::submit(State(state.clone()), Json(input.clone())));
    answer_command(
        &state,
        &mut rx,
        |_| json!({"result":{"value":{"success":true}}}),
    )
    .await;
    let wire: Value = serde_json::from_str(
        &tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    client.abort();
    assert!(client.await.unwrap_err().is_cancelled());
    let progress = query().await.0;
    assert_eq!(progress["completed"], 1);
    assert_eq!(progress["current_step"], 2);
    assert_eq!(progress["total_steps"], 3);
    assert_eq!(progress["next_action"], "poll_result");
    let duplicate = receipts::submit(State(state.clone()), Json(input.clone()))
        .await
        .0;
    assert_eq!(duplicate, progress);
    let pending = state
        .driver
        .lock()
        .await
        .pending
        .remove(wire["id"].as_str().unwrap())
        .unwrap();
    pending
        .tx
        .send(Ok(ExecResult {
            data: Some(json!({"result":{"value":{"error":"assert failed"}}})),
            result: None,
            closed: None,
            new_tabs: None,
        }))
        .unwrap();
    let saved = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let result = query().await.0;
            if result["status"] != "running" {
                break result;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(saved["status"], "failed");
    assert_eq!(saved["completed"], 1);
    assert_eq!(saved["failed_step"], 2);
    assert_eq!(
        saved["step_summary"],
        json!([
            {"step":1,"action":"click","status":"completed"},
            {"step":2,"action":"assert","status":"failed"},
            {"step":3,"action":"click","status":"not_executed"}
        ])
    );
    assert_eq!(receipts::submit(State(state), Json(input)).await.0, saved);
    assert!(rx.try_recv().is_err());
}

async fn run_steps(steps: Value, replies: Vec<(&str, Value)>) -> Value {
    let state = test_state();
    let mut rx = insert_test_session(&mut *state.driver.lock().await, "b", "p", "1");
    let req =
        serde_json::from_value(json!({"switch_tab_id":"1","steps":steps,"timeout":1.0})).unwrap();
    let run = batch_actions(State(state.clone()), Json(req));
    let mock = async {
        for (expected, mut result) in replies {
            let wire: Value = serde_json::from_str(
                &tokio::time::timeout(Duration::from_secs(2), rx.recv())
                    .await
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            let cmd: Value = serde_json::from_str(wire["code"].as_str().unwrap()).unwrap();
            assert_eq!(cmd["tabId"], 1);
            assert_eq!(
                cmd["phase"]
                    .as_str()
                    .unwrap_or(cmd["cmd"].as_str().unwrap()),
                expected
            );
            if expected == "arm" && result.is_null() {
                result = json!({"armed":cmd["id"]});
            }
            let pending = state
                .driver
                .lock()
                .await
                .pending
                .remove(wire["id"].as_str().unwrap())
                .unwrap();
            pending
                .tx
                .send(Ok(ExecResult {
                    data: Some(result),
                    result: None,
                    closed: None,
                    new_tabs: None,
                }))
                .unwrap();
        }
    };
    let (Json(outcome), _) = tokio::join!(run, mock);
    assert!(rx.try_recv().is_err(), "unexpected additional command");
    outcome
}

#[tokio::test]
async fn batch_validates_before_writing_and_stops_at_failed_assertion() {
    let click = json!({"action":"click","target":"#save"});
    let result = run_steps(
        json!([click,{"action":"wait","url":"x","js":"true"}]),
        vec![],
    )
    .await;
    assert_eq!(result["failed_step"], 2);
    assert_eq!(result["completed"], 0);
    assert_eq!(result["step_execution"], "not_executed");
    assert_eq!(result["retryable"], true);
    assert_eq!(result["next_action"], "fix_request");
    let result = run_steps(
        json!([click,{"action":"assert","text":"ok"},click]),
        vec![
            ("cdp", json!({"result":{"value":{"success":true}}})),
            ("cdp", json!({"result":{"value":{"error":"assert failed"}}})),
        ],
    )
    .await;
    assert_eq!(result["failed_step"], 2);
    assert_eq!(result["completed"], 1);
    assert_eq!(result["step_execution"], "unknown");
    assert_eq!(result["retryable"], false);
    assert_eq!(result["next_action"], "verify_state");
    assert_eq!(result["error"], "assert failed");
}

#[tokio::test]
async fn click_arms_text_before_trigger_and_rejects_unmatched_text() {
    for matched in [true, false] {
        let result = run_steps(
            json!([{"action":"click","target":"#save","expect_text":"saved"}]),
            vec![
                ("cdp", json!({"result":{"value":true}})),
                ("cdp", json!({"result":{"value":{"success":true}}})),
                (
                    "cdp",
                    json!({"result":{"value":{"matched":matched,"value":matched}}}),
                ),
            ],
        )
        .await;
        assert_eq!(result["ok"], matched, "{result}");
        if matched {
            assert_eq!(result["result"]["last"]["expected_text"], "saved");
        } else {
            assert!(result["error"].as_str().unwrap().contains("click executed"));
        }
    }
}

#[tokio::test]
async fn wait_route_observes_url_in_selected_session() {
    let state = test_state();
    let mut rx = insert_test_session(&mut *state.driver.lock().await, "b", "p", "1");
    let req =
        serde_json::from_value(json!({"switch_tab_id":"1","condition":{"url":"/done"}})).unwrap();
    let mock = async {
        let wire: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        let cmd: Value = serde_json::from_str(wire["code"].as_str().unwrap()).unwrap();
        assert_eq!(cmd["method"], "Runtime.evaluate");
        assert_eq!(cmd["params"]["awaitPromise"], true);
        assert!(cmd["params"]["expression"]
            .as_str()
            .unwrap()
            .contains("location.href.includes(\"/done\")"));
        let pending = state
            .driver
            .lock()
            .await
            .pending
            .remove(wire["id"].as_str().unwrap())
            .unwrap();
        pending
            .tx
            .send(Ok(ExecResult {
                data: Some(
                    json!({"result":{"value":{"matched":true,"value":"https://example.com/done"}}}),
                ),
                result: None,
                closed: None,
                new_tabs: None,
            }))
            .unwrap();
    };
    let (Json(result), _) = tokio::join!(actions::wait(State(state.clone()), Json(req)), mock);
    assert_eq!(result["result"]["value"], "https://example.com/done");
}

#[tokio::test]
async fn batch_requires_arm_ack_before_click_and_checks_status() {
    let steps = json!([{"action":"click","target":"#save","wait_response":"/save"}]);
    let result = run_steps(steps.clone(), vec![("arm", json!({}))]).await;
    assert_eq!(result["ok"], false);
    assert_eq!(result["step_execution"], "not_executed");
    assert_eq!(result["next_action"], "check_listener");
    assert_eq!(result["retryable"], true);
    let result = run_steps(
        steps.clone(),
        vec![
            ("arm", Value::Null),
            ("cdp", json!({})),
            ("cancel", json!({})),
        ],
    )
    .await;
    assert_eq!(result["ok"], false);
    assert_eq!(result["step_execution"], "unknown");
    assert_eq!(result["retryable"], false);
    for status in [201, 500] {
        let result = run_steps(
            steps.clone(),
            vec![
                ("arm", Value::Null),
                ("cdp", json!({"result":{"value":{"success":true}}})),
                ("take", json!({"response":{"status":status,"url":"/save"}})),
            ],
        )
        .await;
        assert_eq!(result["ok"], status == 201, "{result}");
        if status == 201 {
            assert_eq!(result["result"]["last"]["response"]["status"], status);
        } else {
            assert!(result["error"].as_str().unwrap().contains("500"));
        }
    }
}

async fn answer_command(
    state: &AppState,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
    reply: impl FnOnce(&Value) -> Value,
) -> Value {
    let wire: Value = serde_json::from_str(
        &tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let cmd: Value = serde_json::from_str(wire["code"].as_str().unwrap()).unwrap();
    let pending = state
        .driver
        .lock()
        .await
        .pending
        .remove(wire["id"].as_str().unwrap())
        .unwrap();
    pending
        .tx
        .send(Ok(ExecResult {
            data: Some(reply(&cmd)),
            result: None,
            closed: None,
            new_tabs: None,
        }))
        .unwrap();
    cmd
}

#[tokio::test]
async fn batch_rejects_invalid_click_checks_before_clicking() {
    for step in [
        json!({"action":"click","target":"#save","expect_json":{"ok":true}}),
        json!({"action":"click","target":"#save","wait_response":"/save","expect_json":[]}),
        json!({"action":"click","target":"#save","wait_url":""}),
    ] {
        let result = run_steps(json!([step]), vec![]).await;
        assert_eq!(result["ok"], false, "{result}");
        assert_eq!(result["failed_step"], 1);
        assert_eq!(result["completed"], 0);
    }
}

#[tokio::test]
async fn locator_failure_distinguishes_current_step_from_whole_batch() {
    let click = json!({"action":"click","target":".item","deep":true});
    let miss = json!({"result":{"value":{"locatorMiss":3}}});
    let result = run_steps(json!([click]), vec![("cdp", miss.clone())]).await;
    assert_eq!(result["matched"], 3);
    assert_eq!(result["error_code"], "LOCATOR_AMBIGUOUS");
    assert_eq!(result["step_execution"], "not_executed");
    assert_eq!(result["next_action"], "refine_locator");
    assert_eq!(result["retryable"], true);

    let result = run_steps(
        json!([{"action":"click","target":"#save"},click]),
        vec![
            ("cdp", json!({"result":{"value":{"success":true}}})),
            ("cdp", miss),
        ],
    )
    .await;
    assert_eq!(result["completed"], 1);
    assert_eq!(result["step_execution"], "not_executed");
    assert_eq!(result["next_action"], "verify_state");
    assert_eq!(result["retryable"], false);

    let absent = json!({"result":{"value":{"locatorMiss":0}}});
    let result = run_steps(
        json!([{"action":"click","target":"#missing"}]),
        vec![("cdp", absent)],
    )
    .await;
    assert_eq!(result["error_code"], "LOCATOR_NOT_FOUND");
    assert_eq!(result["matched"], 0);
    assert_eq!(result["step_execution"], "not_executed");
}

#[tokio::test]
async fn batch_deadline_remembers_click_while_waiting_for_verification() {
    let state = test_state();
    let mut rx = insert_test_session(&mut *state.driver.lock().await, "b", "p", "1");
    let req = serde_json::from_value(json!({
        "switch_tab_id":"1","timeout":0.25,
        "steps":[{"action":"click","target":"#save","wait_response":"/save","wait_timeout":2.0}]
    }))
    .unwrap();
    let run = batch_actions(State(state.clone()), Json(req));
    let mock = async {
        answer_command(&state, &mut rx, |cmd| json!({"armed":cmd["id"]})).await;
        answer_command(&state, &mut rx, |_| {
            json!({"result":{"value":{"success":true}}})
        })
        .await;
        // 已收到校验请求，故意不应答，触发整批截止时间。
        let wire = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let msg: Value = serde_json::from_str(&wire).unwrap();
        let cmd: Value = serde_json::from_str(msg["code"].as_str().unwrap()).unwrap();
        assert_eq!(cmd["phase"], "take");
    };
    let (Json(result), _) = tokio::join!(run, mock);
    assert_eq!(result["error_code"], "CLICK_VERIFICATION_FAILED");
    assert_eq!(result["executed"], true);
    assert_eq!(result["step_execution"], "executed");
    assert_eq!(result["retryable"], false);
    assert_eq!(result["next_action"], "verify_state");
}
#[tokio::test]
async fn click_expect_json_passes_expected_and_reports_mismatch_explicitly() {
    let state = test_state();
    let mut rx = insert_test_session(&mut *state.driver.lock().await, "b", "p", "1");
    let req = serde_json::from_value(json!({
        "switch_tab_id":"1","timeout":2.0,
        "steps":[{"action":"click","target":"#save","wait_response":"/save","expect_json":{"ok":true},"wait_timeout":1.0}]
    }))
    .unwrap();
    let run = batch_actions(State(state.clone()), Json(req));
    let mock = async {
        let arm = answer_command(&state, &mut rx, |cmd| json!({"armed": cmd["id"]})).await;
        assert_eq!(arm["cmd"], "networkWait");
        assert_eq!(arm["phase"], "arm");
        assert_eq!(arm["expectJson"], json!({"ok": true}));
        let click = answer_command(&state, &mut rx, |_| {
            json!({"result":{"value":{"success":true}}})
        })
        .await;
        assert_eq!(click["cmd"], "cdp");
        let take = answer_command(&state, &mut rx, |_| {
            json!({
                "ok":false,
                "error":"expect-json: field \"ok\" does not match",
                "response":{"requestId":"r","url":"/save","status":200,"resourceType":"Fetch"}
            })
        })
        .await;
        assert_eq!(take["cmd"], "networkWait");
        assert_eq!(take["phase"], "take");
        assert!(take.get("expectJson").is_none());
    };
    let (Json(outcome), _) = tokio::join!(run, mock);
    assert_eq!(outcome["ok"], false);
    let error = outcome["error"].as_str().unwrap();
    assert_eq!(outcome["error_code"],"CLICK_VERIFICATION_FAILED");
    assert_eq!(outcome["executed"],true);
    assert_eq!(outcome["retryable"],false);
    assert_eq!(outcome["step_execution"], "executed");
    assert_eq!(outcome["next_action"], "verify_state");
    assert!(error.contains("click executed"), "{error}");
    assert!(error.contains("expect-json"), "{error}");
    assert!(error.contains("does not match"), "{error}");
    assert!(!error.contains("body-only"), "{error}");
}

#[tokio::test]
async fn click_expect_json_success_keeps_metadata_without_body() {
    let state = test_state();
    let mut rx = insert_test_session(&mut *state.driver.lock().await, "b", "p", "1");
    let req = serde_json::from_value(json!({
        "switch_tab_id":"1","timeout":2.0,
        "steps":[{"action":"click","target":"#save","wait_response":"/save","expect_json":{"ok":true},"wait_timeout":1.0}]
    }))
    .unwrap();
    let run = batch_actions(State(state.clone()), Json(req));
    let mock = async {
        answer_command(&state, &mut rx, |cmd| {
            assert_eq!(cmd["fresh"], json!(true));
            assert_eq!(cmd["url"], "/save");
            json!({"armed": cmd["id"]})
        }).await;
        answer_command(&state, &mut rx, |_| {
            json!({"result":{"value":{"success":true}}})
        })
        .await;
        answer_command(&state, &mut rx, |_| {
            json!({"ok":true,"response":{"requestId":"r","url":"/save","status":200,"resourceType":"Fetch"}})
        })
        .await;
    };
    let (Json(outcome), _) = tokio::join!(run, mock);
    assert_eq!(outcome["ok"], true, "{outcome}");
    let last = &outcome["result"]["last"];
    assert_eq!(last["response"]["status"], 200);
    assert_eq!(last["expected_json"], json!({"ok": true}));
    assert!(last["response"].get("body").is_none());
}

#[tokio::test]
async fn click_wait_new_tab_arms_before_click_and_keeps_default_session() {
    let state = test_state();
    let mut rx = insert_test_session(&mut *state.driver.lock().await, "b", "p", "1");
    let original = state.driver.lock().await.sessions.keys().next().unwrap().clone();
    let req = serde_json::from_value(json!({
        "switch_tab_id":"1","timeout":2.0,
        "steps":[{"action":"click","target":"#open","wait_new_tab":true,"wait_url":"/done","wait_timeout":1.0}]
    }))
    .unwrap();
    let run = batch_actions(State(state.clone()), Json(req));
    let mock = async {
        let arm = answer_command(&state, &mut rx, |cmd| json!({"armed": cmd["id"]})).await;
        assert_eq!(arm["cmd"], "tabWait");
        assert_eq!(arm["phase"], "arm");
        assert_eq!(arm["kind"], "newTab");
        assert_eq!(arm["url"], "/done");
        assert_eq!(arm["tabId"], 1);
        let click = answer_command(&state, &mut rx, |_| {
            json!({"result":{"value":{"success":true}}})
        })
        .await;
        assert_eq!(click["method"], "Runtime.evaluate");
        assert_eq!(click["params"]["userGesture"], true);
        let take = answer_command(&state, &mut rx, |_| {
            json!({"ok":true,"tab":{"id":7,"url":"https://example.com/done","title":"Done","windowId":3,"openerTabId":1}})
        })
        .await;
        assert_eq!(take["cmd"], "tabWait");
        assert_eq!(take["phase"], "take");
    };
    let (Json(outcome), _) = tokio::join!(run, mock);
    assert_eq!(outcome["ok"], true, "{outcome}");
    let last = &outcome["result"]["last"];
    assert_eq!(last["url"], "https://example.com/done");
    assert_eq!(last["new_tab"]["id"], 7);
    assert_eq!(last["new_tab"]["tab_id"], "7");
    assert_eq!(last["new_tab"]["session_key"], "b:p:7");
    assert_eq!(last["new_tab"]["opener_tab_id"], 1);
    let driver = state.driver.lock().await;
    assert_eq!(driver.default_session_key.as_deref(), Some(original.as_str()));
    assert!(!driver.sessions.contains_key("b:p:7"));
}

#[tokio::test]
async fn click_wait_url_uses_url_waiter_for_current_tab() {
    let state = test_state();
    let mut rx = insert_test_session(&mut *state.driver.lock().await, "b", "p", "1");
    let req = serde_json::from_value(json!({
        "switch_tab_id":"1","timeout":2.0,
        "steps":[{"action":"click","target":"#go","wait_url":"/done","wait_timeout":1.0}]
    }))
    .unwrap();
    let run = batch_actions(State(state.clone()), Json(req));
    let mock = async {
        let arm = answer_command(&state, &mut rx, |cmd| json!({"armed": cmd["id"]})).await;
        assert_eq!(arm["cmd"], "tabWait");
        assert_eq!(arm["kind"], "url");
        assert_eq!(arm["url"], "/done");
        answer_command(&state, &mut rx, |_| {
            json!({"result":{"value":{"success":true}}})
        })
        .await;
        let take = answer_command(&state, &mut rx, |_| {
            json!({"ok":true,"tab":{"id":1,"url":"https://example.com/done","title":"Done"}})
        })
        .await;
        assert_eq!(take["cmd"], "tabWait");
    };
    let (Json(outcome), _) = tokio::join!(run, mock);
    assert_eq!(outcome["ok"], true, "{outcome}");
    assert_eq!(
        outcome["result"]["last"]["url"],
        "https://example.com/done"
    );
    assert!(outcome["result"]["last"].get("new_tab").is_none());
}
