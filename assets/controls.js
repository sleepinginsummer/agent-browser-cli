// 一次读取主文档的控件。只传本页节点，由 CDP 提供真实 backendNodeId，避免按下标误点重排后的控件。
({ viewport, offset, limit }, locator, hooks) => {
  const roles = { A: 'link', BUTTON: 'button', SELECT: 'combobox', TEXTAREA: 'textbox', SUMMARY: 'button' };
  const inputRoles = { checkbox: 'checkbox', radio: 'radio', range: 'slider', number: 'spinbutton', submit: 'button', reset: 'button', button: 'button', image: 'button', search: 'searchbox' };
  const selector = 'a[href],button,input:not([type=hidden]),select,textarea,summary,[contenteditable=true],[tabindex]:not([tabindex="-1"]),[role=button],[role=link],[role=checkbox],[role=radio],[role=tab],[role=switch],[role=combobox],[role=menuitem],[role=textbox],[role=option]';
  const nodes = [], rows = [];
  let total = 0;
  const clean = text => (text || '').replace(/\s+/g, ' ').trim().slice(0, 160);
  const norm = text => (text || '').replace(/\s+/g, ' ').trim();
  const short = text => Array.from(norm(text)).slice(0, 160).join('');
  const guardAttrs = ['data-id','data-key','data-row-id','data-row-key','data-item-id','data-order-id','data-order','data-index','aria-rowindex','aria-posinset','id'];
  // 与 locator.js 的 rowGuard 保持一致；仅随行回到 daemon 做 --ensure 前校验，不公开输出。
  function rowGuard(el) {
    let container = el.closest('article,tr,[role=row],[role=listitem],li');
    if (!container) container = el.closest('[data-order-id],[data-row-id],[data-row-key],[data-item-id],[data-key],[data-id]');
    if (!container) return null;
    let id = '';
    for (const key of guardAttrs) {
      const value = norm(container.getAttribute(key));
      if (value) { id = key + '=' + value; break; }
    }
    const usable = container.childElementCount <= 12 && !container.querySelector('input,textarea,[contenteditable]');
    const context = usable ? short(container.innerText) : '';
    return {id, context, unknown: !id && !context};
  }
  const candidates = locator ? locator.find(selector) : document.querySelectorAll(selector);
  for (const el of candidates) {
    // 增量缓存用钩子保留候选节点引用，只做本地状态校验，不增加传输字段。
    if (hooks) hooks.onCandidate(el);
    if (locator) {
      if (total++ < offset || rows.length >= limit) continue;
      const row = locator.describe(el);
      const guard = rowGuard(el);
      if (guard) row._guard = guard;
      rows.push(row);
      nodes.push(el);
      continue;
    }
    const box = el.getBoundingClientRect();
    if (!box.width || !box.height) continue;
    if (viewport && (box.bottom <= 0 || box.right <= 0 || box.top >= innerHeight || box.left >= innerWidth)) continue;
    if (getComputedStyle(el).visibility !== 'visible' || el.closest('[inert],[aria-hidden="true"]')) continue;
    if (total++ < offset || rows.length >= limit) continue;
    const role = el.getAttribute('role') || roles[el.tagName] || (el.tagName === 'INPUT' ? inputRoles[el.type] || 'textbox' : 'generic');
    const labelled = el.getAttribute('aria-labelledby')?.split(/\s+/).map(id => document.getElementById(id)?.textContent).join(' ');
    const label = clean(labelled) || clean(el.getAttribute('aria-label')) || clean(el.labels?.[0]?.innerText);
    const text = el.tagName === 'SELECT' ? el.selectedOptions[0]?.text : el.tagName === 'INPUT' ? (role === 'button' ? el.value : el.placeholder) : el.tagName === 'TEXTAREA' ? el.placeholder : el.innerText;
    const name = label || clean(text) || clean(el.title) || clean(el.querySelector('img')?.alt) || clean(el.id);
    const row = {role, name};
    // 保留列表行的业务信息，让同名“详情”按钮仍可区分。避免读取输入框的实时值。
    const container = el.closest('article,tr,[role=row],li');
    if (container && container.childElementCount <= 12 && !container.querySelector('input,textarea,[contenteditable]')) {
      const context = clean(container.innerText);
      if (context && context !== name) row.context = context;
    }
    if (el.matches(':disabled,[aria-disabled=true]')) row.disabled = true;
    if (el.matches('input[type=checkbox],input[type=radio]')) row.checked = el.checked;
    for (const key of ['checked','expanded','selected','pressed']) {
      if (el.hasAttribute('aria-' + key)) row[key] = el.getAttribute('aria-' + key);
    }
    const guard = rowGuard(el);
    if (guard) row._guard = guard;
    rows.push(row);
    nodes.push(el);
  }
  return [JSON.stringify({url: location.href, document: performance.timeOrigin, total, rows}), ...nodes];
}
