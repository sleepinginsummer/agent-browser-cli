use super::*;
use server::locator::{semantic, Filters, Options};

#[derive(Debug, Args)]
pub(super) struct FindArgs {
    /// 关键词为不区分大小写的子串。语义字段按归一化空白后精确匹配
    query: Option<String>,
    #[command(flatten)]
    filters: Filters,
    #[arg(long)]
    viewport: bool,
    /// 保存为 NAME，后续用 click locator=NAME 或 fill locator=NAME 值
    #[arg(long)]
    save_locator: Option<String>,
    #[arg(long)]
    compact: bool,
    #[arg(long)]
    max_chars: Option<usize>,
    #[arg(long)]
    pub(super) tab: Option<String>,
    #[arg(long)]
    pub(super) browser: Option<String>,
    #[arg(long)]
    pub(super) profile: Option<String>,
    #[arg(long, default_value_t = 0)]
    offset: usize,
    #[arg(long, default_value_t = 200)]
    limit: usize,
    #[arg(long, default_value_t = 30.0)]
    timeout: f64,
}

pub(super) fn merge(options: &impl serde::Serialize, mut payload: Value) -> Value {
    if let Value::Object(fields) = json!(options) {
        payload.as_object_mut().unwrap().extend(fields);
    }
    payload
}

// Old daemons ignore unknown JSON fields. Never let one silently downgrade a strict action.
pub(super) fn action_path<'a>(path: &'a str, target: &str, options: &Options) -> Result<&'a str> {
    if let Some(name) = target.strip_prefix('@') {
        if !matches!(name.as_bytes(), [b'e' | b'f', b'0'..=b'9', ..]) {
            return Err(anyhow!(
                "未执行操作。@ 仅用于快照引用，命名定位器请写 locator={name}"
            ));
        }
    }
    if target.is_empty() && !options.filters.has_target() {
        return Err(anyhow!("需要目标或语义定位条件"));
    }
    if path == "/mouse-click"
        || !(options.ensure
            || options.filters.active()
            || semantic(target)
            || target.starts_with("locator=")
            || target.starts_with("css="))
    {
        return Ok(path);
    }
    Ok(if path == "/click" {
        "/locator/click"
    } else {
        "/locator/fill"
    })
}

pub(super) fn find(args: FindArgs) -> Result<()> {
    ensure_server()?;
    let response = request(
        "POST",
        "/find",
        Some(merge(
            &args.filters,
            json!({
                "query":args.query, "switch_tab_id":args.tab, "browser":args.browser,
                "profile":args.profile, "viewport":args.viewport, "max_chars":args.max_chars,
                "save_locator":args.save_locator,
                "offset":args.offset, "limit":args.limit, "timeout":args.timeout, "compact":args.compact,
            }),
        )),
        args.timeout,
    )?;
    if response["ok"] != true {
        print_json(response);
    } else if let Some(max) = args.max_chars {
        print!("{}", bounded(response, args.compact, max)?);
    } else if args.compact {
        print!("{}", compact_snapshot(&response["result"]));
    } else {
        print_json(response);
    }
    Ok(())
}

// Measure the actual CLI representation, including escaping, header and continuation.
// Never split a row or emit a continuation that repeats the current offset.
pub(super) fn bounded(mut response: Value, compact: bool, max: usize) -> Result<String> {
    use server::locator::{fit_page, json_size};
    let result = &mut response["result"];
    if compact {
        fit_page(result, max, |page| compact_snapshot(page).chars().count())?;
        Ok(compact_snapshot(result))
    } else {
        fit_page(result, max, json_size)?;
        Ok(format!("{}\n", serde_json::to_string(&response)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn locator_cli() {
        for args in [
            vec![
                "find",
                "--role",
                "button",
                "--name",
                "保存",
                "--root",
                "main",
                "--context",
                "订单 1",
                "--save-locator",
                "order-1",
            ],
            vec!["find", "locator=order-1"],
            vec!["click", "--text", "保存", "--ensure"],
            vec!["fill", "--label", "邮箱", "abc"],
            vec!["fill", "#email", "abc"],
            vec!["snapshot", "--deep", "--max-chars", "500"],
        ] {
            Cli::try_parse_from(std::iter::once("abc").chain(args)).unwrap();
        }
    }
    #[test]
    fn routes_and_diff_safety() {
        let defaults = Options::default();
        assert!(action_path("/click", "@order1006", &defaults)
            .unwrap_err()
            .to_string()
            .contains("locator=order1006"));
        assert_eq!(
            action_path("/click", "button", &defaults).unwrap(),
            "/click"
        );
        assert_eq!(
            action_path("/fill", "label=邮箱", &defaults).unwrap(),
            "/locator/fill"
        );
        assert_eq!(
            action_path("/click", "locator=order-1", &defaults).unwrap(),
            "/locator/click"
        );
        let ensured = Options {
            ensure: true,
            ..Default::default()
        };
        assert_eq!(
            action_path("/click", "@e1", &ensured).unwrap(),
            "/locator/click"
        );
        assert!(Cli::try_parse_from(["abc", "snapshot", "--diff", "--max-chars", "500"]).is_err());
        assert!(Cli::try_parse_from(["abc", "snapshot", "--diff", "--root", "main"]).is_ok());
    }
    #[test]
    fn budget_respects_escaping_and_offset() {
        let input = json!({"ok":true,"result":{"scope":"controls","tab_id":1,"title":"测", "tree":[{"ref":"@e3","name":"🙂\n测"},{"ref":"@e4","name":"长".repeat(100)}], "pagination":{"offset":2,"returned":2,"has_more":false,"next_offset":null}}});
        let compact = bounded(input.clone(), true, 70).unwrap();
        assert!(
            compact.contains("@e3") && compact.contains("--offset 3") && !compact.contains("@e4")
        );
        let output = bounded(input.clone(), false, 225).unwrap();
        let value: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value["result"]["pagination"]["next_offset"], 3);
        assert!(bounded(input, true, 1).is_err());
    }
}
