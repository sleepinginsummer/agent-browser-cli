use super::Cli;
use clap::error::{Error, ErrorKind};
use clap::{Command, CommandFactory, FromArgMatches, Parser};
use std::ffi::OsString;
use std::io::Read;

pub(super) const EXEC_STDIN_MAX_BYTES: usize = 1024 * 1024;

pub(super) const LONG_ALIASES: &[(&str, &[&str])] = &[
    ("tab", &["tab-id"]),
    ("browser", &["browser-id"]),
    ("profile", &["profile-id"]),
    ("out", &["output"]),
    ("full-page", &["fullpage"]),
    ("max-chars", &["max-length"]),
    ("file", &["script-file"]),
    ("text-only", &["text"]),
];

fn err(kind: ErrorKind, message: impl Into<String>) -> Error {
    Error::raw(kind, message.into())
}

// 只输出参数名和用法，避免把脚本、输入值或整页帮助写到错误日志里。
pub(super) fn diagnostic(error: &Error) -> serde_json::Value {
    use clap::error::ContextKind::{InvalidArg, InvalidSubcommand, InvalidValue, PriorArg, Usage};
    let context = |key| error.get(key).map(ToString::to_string).unwrap_or_default();
    let arg = context(InvalidArg);
    let prior = context(PriorArg);
    let usage = context(Usage);
    let (code, message) = match error.kind() {
        ErrorKind::UnknownArgument if arg.starts_with('-') => ("UNKNOWN_OPTION", "未知选项"),
        ErrorKind::UnknownArgument => ("UNEXPECTED_ARG", "多余的位置参数"),
        ErrorKind::InvalidSubcommand => ("UNKNOWN_COMMAND", "未知命令"),
        ErrorKind::ArgumentConflict if arg.is_empty() => {
            ("AMBIGUOUS_ARGS", "参数有歧义，请把命令放在选项前")
        }
        ErrorKind::ArgumentConflict => ("CONFLICTING_OPTIONS", "参数重复或冲突"),
        ErrorKind::MissingRequiredArgument
        | ErrorKind::MissingSubcommand
        | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            ("MISSING_ARG", "缺少参数或子命令")
        }
        ErrorKind::InvalidValue if context(InvalidValue).is_empty() => {
            ("MISSING_ARG", "缺少参数值")
        }
        _ => ("INVALID_ARG", "参数无效"),
    };
    let mut names = Vec::new();
    for field in [&arg, &prior, &context(InvalidSubcommand)] {
        let name = field.split(['=', ' ', '\n']).next().unwrap_or_default();
        if !name.is_empty()
            && name.len() <= 64
            && (name.starts_with('-') || name.starts_with('<') || code == "UNKNOWN_COMMAND")
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_<>".contains(c))
        {
            names.push(name.to_owned());
        }
    }
    let hint = usage
        .lines()
        .next()
        .map(|s| s.trim_start_matches("Usage: "))
        .unwrap_or_else(|| {
            if arg.starts_with("--") && arg.contains(" <") {
                &arg
            } else {
                "agent-browser-cli --help"
            }
        });
    serde_json::json!({"ok":false,"error_code":code,"error":message,"args":names,"usage":hint})
}

fn command_with_aliases() -> Command {
    fn apply(cmd: Command) -> Command {
        let name = cmd.get_name().to_string();
        cmd.mut_args(|arg| {
            let Some(long) = arg.get_long() else {
                return arg;
            };
            if (long == "file" && name != "exec") || (long == "text-only" && name != "scan") {
                return arg;
            }
            let Some((_, aliases)) = LONG_ALIASES.iter().find(|(key, _)| *key == long) else {
                return arg;
            };
            aliases.iter().fold(arg, |arg, alias| arg.alias(*alias))
        })
        .mut_subcommands(apply)
    }
    apply(Cli::command())
}

// 按候选命令自己的选项定义消费值。保留命令后的原始参数和 -- 边界，
// 由 clap 统一校验重复项、互斥项和类型。只有原生解析失败才遍历命令树。
fn reorder_candidates(raw: &[OsString], root: &Command) -> Vec<Vec<OsString>> {
    fn candidate(raw: &[OsString], root: &Command, path: &[&Command]) -> Option<Vec<OsString>> {
        let leaf = *path.last()?;
        let mut args = raw.iter().skip(1).peekable();
        let mut out = vec![raw.first()?.clone()];
        let mut options = Vec::new();
        for cmd in path {
            loop {
                let token = args.next()?;
                let text = token.to_str()?;
                if text == cmd.get_name() || cmd.get_all_aliases().any(|alias| alias == text) {
                    out.push(token.clone());
                    break;
                }
                let long = text.strip_prefix("--")?;
                if long.is_empty() {
                    return None;
                }
                let (name, inline) = long
                    .split_once('=')
                    .map_or((long, false), |(name, _)| (name, true));
                let Some(arg) = leaf
                    .get_arguments()
                    .chain(root.get_arguments().filter(|a| a.is_global_set()))
                    .find(|a| {
                        a.get_long() == Some(name)
                            || a.get_aliases()
                                .is_some_and(|aliases| aliases.contains(&name))
                    })
                else {
                    // 交给目标子命令报告未知项，避免把排在前面的合法选项误报为未知。
                    options.push(token.clone());
                    continue;
                };
                options.push(token.clone());
                if inline || !arg.get_action().takes_values() {
                    continue;
                }
                // scan 的 --parallel 可省略并发数。
                if arg.get_num_args().is_some_and(|n| n.min_values() == 0) {
                    let next = args.peek()?.to_str()?;
                    if next.starts_with('-')
                        || next == cmd.get_name()
                        || cmd.get_all_aliases().any(|alias| alias == next)
                    {
                        continue;
                    }
                }
                let value = args.next()?;
                if value == "--" {
                    return None;
                }
                options.push(value.clone());
            }
        }
        out.extend(options);
        out.extend(args.cloned());
        Some(out)
    }
    fn visit<'a>(
        raw: &[OsString],
        root: &'a Command,
        cmd: &'a Command,
        path: &mut Vec<&'a Command>,
        out: &mut Vec<Vec<OsString>>,
    ) {
        if cmd.get_subcommands().next().is_none() {
            if let Some(args) = candidate(raw, root, path) {
                out.push(args);
            }
        } else {
            for sub in cmd.get_subcommands() {
                path.push(sub);
                visit(raw, root, sub, path, out);
                path.pop();
            }
        }
    }
    let mut out = Vec::new();
    visit(raw, root, root, &mut Vec::new(), &mut out);
    out
}

pub(super) fn parse_from<I, T>(itr: I) -> Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let raw: Vec<OsString> = itr.into_iter().map(Into::into).collect();
    match <Cli as Parser>::try_parse_from(raw.iter().map(|token| token.as_os_str())) {
        Ok(cli) => Ok(cli),
        Err(native) => {
            if matches!(
                native.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                return Err(native);
            }
            let command = command_with_aliases();
            let candidates = reorder_candidates(&raw, &command);
            if candidates.is_empty() {
                let matches = command.try_get_matches_from(raw)?;
                return Cli::from_arg_matches(&matches);
            }
            let mut parsed = Vec::new();
            let mut last_error = None;
            for candidate in candidates {
                match command
                    .clone()
                    .try_get_matches_from(candidate)
                    .and_then(|matches| Cli::from_arg_matches(&matches))
                {
                    Ok(cli) => parsed.push(cli),
                    Err(error) => last_error = Some(error),
                }
            }
            match parsed.len() {
                1 => Ok(parsed.remove(0)),
                0 => Err(last_error.unwrap_or_else(|| err(ErrorKind::InvalidValue, "参数无效"))),
                _ => Err(err(ErrorKind::ArgumentConflict, "命令或参数存在歧义")),
            }
        }
    }
}

pub(super) fn read_stdin_limited(reader: impl Read, max: usize) -> anyhow::Result<String> {
    let mut buffer = Vec::new();
    reader
        .take((max as u64).saturating_add(1))
        .read_to_end(&mut buffer)?;
    if buffer.len() > max {
        anyhow::bail!("exec --stdin 输入超过 {max} 字节上限");
    }
    String::from_utf8(buffer).map_err(|_| anyhow::anyhow!("exec --stdin 输入不是有效 UTF-8"))
}

impl Cli {
    pub fn try_parse_from<I, T>(itr: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        parse_from(itr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn parses(args: &[&str]) -> bool {
        Cli::try_parse_from(args.iter().copied()).is_ok()
    }

    fn same(left: &[&str], right: &[&str]) -> bool {
        let left = Cli::try_parse_from(left.iter().copied()).unwrap();
        let right = Cli::try_parse_from(right.iter().copied()).unwrap();
        format!("{left:?}") == format!("{right:?}")
    }

    #[test]
    fn leading_options_reorder_from_clap_schema() {
        for (actual, canonical) in [
            (
                &["cli", "--tab", "12", "exec", "return 1"][..],
                &["cli", "exec", "--tab", "12", "return 1"][..],
            ),
            (
                &["cli", "network", "--tab", "12", "list"][..],
                &["cli", "network", "list", "--tab", "12"][..],
            ),
            (
                &["cli", "--filter", "api", "network", "list"][..],
                &["cli", "network", "list", "--filter", "api"][..],
            ),
            (
                &["cli", "--profile", "work", "tabs"][..],
                &["cli", "tabs", "--profile", "work"][..],
            ),
            (
                &["cli", "--timeout", "5", "snapshot"][..],
                &["cli", "snapshot", "--timeout", "5"][..],
            ),
            (
                &["cli", "--tab=12", "exec", "return 1"][..],
                &["cli", "exec", "--tab", "12", "return 1"][..],
            ),
            (
                &["cli", "--tab", "12", "network", "--filter", "api", "list"][..],
                &["cli", "network", "list", "--tab", "12", "--filter", "api"][..],
            ),
            (
                &["cli", "--parallel", "scan", "--tab", "12"][..],
                &["cli", "scan", "--parallel", "--tab", "12"][..],
            ),
            (
                &["cli", "--parallel", "2", "scan", "--tab", "12"][..],
                &["cli", "scan", "--parallel", "2", "--tab", "12"][..],
            ),
        ] {
            assert!(same(actual, canonical), "{actual:?}");
        }
    }

    #[test]
    fn short_parse_errors_hide_argument_values() {
        for (argv, code, option) in [
            (
                vec!["cli", "--profile", "work", "--bad=PRIVATE", "tabs"],
                "UNKNOWN_OPTION",
                "--bad",
            ),
            (vec!["cli", "exec", "--file"], "MISSING_ARG", "--file"),
            (
                vec!["cli", "exec", "--timeout", "PRIVATE"],
                "INVALID_ARG",
                "--timeout",
            ),
            (
                vec!["cli", "scan", "--all", "--tab", "PRIVATE"],
                "CONFLICTING_OPTIONS",
                "--all",
            ),
        ] {
            let error = Cli::try_parse_from(argv).unwrap_err();
            let result = super::diagnostic(&error);
            assert_eq!(result["error_code"], code, "{result}");
            assert_eq!(result["args"][0], option, "{result}");
            assert!(!result.to_string().contains("PRIVATE"));
        }
    }
    #[test]
    fn safe_aliases_version_and_scan_tabs() {
        assert!(same(
            &["cli", "exec", "--tab-id", "12", "return 1"],
            &["cli", "exec", "--tab", "12", "return 1"],
        ));
        assert!(parses(&["cli", "tabs", "--profile-id", "work"]));
        assert!(parses(&["cli", "screenshot", "--output", "/tmp/a.png"]));
        assert!(parses(&["cli", "snapshot", "--max-length", "100"]));
        assert!(parses(&["cli", "exec", "--script-file", "x.js"]));
        assert!(same(
            &["cli", "--text", "scan", "--tab", "12"],
            &["cli", "scan", "--text-only", "--tab", "12"]
        ));
        assert!(parses(&["cli", "wait", "--text", "完成"]));
        assert!(!parses(&["cli", "wait", "--text"]));
        assert!(!parses(&["cli", "exec", "--text", "return 42"]));
        assert!(parses(&["cli", "scan", "--tab", "1", "--tab", "2"]));
        assert!(parses(&["cli", "--tab", "1", "--tab", "2", "scan"]));
        assert!(parses(&["cli", "--tab", "12", "scan", "--tab", "13"]));
        assert_eq!(
            Cli::try_parse_from(["cli", "--version"])
                .unwrap_err()
                .kind(),
            ErrorKind::DisplayVersion
        );
        assert_eq!(
            Cli::try_parse_from(["cli", "-V"]).unwrap_err().kind(),
            ErrorKind::DisplayVersion
        );
        assert!(parses(&["cli", "capabilities"]));
        assert!(parses(&["cli", "snapshot", "--depth", "3", "--tab", "12"]));
        assert!(parses(&["cli", "--depth", "3", "snapshot", "--tab", "12"]));
        assert!(parses(&[
            "cli",
            "click",
            "#save",
            "--wait-response",
            "POST /api/save",
            "--match-request",
            "{\"id\":211}",
        ]));
        assert!(parses(&[
            "cli",
            "wait",
            "--selector",
            "#table",
            "--stable-ms",
            "300",
        ]));
        assert!(!parses(&[
            "cli",
            "wait",
            "--change",
            "#table",
            "--stable-ms",
            "300",
        ]));
        assert!(!parses(&[
            "cli",
            "snapshot",
            "--depth",
            "3",
            "--controls",
        ]));
    }

    #[test]
    fn clap_rejects_invalid_shapes() {
        for args in [
            &["cli", "--tab", "12"][..],
            &["cli", "network", "--tab", "12"][..],
            &["cli", "--tab", "12", "--tab", "13", "exec", "return 1"][..],
            &["cli", "--tab", "12", "exec", "return 1", "--tab", "13"][..],
            &["cli", "--bogus", "x", "exec", "return 1"][..],
            &["cli", "--tab", "12", "tabs"][..],
            &["cli", "--filter", "api", "network", "start"][..],
            &["cli", "--tab", "12", "lookup", "browser", "br1"][..],
            &["cli", "--all", "--tab", "27", "scan", "--text-only"][..],
            &["cli", "--fast", "--monitor", "exec", "return 1"][..],
            &["cli", "--compact", "--bad", "snapshot"][..],
            &["cli", "--tab", "12", "unknown"][..],
        ] {
            assert!(!parses(args), "should reject {args:?}");
        }
    }

    #[test]
    fn double_dash_and_stdin() {
        assert!(same(
            &["cli", "--tab", "12", "exec", "--", "--tab 13"],
            &["cli", "exec", "--tab", "12", "--", "--tab 13"],
        ));
        assert!(!parses(&["cli", "--", "--tab", "12", "exec", "return 1"]));
        assert!(parses(&["cli", "exec", "--stdin"]));
        assert!(parses(&["cli", "--stdin", "exec"]));
        assert!(!parses(&["cli", "exec", "--stdin", "--file", "x.js"]));
        assert!(!parses(&["cli", "exec", "--stdin", "return 1"]));
        let max = 8;
        assert_eq!(
            read_stdin_limited(Cursor::new(vec![b'a'; max]), max)
                .unwrap()
                .len(),
            max
        );
        assert!(read_stdin_limited(Cursor::new(vec![b'a'; max + 1]), max).is_err());
        assert!(read_stdin_limited(Cursor::new([0xff, 0xfe]), 16).is_err());
    }
}
