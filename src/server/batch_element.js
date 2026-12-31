function batchElement(step) {
  const el = this;
  const fail = error => ({ error });
  const deep = !!step.deep;
  const queryAll = (root, selector) =>
    typeof __abcDomQuery !== 'undefined'
      ? __abcDomQuery.queryAll(root, selector, deep)
      : Array.from((root || document).querySelectorAll(selector));
  const queryOne = (root, selector) =>
    typeof __abcDomQuery !== 'undefined'
      ? __abcDomQuery.queryOne(root, selector, deep)
      : (root || document).querySelector(selector);
  const read = node => {
    if (step.attribute != null) return node.getAttribute(step.attribute);
    switch (step.field) {
      case 'value': return node.value;
      case 'checked': return node.checked;
      case 'html': return node.innerHTML;
      default:
        if (deep && typeof __abcDomQuery !== 'undefined') {
          return __abcDomQuery.readText(node, true);
        }
        return node.innerText ?? node.textContent;
    }
  };
  switch (step.action) {
    case 'select': {
      if (!(el instanceof HTMLSelectElement) || el.matches(':disabled')) return fail('expected enabled select');
      const option = Array.from(el.options).find(o => o.value === step.value);
      if (!option || option.matches(':disabled')) return fail('missing or disabled option');
      el.value = step.value;
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));
      if (el.value !== step.value) return fail('select value mismatch');
      return { value: el.value };
    }
    case 'check': {
      if (!el.matches('input[type=checkbox],input[type=radio]')) return fail('expected checkbox or radio');
      if (!step.checked && el.type === 'radio') return fail('cannot uncheck radio');
      if (el.checked !== step.checked) el.click();
      if (el.checked !== step.checked) return fail('checked state mismatch');
      return { checked: el.checked };
    }
    case 'scroll': {
      if (step.target && step.x == null && step.y == null) {
        el.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' });
        return { scrolled: true };
      }
      el.scrollBy({ left: step.x ?? 0, top: step.y ?? 0, behavior: 'instant' });
      return { x: el.scrollLeft ?? el.scrollX, y: el.scrollTop ?? el.scrollY };
    }
    case 'assert': {
      const actual = step.url != null ? location.href : step.checked != null ? el.checked :
        step.value != null ? el.value : read(el);
      const expected = step.url ?? step.checked ?? step.value ?? step.text ?? step.equals;
      const ok = step.text != null || step.url != null ? actual?.includes(expected) : actual === expected;
      if (!ok) return fail(`assert failed: expected ${JSON.stringify(expected)}, got ${String(actual).slice(0, 200)}`);
      return { matched: true };
    }
    case 'extract': {
      const matchesFilter = (item, isStructured) => {
        const f = step.filter;
        if (!f) return true;
        let text;
        if (!isStructured) {
          text = item == null ? '' : String(item);
        } else if (f.field != null) {
          const val = item[f.field];
          text = val == null ? '' : String(val);
        } else {
          text = Object.values(item)
            .filter(v => v != null)
            .map(String)
            .join('\n');
        }
        const norm = s => (f.ignore_case ? String(s).toLowerCase() : String(s));
        const haystack = norm(text);
        if (f.contains != null && !haystack.includes(norm(f.contains))) return false;
        if (Array.isArray(f.contains_any) && !f.contains_any.some(k => haystack.includes(norm(k)))) return false;
        if (f.exclude != null && haystack.includes(norm(f.exclude))) return false;
        return true;
      };
      if (step.fields != null) {
        let nodes;
        try {
          nodes = queryAll(document, step.target);
        } catch (e) {
          return fail(`extract: invalid selector ${JSON.stringify(step.target)}: ${e.message}`);
        }
        const entries = Object.entries(step.fields);
        const data = [];
        for (const node of nodes) {
          const item = {};
          for (const [name, selector] of entries) {
            let child;
            try {
              child = queryOne(node, selector);
            } catch (e) {
              return fail(`extract: invalid field selector ${JSON.stringify(selector)}: ${e.message}`);
            }
            if (child == null) {
              item[name] = null;
              continue;
            }
            const value = read(child);
            item[name] = value === undefined ? null : value;
          }
          if (!matchesFilter(item, true)) continue;
          data.push(item);
          if (step.limit != null && data.length >= step.limit) break;
        }
        return { data };
      }
      if (step.all) {
        let nodes;
        try {
          nodes = queryAll(document, step.target);
        } catch (e) {
          return fail(`extract: invalid selector ${JSON.stringify(step.target)}: ${e.message}`);
        }
        const data = [];
        for (const node of nodes) {
          const value = read(node);
          if (!matchesFilter(value, false)) continue;
          data.push(value);
          if (step.limit != null && data.length >= step.limit) break;
        }
        return { data };
      }
      if (read(el) === undefined) return fail('field unavailable');
      return { data: read(el) };
    }
    default: return { data: read(el) };
  }
}
