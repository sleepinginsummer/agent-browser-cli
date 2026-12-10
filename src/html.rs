use html5ever::serialize::{SerializeOpts, TraversalScope};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{parse_document, serialize, ParseOpts};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom, SerializableHandle};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub fn js_opt_html() -> &'static str {
    include_str!("../assets/simphtml_opt.js")
}

pub fn js_find_main_list() -> &'static str {
    include_str!("../assets/simphtml_find_list.js")
}

/// 清理属性后的 HTML。`cutlist` 来自页面侧 findMainList，用于把长列表裁成前几条，
/// 省下大量 token；找不到可用列表时原样返回。
pub fn optimize_html_for_tokens(html: &str, cutlist: Option<&Value>) -> String {
    let dom = parse_html(html);
    clean_node(&dom.document);
    if let Some(lists) = cutlist {
        apply_cutlist(&dom.document, lists);
    }
    let mut bytes = Vec::new();
    let serializable = SerializableHandle::from(dom.document.clone());
    if serialize(&mut bytes, &serializable, Default::default()).is_ok() {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        html.to_string()
    }
}

fn parse_html(html: &str) -> RcDom {
    parse_document(RcDom::default(), ParseOpts::default()).one(html.to_string())
}

fn clean_node(handle: &Handle) {
    if let NodeData::Element { name, attrs, .. } = &handle.data {
        let tag = name.local.as_ref();
        let mut attrs = attrs.borrow_mut();
        if tag.eq_ignore_ascii_case("svg") {
            attrs.clear();
            handle.children.borrow_mut().clear();
            return;
        }
        attrs.retain(|attr| {
            let key = attr.name.local.as_ref();
            matches!(
                key,
                "id" | "class"
                    | "name"
                    | "src"
                    | "href"
                    | "alt"
                    | "value"
                    | "type"
                    | "placeholder"
                    | "disabled"
                    | "checked"
                    | "selected"
                    | "readonly"
                    | "required"
                    | "multiple"
                    | "role"
                    | "aria-label"
                    | "aria-expanded"
                    | "aria-hidden"
                    | "contenteditable"
                    | "title"
                    | "for"
                    | "action"
                    | "method"
                    | "target"
                    | "colspan"
                    | "rowspan"
            ) || key.starts_with("data-")
        });
        for attr in attrs.iter_mut() {
            let key = attr.name.local.as_ref();
            let value = attr.value.to_string();
            if key == "src" {
                if value.starts_with("data:") {
                    attr.value.clear();
                    attr.value.push_slice("__img__");
                } else if value.len() > 30 {
                    attr.value.clear();
                    attr.value.push_slice("__url__");
                }
            } else if (key == "href" || key == "action") && value.len() > 30 {
                attr.value.clear();
                attr.value
                    .push_slice(if key == "href" { "__link__" } else { "__url__" });
            } else if matches!(key, "value" | "title" | "alt") && value.len() > 100 {
                attr.value.clear();
                attr.value.push_slice(&format!(
                    "{} ...",
                    value.chars().take(50).collect::<String>()
                ));
            } else if key.starts_with("data-") && !key.starts_with("data-v") && value.len() > 20 {
                attr.value.clear();
                attr.value.push_slice("__data__");
            }
        }
    }
    let children = handle.children.borrow().clone();
    for child in children {
        clean_node(&child);
    }
}

/// 按字符预算截断。CJK 页面按字节判断会把“没超字符预算”的页面误标成已截断，
/// 所以长度比较和截取都必须用字符。
pub fn truncate_to_budget(html: String, budget: usize) -> String {
    const MARKER: &str = " [TRUNCATED]";
    if html.chars().count() <= budget {
        return html;
    }
    let keep = budget.saturating_sub(MARKER.chars().count());
    let mut result: String = html.chars().take(keep).collect();
    result.push_str(MARKER);
    result
}

// ---------------------------------------------------------------------------
// cutlist：按 findMainList 给出的选择器裁掉长列表的多余条目
// ---------------------------------------------------------------------------

/// findMainList 只会产出这几种简单选择器：`tag`、`.cls`、`.cls1.cls2`、`tag.cls`，
/// 容器有 id 时再加前缀 `#id > `。够用就不引入完整的 CSS 选择器库。
#[derive(Debug, PartialEq)]
struct ListSelector {
    container_id: Option<String>,
    direct_children: bool,
    tag: Option<String>,
    classes: Vec<String>,
}

fn apply_cutlist(root: &Handle, lists: &Value) {
    let Some(entries) = lists.as_array() else {
        return;
    };
    for entry in entries {
        let Some(selector) = entry.get("selector").and_then(Value::as_str) else {
            continue;
        };
        let Some(parsed) = parse_list_selector(selector) else {
            continue;
        };
        let items = find_list_items(root, &parsed);
        if items.len() < 5 {
            continue;
        }
        let total: usize = items
            .iter()
            .map(|item| serialize_node(item).chars().count())
            .sum();
        let avg = total / items.len();
        // 平均每条太短说明命中的不是真正的列表项，裁掉反而丢信息。
        if avg < 200 || (avg < 700 && total < 2500) {
            continue;
        }
        let keep = 3.min(items.len());
        let removed = &items[keep..];
        let mut samples = Vec::new();
        for node in removed.iter().take(5) {
            let text = normalize_whitespace(&text_content(node));
            let snippet: String = text.chars().take(40).collect();
            if !snippet.is_empty() {
                samples.push(snippet);
            }
        }
        let hint = build_hidden_hint(removed.len(), selector, &samples);
        insert_hint_after(&items[keep - 1], &hint);
        for node in removed {
            remove_node(node);
        }
    }
}

fn build_hidden_hint(hidden: usize, selector: &str, samples: &[String]) -> String {
    let mut hint = format!(" [FAKE ELEMENT] {hidden} more items hidden, selector: \"{selector}\"");
    if !samples.is_empty() {
        let quoted: Vec<String> = samples.iter().map(|text| format!("\"{text}\"")).collect();
        hint.push_str(" Hidden items: ");
        hint.push_str(&quoted.join(","));
    }
    hint.push(' ');
    hint
}

fn parse_list_selector(selector: &str) -> Option<ListSelector> {
    let selector = selector.trim();
    if selector.is_empty() {
        return None;
    }
    let (container_id, rest, direct_children) = match selector.find(" > ") {
        Some(index) => {
            let head = selector[..index].trim();
            let id = head.strip_prefix('#')?;
            (
                Some(unescape_css_ident(id)),
                selector[index + 3..].trim(),
                true,
            )
        }
        None => (None, selector, false),
    };
    if rest.is_empty() {
        return None;
    }
    let mut tag: Option<String> = None;
    let mut classes: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_class = rest.starts_with('.');
    let mut chars = rest.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '.' => {
                push_selector_segment(&mut current, in_class, &mut tag, &mut classes);
                in_class = true;
            }
            '\\' => {
                if let Some(escaped) = consume_css_escape(&mut chars) {
                    current.push(escaped);
                }
            }
            // 组合选择器（空格/逗号/后代符号）不在 findMainList 的输出范围内。
            ' ' | ',' | '>' | '+' | '~' | '#' | '[' | ':' => return None,
            other => current.push(other),
        }
    }
    push_selector_segment(&mut current, in_class, &mut tag, &mut classes);
    if tag.is_none() && classes.is_empty() {
        return None;
    }
    Some(ListSelector {
        container_id,
        direct_children,
        tag,
        classes,
    })
}

fn push_selector_segment(
    current: &mut String,
    in_class: bool,
    tag: &mut Option<String>,
    classes: &mut Vec<String>,
) {
    if current.is_empty() {
        return;
    }
    if in_class {
        classes.push(std::mem::take(current));
    } else {
        *tag = Some(std::mem::take(current).to_ascii_lowercase());
    }
}

/// CSS.escape 会把特殊字符写成 `\:` 或十六进制转义（如 `\31 23`），这里还原成原字符。
fn unescape_css_ident(input: &str) -> String {
    let mut out = String::new();
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(escaped) = consume_css_escape(&mut chars) {
                out.push(escaped);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// 读取一个 CSS 转义（反斜杠之后）：`\:` 这种单字符转义，或 `\31 23` 这种十六进制转义。
fn consume_css_escape(chars: &mut std::iter::Peekable<std::str::Chars>) -> Option<char> {
    let mut hex = String::new();
    while hex.len() < 6 {
        match chars.peek() {
            Some(c) if c.is_ascii_hexdigit() => {
                hex.push(*c);
                chars.next();
            }
            _ => break,
        }
    }
    if !hex.is_empty() {
        if chars.peek() == Some(&' ') {
            chars.next();
        }
        return u32::from_str_radix(&hex, 16)
            .ok()
            .and_then(char::from_u32)
            .or(Some(char::REPLACEMENT_CHARACTER));
    }
    chars.next()
}

fn find_list_items(root: &Handle, selector: &ListSelector) -> Vec<Handle> {
    let scope = match &selector.container_id {
        Some(id) => match find_by_id(root, id) {
            Some(node) => node,
            None => return Vec::new(),
        },
        None => root.clone(),
    };
    let mut items = Vec::new();
    if selector.direct_children {
        for child in scope.children.borrow().iter() {
            if matches_compound(child, selector) {
                items.push(child.clone());
            }
        }
    } else {
        collect_matching(&scope, selector, &mut items);
    }
    items
}

fn find_by_id(handle: &Handle, id: &str) -> Option<Handle> {
    if let NodeData::Element { attrs, .. } = &handle.data {
        if attrs
            .borrow()
            .iter()
            .any(|attr| &*attr.name.local == "id" && &*attr.value == id)
        {
            return Some(handle.clone());
        }
    }
    for child in handle.children.borrow().iter() {
        if let Some(found) = find_by_id(child, id) {
            return Some(found);
        }
    }
    None
}

fn collect_matching(handle: &Handle, selector: &ListSelector, out: &mut Vec<Handle>) {
    for child in handle.children.borrow().iter() {
        if matches_compound(child, selector) {
            out.push(child.clone());
        }
        collect_matching(child, selector, out);
    }
}

fn matches_compound(handle: &Handle, selector: &ListSelector) -> bool {
    let NodeData::Element { name, attrs, .. } = &handle.data else {
        return false;
    };
    if let Some(tag) = selector.tag.as_deref() {
        if !name.local.as_ref().eq_ignore_ascii_case(tag) {
            return false;
        }
    }
    if selector.classes.is_empty() {
        return true;
    }
    let attrs = attrs.borrow();
    let Some(class_attr) = attrs.iter().find(|attr| &*attr.name.local == "class") else {
        return false;
    };
    let element_classes: Vec<&str> = class_attr.value.split_whitespace().collect();
    selector
        .classes
        .iter()
        .all(|wanted| element_classes.contains(&wanted.as_str()))
}

fn serialize_node(handle: &Handle) -> String {
    let mut bytes = Vec::new();
    let serializable = SerializableHandle::from(handle.clone());
    // 默认是 ChildrenOnly；这里要连元素本身一起输出，top_change 才看得出是哪个节点。
    let opts = SerializeOpts {
        traversal_scope: TraversalScope::IncludeNode,
        ..Default::default()
    };
    if serialize(&mut bytes, &serializable, opts).is_ok() {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        String::new()
    }
}

fn text_content(handle: &Handle) -> String {
    let mut out = String::new();
    collect_text(handle, &mut out);
    out
}

fn collect_text(handle: &Handle, out: &mut String) {
    if let NodeData::Text { contents } = &handle.data {
        out.push_str(&contents.borrow());
        out.push(' ');
    }
    for child in handle.children.borrow().iter() {
        collect_text(child, out);
    }
}

fn normalize_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parent_of(handle: &Handle) -> Option<Handle> {
    let weak = handle.parent.take();
    if let Some(weak_ref) = &weak {
        handle.parent.set(Some(weak_ref.clone()));
    }
    weak.and_then(|weak_ref| weak_ref.upgrade())
}

fn remove_node(handle: &Handle) {
    let Some(parent) = parent_of(handle) else {
        return;
    };
    let mut children = parent.children.borrow_mut();
    if let Some(index) = children.iter().position(|child| Rc::ptr_eq(child, handle)) {
        children.remove(index);
    }
}

fn insert_hint_after(anchor: &Handle, hint: &str) {
    let Some(parent) = parent_of(anchor) else {
        return;
    };
    let node = Node::new(NodeData::Text {
        contents: RefCell::new(StrTendril::from(hint.to_string())),
    });
    node.parent.set(Some(Rc::downgrade(&parent)));
    let mut children = parent.children.borrow_mut();
    let index = children
        .iter()
        .position(|child| Rc::ptr_eq(child, anchor))
        .map(|index| index + 1)
        .unwrap_or(children.len());
    children.insert(index, node);
}

// ---------------------------------------------------------------------------
// monitor：比较前后两次提取的 HTML，给出变化元素数量和有代表性的变化片段
// ---------------------------------------------------------------------------

pub fn changed_elements(before_html: &str, after_html: &str) -> Value {
    if before_html == after_html {
        return json!({ "changed": 0 });
    }
    let before = parse_html(before_html);
    let after = parse_html(after_html);
    let before_sigs = element_signatures(&before.document);

    let after_nodes = collect_elements(&after.document);
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut changed: Vec<Handle> = Vec::new();
    for node in &after_nodes {
        let signature = element_signature(node);
        let count = seen.entry(signature.clone()).or_insert(0);
        *count += 1;
        let before_count = before_sigs.get(&signature).copied().unwrap_or(0);
        if *count > before_count {
            changed.push(node.clone());
        }
    }
    // 纯删除时 after 侧没有“新”元素，改在 before 侧找消失的元素，避免谎报未变化。
    if changed.is_empty() {
        let after_sigs = element_signatures(&after.document);
        let before_nodes = collect_elements(&before.document);
        let mut seen: HashMap<String, usize> = HashMap::new();
        for node in &before_nodes {
            let signature = element_signature(node);
            let count = seen.entry(signature.clone()).or_insert(0);
            *count += 1;
            let after_count = after_sigs.get(&signature).copied().unwrap_or(0);
            if *count > after_count {
                changed.push(node.clone());
            }
        }
    }
    // 签名完全一致（例如文本被拆分到不同节点）时，再退回按位置比较。
    if changed.is_empty() {
        let before_nodes = collect_elements(&before.document);
        for (index, node) in after_nodes.iter().enumerate() {
            match before_nodes.get(index) {
                Some(previous) if element_signature(previous) == element_signature(node) => {}
                _ => changed.push(node.clone()),
            }
        }
    }
    if changed.is_empty() {
        return json!({ "changed": 0 });
    }

    let changed_ids: HashSet<*const Node> = changed.iter().map(Rc::as_ptr).collect();
    // 变化边界：父节点没变的那一层，避免把整棵子树都算进 top_change。
    let mut top: Option<(usize, String)> = None;
    for node in &changed {
        let is_boundary = parent_of(node)
            .map(|parent| !changed_ids.contains(&Rc::as_ptr(&parent)))
            .unwrap_or(true);
        if !is_boundary {
            continue;
        }
        let html = serialize_node(node);
        let len = html.chars().count();
        if top.as_ref().map(|(best, _)| len > *best).unwrap_or(true) {
            top = Some((len, html));
        }
    }

    let mut result = json!({ "changed": changed.len() });
    if let Some((_, html)) = top {
        let truncated: String = html.chars().take(2000).collect();
        let value = if truncated.chars().count() < html.chars().count() {
            format!("{truncated}...[TRUNCATED]")
        } else {
            truncated
        };
        result["top_change"] = Value::String(value);
    }
    result
}

fn collect_elements(handle: &Handle) -> Vec<Handle> {
    let mut out = Vec::new();
    fn walk(handle: &Handle, out: &mut Vec<Handle>) {
        if matches!(handle.data, NodeData::Element { .. }) {
            out.push(handle.clone());
        }
        for child in handle.children.borrow().iter() {
            walk(child, out);
        }
    }
    walk(handle, &mut out);
    out
}

fn element_signatures(handle: &Handle) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for node in collect_elements(handle) {
        *counts.entry(element_signature(&node)).or_insert(0) += 1;
    }
    counts
}

fn element_signature(handle: &Handle) -> String {
    let NodeData::Element { name, attrs, .. } = &handle.data else {
        return String::new();
    };
    let mut pairs: Vec<String> = attrs
        .borrow()
        .iter()
        .filter(|attr| &*attr.name.local != "data-track-id")
        .map(|attr| format!("{}={}", attr.name.local, attr.value))
        .collect();
    pairs.sort();
    let mut direct_text = String::new();
    for child in handle.children.borrow().iter() {
        if let NodeData::Text { contents } = &child.data {
            direct_text.push_str(contents.borrow().trim());
        }
    }
    format!(
        "{}:{{{}}}:{}",
        name.local,
        pairs.join(","),
        direct_text.trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_uses_char_budget() {
        let cjk = "中".repeat(12000);
        // 12000 个汉字约 36KB，超过 35000 字节但没超过 35000 字符预算。
        assert_eq!(truncate_to_budget(cjk.clone(), 35000), cjk);
        let cut = truncate_to_budget(cjk, 1000);
        assert_eq!(cut.chars().count(), 1000);
        assert!(cut.ends_with("[TRUNCATED]"));
    }

    #[test]
    fn cutlist_keeps_first_items_and_leaves_hint() {
        let item = |index: usize| {
            format!(
                "<li class=\"item\"><a href=\"__link__\">entry {index}</a><span>{}</span></li>",
                "x".repeat(600)
            )
        };
        let items: String = (0..6).map(item).collect();
        let html = format!("<html><body><ul id=\"list\">{items}</ul></body></html>");
        let lists = json!([{ "selector": "#list > .item" }]);
        let out = optimize_html_for_tokens(&html, Some(&lists));
        assert_eq!(out.matches("class=\"item\"").count(), 3);
        assert!(out.contains("[FAKE ELEMENT] 3 more items hidden"));
        assert!(out.contains("entry 2"));
        // 被裁掉的条目只剩提示里的样本文字，元素本身要消失。
        assert!(!out.contains("<a href=\"__link__\">entry 3</a>"));
    }

    #[test]
    fn cutlist_skips_short_lists() {
        let items: String = (0..6)
            .map(|index| format!("<li class=\"item\">entry {index}</li>"))
            .collect();
        let html = format!("<html><body><ul>{items}</ul></body></html>");
        let lists = json!([{ "selector": ".item" }]);
        let out = optimize_html_for_tokens(&html, Some(&lists));
        assert_eq!(out.matches("class=\"item\"").count(), 6);
        assert!(!out.contains("[FAKE ELEMENT]"));
    }

    #[test]
    fn selector_forms_are_supported() {
        let parsed = parse_list_selector("#app > li.item").expect("selector");
        assert_eq!(parsed.container_id.as_deref(), Some("app"));
        assert!(parsed.direct_children);
        assert_eq!(parsed.tag.as_deref(), Some("li"));
        assert_eq!(parsed.classes, vec!["item"]);

        let parsed = parse_list_selector(".a.b").expect("selector");
        assert_eq!(parsed.classes, vec!["a", "b"]);
        assert!(parsed.tag.is_none());

        assert!(parse_list_selector("ul li").is_none());
        assert_eq!(unescape_css_ident("sm\\:flex"), "sm:flex");
        // CSS.escape 把开头的数字写成十六进制转义，类名也要能还原。
        assert_eq!(unescape_css_ident("\\31 23"), "123");
        assert_eq!(
            parse_list_selector(".\\31 23").unwrap().classes,
            vec!["123"]
        );
    }

    #[test]
    fn changed_elements_reports_new_node() {
        let before = "<html><body><div class=\"a\">hello</div></body></html>";
        let after =
            "<html><body><div class=\"a\">hello</div><div class=\"b\">new</div></body></html>";
        let diff = changed_elements(before, after);
        assert_eq!(diff["changed"], 1);
        let top = diff["top_change"].as_str().unwrap_or_default();
        assert!(top.contains("new"));

        let same = changed_elements(before, before);
        assert_eq!(same["changed"], 0);
    }

    #[test]
    fn changed_elements_handles_removal_only() {
        let before = "<html><body><p>a</p><p>b</p><p>c</p></body></html>";
        let after = "<html><body><p>a</p></body></html>";
        let diff = changed_elements(before, after);
        // 纯删除也要报变化，否则 monitor 会告诉 agent「页面没变」。
        assert_eq!(diff["changed"], 2);
        let top = diff["top_change"].as_str().unwrap_or_default();
        assert!(top.contains('b') || top.contains('c'));
    }
}
