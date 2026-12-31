// 共享 DOM 深层查询辅助（由 Rust 侧前置拼接，供 wait、extract 与深层选择器解析复用）
const __abcDomQuery = (() => {
  function collect(root, selector, out) {
    if (!root || typeof root.querySelectorAll !== 'function') return;
    const matched = root.querySelectorAll(selector);
    for (const node of matched) out.push(node);
    const enter = el => {
      if (el && el.shadowRoot) collect(el.shadowRoot, selector, out);
    };
    if (root.nodeType === 1) enter(root);
    const all = root.querySelectorAll('*');
    for (const el of all) enter(el);
  }
  function queryAll(root, selector, deep) {
    const base = root || document;
    if (!deep) return Array.from(base.querySelectorAll(selector));
    const out = [];
    collect(base, selector, out);
    return out;
  }
  function queryOne(root, selector, deep) {
    const base = root || document;
    if (!deep) return base.querySelector(selector);
    const list = queryAll(base, selector, true);
    return list.length ? list[0] : null;
  }
  function readText(root, deep) {
    if (!root) return '';
    if (!deep) return root.innerText ?? root.textContent ?? '';
    const parts = [];
    function walk(node) {
      if (!node) return;
      if (node.nodeType === 3) {
        if (node.nodeValue) parts.push(node.nodeValue);
        return;
      }
      if (node.nodeType === 1) {
        const tag = node.tagName;
        if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'TEMPLATE') return;
        if (node.shadowRoot) walk(node.shadowRoot);
      }
      if (node.childNodes) {
        for (const child of node.childNodes) walk(child);
      }
    }
    walk(root);
    return parts.join('');
  }
  return { queryOne, queryAll, readText };
})();
