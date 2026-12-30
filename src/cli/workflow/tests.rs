use super::*;

fn row(browser: &str, id: &str) -> TabInfo {
    serde_json::from_value(
        json!({"id":id,"tab_id":id,"browser_id":browser,"profile_id":"p",
        "session_key": make_session_key(browser,"p",id)}),
    )
    .unwrap()
}

#[test]
fn ownership_requires_a_new_key_from_the_executor_profile() {
    let before = [row("a", "1"), row("b", "2")];
    let mut result = json!({"opened_session_key":"a:p:2","opened_tab_id":"2",
        "metadata":{"executor":{"session_key":"a:p:1"}}});
    assert_eq!(new_key(&before, &result).unwrap(), "a:p:2");
    for key in ["b:p:2", "a:q:2", "a:p:3", "2", ""] {
        result["opened_session_key"] = json!(key);
        assert!(new_key(&before, &result).is_err());
    }
    result["opened_session_key"] = json!("a:p:1");
    result["opened_tab_id"] = json!("1");
    assert!(new_key(&before, &result).is_err());
    result["metadata"] = Value::Null;
    assert!(new_key(&before, &result).is_err());
}

#[test]
fn no_fallback_on_missing_or_ambiguous_tabs() {
    let rows = [row("a", "1"), row("b", "1")];
    assert!(resolve(&rows, None).is_err());
    assert!(resolve(&rows, Some("1")).is_err());
    assert!(resolve(&rows, Some("x:p:1")).is_err());
    assert!(resolve(&[], None).is_err());
    assert_eq!(resolve(&rows, Some("b:p:1")).unwrap(), "b:p:1");
    assert_eq!(resolve(&rows[..1], Some("1")).unwrap(), "a:p:1");
    let mut forged = row("x", "1");
    forged.session_key = "a:p:1".into();
    assert!(!verified(&forged));
}

#[test]
fn extension_messages_and_unsafe_paths_are_rejected() {
    for name in ["..", "a/b", "\\tmp", "", "a.json", "a:b"] {
        assert!(!valid_name(name));
    }
    assert!(check_script("\n {\"cmd\":\"closeTab\",\"tabId\":1}").is_err());
    assert!(check_script("return document.title").is_ok());
    let mut response = json!({"result":{"newTabs":[{"title":"other"}],"js_return":1}});
    strip_new_tabs(&mut response);
    assert_eq!(response, json!({"result":{"js_return":1}}));
}

#[test]
fn task_cli_and_parallel_limits() {
    use clap::CommandFactory;
    Cli::command().debug_assert();
    for argv in [
        "cli --task a open https://example.org",
        "cli task finish a --close",
        "cli record start name --task a --tab b:p:1",
        "cli record start name --task a --tab b:p:1 --manual --timeout 30",
        "cli workflow run w --task a --request-id req-1 --param q=test",
        "cli workflow run w --task a --param q=test",
        "cli scan --parallel --task a",
        "cli scan --tab 1,2 --tab 3 --parallel 2",
        "cli search-tabs q --task a",
    ] {
        Cli::try_parse_from(argv.split_whitespace()).unwrap();
    }
    for count in ["0", "17"] {
        assert!(Cli::try_parse_from(["cli", "scan", "--parallel", count]).is_err());
    }
    assert!(matches!(
        Cli::try_parse_from(["cli", "task", "finish", "demo"])
            .unwrap()
            .command,
        CommandKind::Task(TaskAction::Finish { close: false, .. })
    ));
    let default_record = Cli::try_parse_from(["cli", "record", "start", "demo", "--task", "a"])
        .unwrap()
        .command;
    assert!(matches!(
        default_record,
        CommandKind::Record(RecordAction::Start {
            manual: false,
            timeout: None,
            ..
        })
    ));
    let manual_record = Cli::try_parse_from([
        "cli",
        "record",
        "start",
        "demo",
        "--task",
        "a",
        "--manual",
        "--timeout",
        "30",
    ])
    .unwrap()
    .command;
    assert!(matches!(
        manual_record,
        CommandKind::Record(RecordAction::Start {
            manual: true,
            timeout: Some(timeout),
            ..
        }) if timeout == 30.
    ));
    let workflow_run = Cli::try_parse_from([
        "cli",
        "workflow",
        "run",
        "w",
        "--task",
        "a",
        "--request-id",
        "req-1",
    ])
    .unwrap()
    .command;
    assert!(matches!(
        workflow_run,
        CommandKind::Workflow(WorkflowAction::Run { request_id: Some(id), .. }) if id == "req-1"
    ));
}
