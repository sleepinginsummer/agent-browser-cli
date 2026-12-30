use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Args)]
pub(in crate::cli) struct SearchArgs {
    query: String,
    #[arg(long, alias = "tabs", value_delimiter = ',')]
    /// 只搜索指定标签，多个编号用逗号分隔，例如 --tab 12,13
    tab: Vec<String>,
    #[arg(long)]
    browser: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    /// 仅搜索标题和 URL，不读取页面正文
    #[arg(long)]
    tabs_only: bool,
    #[arg(long,default_value_t=4,value_parser=clap::value_parser!(u8).range(1..=16))]
    parallel: u8,
    #[arg(long, default_value_t = 30.)]
    timeout: f64,
}

pub(in crate::cli) fn search(args: SearchArgs, task: Option<&Task>) -> Result<()> {
    ensure!(!args.query.trim().is_empty(), "搜索词不能为空");
    let args_scan = ScanArgs {
        max_chars: None,
        all: true,
        tab: args.tab,
        browser: args.browser,
        profile: args.profile,
        tabs_only: args.tabs_only,
        text_only: true,
        parallel: Some(args.parallel),
        timeout: args.timeout,
    };
    run(args_scan, task, Some(&args.query.to_lowercase()))
}
pub(in crate::cli) fn scan(args: ScanArgs, task: Option<&Task>) -> Result<()> {
    run(args, task, None)
}

fn select(rows: Vec<TabInfo>, ids: &[String], multi: bool) -> Result<Vec<TabInfo>> {
    if ids.is_empty() {
        if !multi {
            resolve(&rows, None)?;
        }
        return Ok(rows);
    }
    let mut selected = vec![];
    let mut seen = BTreeSet::new();
    for id in ids {
        let key = resolve(&rows, Some(id))?;
        if seen.insert(key.clone()) {
            selected.push(rows.iter().find(|r| r.session_key == key).unwrap().clone());
        }
    }
    Ok(selected)
}
fn content(tab: &TabInfo, args: &ScanArgs) -> Result<String> {
    if args.tabs_only {
        return Ok(String::new());
    }
    let response = request(
        "POST",
        "/scan",
        Some(
            json!({"switch_tab_id":tab.session_key,"text_only":args.text_only,"timeout":args.timeout,"tabs_only":false}),
        ),
        request_wait_secs(args.timeout, 1., 0.),
    )?;
    ensure!(response["ok"] == true, "扫描失败: {}", response["error"]);
    let result = &response["result"];
    ensure!(
        result["metadata"]["active_tab"] == tab.session_key,
        "扫描响应的 session_key 不匹配"
    );
    Ok(result["content"]
        .as_str()
        .context("扫描未返回正文")?
        .to_string())
}

// 按原文字符截取片段，避免转小写后字符长度变化导致偏移。
pub(in crate::cli) fn cap(result: &mut Value, max: Option<std::num::NonZeroUsize>) {
    if let (Some(max), Some(text)) = (max, result["content"].as_str()) {
        if let Some((end, _)) = text.char_indices().nth(max.get()) {
            result["content"] = json!(&text[..end]);
            result["truncated"] = json!(true);
        }
    }
}
fn snippet(text: &str, query: &str) -> Option<String> {
    let offset = text.to_lowercase().find(query)?;
    let mut pos = 0;
    let i = text
        .chars()
        .take_while(|c| {
            pos += c.to_lowercase().map(char::len_utf8).sum::<usize>();
            pos <= offset
        })
        .count();
    Some(text.chars().skip(i.saturating_sub(60)).take(180).collect())
}
fn run(args: ScanArgs, task: Option<&Task>, query: Option<&str>) -> Result<()> {
    ensure!(
        args.timeout.is_finite() && args.timeout > 0.,
        "--timeout 必须为正数"
    );
    let multi = args.all || args.parallel.is_some() || args.tab.len() > 1;
    let rows = select(
        candidates(task, args.browser.as_deref(), args.profile.as_deref())?,
        &args.tab,
        multi || args.tabs_only,
    )?;
    if !multi {
        let mut result =
            json!({"status":"success","metadata":{"tabs_count":rows.len(),"tabs":rows}});
        if rows.len() == 1 {
            result["metadata"]["active_tab"] = json!(rows[0].session_key);
        }
        if !args.tabs_only {
            result["content"] = json!(content(&rows[0], &args)?);
            cap(&mut result, args.max_chars);
        }
        print_json(json!({"ok":true,"result":result}));
        return Ok(());
    }
    let results = parallel(&rows, args.parallel.unwrap_or(4) as usize, |tab| {
        let text = content(tab, &args)?;
        let mut item = json!({"session_key":tab.session_key,"tab_id":tab.tab_id,"title":tab.title,"url":tab.url});
        if let Some(q) = query {
            let found = snippet(&text, q);
            if found.is_none()
                && !tab.title.to_lowercase().contains(q)
                && !tab.url.to_lowercase().contains(q)
            {
                return Ok::<Option<Value>, anyhow::Error>(None);
            }
            item["snippet"] = json!(found);
        } else if !args.tabs_only {
            item["content"] = json!(text);
            cap(&mut item, args.max_chars);
        }
        Ok(Some(item))
    });
    let mut hits = vec![];
    let mut errors = vec![];
    for (row, res) in rows.iter().zip(results) {
        match res {
            Ok(Some(item)) => hits.push(item),
            Ok(None) => {}
            Err(e) => errors.push(json!({"session_key":row.session_key,"error":e.to_string()})),
        }
    }
    let field = if query.is_some() { "matches" } else { "tabs" };
    print_json(
        json!({"ok":errors.is_empty(),"result":{"tabs_count":rows.len(),(field):hits,"errors":errors}}),
    );
    Ok(())
}
fn parallel<T: Sync, R: Send>(items: &[T], jobs: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..jobs.min(items.len()))
            .map(|_| {
                scope.spawn(|| {
                    let mut done = vec![];
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        done.push((i, work(item)));
                    }
                    done
                })
            })
            .collect();
        let mut results: Vec<_> = handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect();
        results.sort_by_key(|r| r.0);
        results.into_iter().map(|(_, r)| r).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_excerpt() {
        assert_eq!(snippet("中文İ测试ABC", "abc").unwrap(), "中文İ测试ABC");
        assert_eq!(snippet("a", "b"), None);
    }
    #[test]
    fn workers_are_parallel_and_ordered() {
        let sync = std::sync::Barrier::new(2);
        assert_eq!(
            parallel(&[1, 2, 3, 4], 2, |n| {
                sync.wait();
                n * 2
            }),
            [2, 4, 6, 8]
        );
    }
}
