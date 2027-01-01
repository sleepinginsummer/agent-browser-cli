// Shared by find, scoped snapshots and actions. Options are data, never JS source.
(o, ref) => {
  const clean = s => (s || '').replace(/\s+/g, ' ').trim();
  const short = s => Array.from(clean(s)).slice(0, 160).join('');
  const roles = { BUTTON:'button', SELECT:'combobox', TEXTAREA:'textbox', SUMMARY:'button',
    IMG:'img', LI:'listitem', TR:'row', DIALOG:'dialog', NAV:'navigation', MAIN:'main',
    FORM:'form', ARTICLE:'article', TABLE:'table', OPTION:'option', UL:'list', OL:'list' };
  const inputRoles = { checkbox:'checkbox', radio:'radio', range:'slider', number:'spinbutton',
    submit:'button', reset:'button', button:'button', image:'button', search:'searchbox' };
  function role(el) {
    const explicit = clean(el.getAttribute('role')).split(' ')[0];
    if (explicit) return explicit.toLowerCase();
    if (el.matches('a[href],area[href]')) return 'link';
    if (el.matches('h1,h2,h3,h4,h5,h6')) return 'heading';
    if (el.matches('select[multiple]') || (el.tagName === 'SELECT' && el.size > 1)) return 'listbox';
    if (el.tagName === 'INPUT') return inputRoles[el.type] || 'textbox';
    return roles[el.tagName] || (el.isContentEditable ? 'textbox' : 'generic');
  }
  function label(el) {
    const ids = clean(el.getAttribute('aria-labelledby'));
    const labelled = ids && ids.split(' ').map(id => el.getRootNode().getElementById(id)?.textContent).join(' ');
    return clean(labelled) || clean(el.getAttribute('aria-label')) ||
      clean(Array.from(el.labels || [], l => l.innerText).join(' '));
  }
  function text(el) {
    if (el.tagName === 'INPUT') return role(el) === 'button' ? clean(el.value) : '';
    if (el.tagName === 'TEXTAREA') return '';
    if (el.tagName === 'SELECT') return clean(el.selectedOptions[0]?.text);
    return clean(el.innerText ?? el.textContent);
  }
  const placeholder = el => clean(el.getAttribute('placeholder') || el.getAttribute('aria-placeholder'));
  const name = el => label(el) || clean(el.alt) || text(el) || placeholder(el) ||
    clean(el.title) || clean(el.querySelector('img')?.alt) || clean(el.id);
  function parent(el) {
    return el.assignedSlot || el.parentElement || el.getRootNode().host || el.ownerDocument.defaultView?.frameElement;
  }
  function ancestor(el, test) {
    for (; el; el = parent(el)) if (test(el)) return true;
    return false;
  }
  const disabled = el => el.matches(':disabled,[disabled]') || ancestor(el, n => n.matches('[aria-disabled=true i],[inert]'));
  function rowContext(el) {
    const container = el.closest('article,tr,[role=row],li');
    if (container && container.childElementCount <= 12 && !container.querySelector('input,textarea,[contenteditable]')) {
      return short(container.innerText);
    }
    return '';
  }
  const guardAttrs = ['data-id','data-key','data-row-id','data-row-key','data-item-id','data-order-id','data-order','data-index','aria-rowindex','aria-posinset','id'];
  function rowGuard(el) {
    let container = el.closest('article,tr,[role=row],[role=listitem],li');
    if (!container) container = el.closest('[data-order-id],[data-row-id],[data-row-key],[data-item-id],[data-key],[data-id]');
    if (!container) return null;
    let id = '';
    for (const key of guardAttrs) {
      const value = clean(container.getAttribute(key));
      if (value) { id = key + '=' + value; break; }
    }
    const usable = container.childElementCount <= 12 && !container.querySelector('input,textarea,[contenteditable]');
    const context = usable ? short(container.innerText) : '';
    return {id, context, unknown: !id && !context};
  }
  function verifyRowGuard(el, expected, refId) {
    const label = refId ? 'ref ' + refId : 'snapshot ref';
    const stale = detail => new Error(`stale ${label}: row identity changed (${detail}); run snapshot/find again to relocate (请重新 snapshot 或 find 定位，不会自动重试)`);
    if (!expected || typeof expected !== 'object') return;
    const current = rowGuard(el);
    if (!current) throw stale('row context missing');
    if (expected.unknown || current.unknown || (!expected.id && !expected.context)) throw stale('row has no stable id/context');
    if ((expected.id && current.id !== expected.id) || (expected.context && current.context !== expected.context)) {
      throw stale('id or context mismatch');
    }
  }
  function describe(el) {
    const row = {role: role(el), name: short(name(el))};
    const context = rowContext(el);
    if (context && context !== row.name) row.context = context;
    if (disabled(el)) row.disabled = true;
    if (el.matches('input[type=checkbox],input[type=radio]')) row.checked = el.checked;
    for (const key of ['checked','expanded','selected','pressed']) {
      if (el.hasAttribute('aria-' + key)) row[key] = el.getAttribute('aria-' + key);
    }
    return row;
  }
  // querySelectorAll doesn't enter a shadow tree or a frame. contentDocument is null across origins.
  function* collect(root, selector) {
    yield* root.querySelectorAll(selector);
    function* enter(el) {
      if (el.shadowRoot) yield* collect(el.shadowRoot, selector);
      if (el.tagName === 'IFRAME' && el.contentDocument) yield* collect(el.contentDocument, selector);
    }
    if (root.nodeType === 1) yield* enter(root);
    for (const el of root.querySelectorAll('*')) yield* enter(el);
  }
  function visible(el) {
    if (!el.isConnected || ancestor(el, n => n.matches('[inert],[aria-hidden=true]'))) return false;
    for (let n = el; n; n = n.ownerDocument.defaultView.frameElement) {
      const w = n.ownerDocument.defaultView, b = n.getBoundingClientRect();
      if (!b.width || !b.height || w.getComputedStyle(n).visibility !== 'visible') return false;
      if (o.viewport && (b.right <= 0 || b.bottom <= 0 || b.left >= w.innerWidth || b.top >= w.innerHeight)) return false;
    }
    return true;
  }
  const fields = {placeholder, label, text, name};
  const checks = Object.keys(fields).filter(key => o[key] != null).map(key => [fields[key], clean(o[key])]);
  const wantedRole = clean(o.role).toLowerCase();
  const wantedContext = o.context != null ? clean(o.context).toLowerCase() : null;
  const semantic = !!wantedRole || checks.length > 0 || wantedContext !== null;
  function matches(el) {
    if (wantedRole && role(el) !== wantedRole) return false;
    for (const [read, expected] of checks) {
      if (read(el) !== expected) return false;
    }
    if (wantedContext !== null && !rowContext(el).toLowerCase().includes(wantedContext)) return false;
    if (o.query != null) {
      const q = clean(o.query).toLowerCase();
      if (![name(el), text(el), placeholder(el), role(el), rowContext(el)].some(s => s.toLowerCase().includes(q))) return false;
    }
    return true;
  }
  const defaultControls = 'a[href],button,input:not([type=hidden]),select,textarea,summary,[contenteditable=true],[tabindex]:not([tabindex="-1"]),[role=button],[role=link],[role=checkbox],[role=radio],[role=tab],[role=switch],[role=combobox],[role=menuitem],[role=textbox],[role=option]';
  function find(controls) {
    let root = document;
    if (o.root != null) {
      const roots = [...collect(root, o.root)];
      if (!roots.length && o.ensure) return [];
      if (roots.length !== 1) throw Error(`root matched ${roots.length} elements, expected 1`);
      root = roots[0];
    }
    if (ref) {
      if (o.expectedRow) verifyRowGuard(ref, o.expectedRow, o.refId);
      return visible(ref) ? [ref] : [];
    }
    const selector = o.css ?? (semantic ? ':not(html,body,head,script,style,template)' : (controls || defaultControls));
    let found = Array.from(collect(root, selector)).filter(el => matches(el) && visible(el));
    // Text on a wrapper is inherited from its children. Keep a single actionable ancestor
    // for nested captions, otherwise the innermost matching element.
    if (!o.css && !o.role && (o.text != null || o.name != null || o.query != null || o.context != null)) {
      const all = new Set(found), wrappers = new Set();
      const interactive = el => el.matches('button,a[href],input,textarea,select,summary,[role],[contenteditable=true]');
      for (const el of found) {
        for (let n = el.parentElement; n; n = n.parentElement) {
          if (all.has(n)) wrappers.add(interactive(n) && !interactive(el) ? el : n);
        }
      }
      found = found.filter(el => !wrappers.has(el));
    }
    return found;
  }
  function describeBlocker(el) {
    if (!el) return 'outside viewport';
    const tag = (el.tagName || 'node').toLowerCase();
    const id = el.id ? `#${el.id}` : '';
    const cls = typeof el.className === 'string'
      ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 2).map(c => `.${c}`).join('')
      : '';
    return `obscured by <${tag}${id}${cls}>`;
  }
  // Check the point in each shadow tree and in every embedding document.
  function geometry(el) {
    const rects = [];
    let x, y;
    for (let n = el; n; n = n.ownerDocument.defaultView.frameElement) {
      const b = n.getBoundingClientRect(), w = n.ownerDocument.defaultView;
      rects.push(b.left,b.top,b.width,b.height);
      if (n === el) {
        x = (Math.max(0,b.left) + Math.min(w.innerWidth,b.right)) / 2;
        y = (Math.max(0,b.top) + Math.min(w.innerHeight,b.bottom)) / 2;
      } else {
        x = b.left + (n.clientLeft + x) * b.width / n.offsetWidth;
        y = b.top + (n.clientTop + y) * b.height / n.offsetHeight;
      }
      if (x < 0 || y < 0 || x > w.innerWidth || y > w.innerHeight) {
        return { ok: false, reason: 'outside viewport' };
      }
      for (let target = n; target; target = target.getRootNode().host) {
        const hit = target.getRootNode().elementFromPoint(x, y);
        if (!hit || !ancestor(hit, e => e === target)) {
          return { ok: false, reason: describeBlocker(hit) };
        }
      }
    }
    return { ok: true, key: rects.join(',') };
  }
  async function apply(el) {
    const tag = el.tagName;
    if (o.action === 'text') return el.innerText ?? el.textContent;
    if (o.action === 'click') {
      if (!o.ensure) el.scrollIntoView({block:'center', inline:'center'});
      el.click();
      return {success:true, tag, text:(el.textContent || '').slice(0,100)};
    }
    if (o.action !== 'fill') throw Error('unsupported action');
    const w = el.ownerDocument.defaultView, editable = el.isContentEditable;
    if (!editable && !el.matches('textarea,input:not([type=checkbox],[type=radio],[type=file],[type=button],[type=submit],[type=reset],[type=image],[type=hidden])')) throw Error('fill target is not editable');
    el.focus();
    if (!el.isConnected || (o.ensure && (disabled(el) || el.readOnly || !visible(el) || !geometry(el).ok))) throw Error('fill target changed during focus');
    const key = editable ? 'textContent' : 'value';
    const next = (o.append ? el[key] : '') + o.value;
    if (editable) el.textContent = next;
    else {
      const proto = tag === 'TEXTAREA' ? w.HTMLTextAreaElement : w.HTMLInputElement;
      Object.getOwnPropertyDescriptor(proto.prototype,'value').set.call(el,next);
    }
    for (const event of ['input','change']) el.dispatchEvent(new w.Event(event,{bubbles:true,composed:true}));
    if (o.ensure) {
      if (el[key] !== next) throw Error('VALUE_REVERTED: fill value was not retained');
      // 先让受控组件处理输入。后台页暂停绘制，等待动画帧会让已完成的写入误报超时。
      await new Promise(resolve => w.setTimeout(resolve, 0));
      if (!el.ownerDocument.hidden && w.requestAnimationFrame) {
        await new Promise(resolve => {
          // 处理等待期间切换到后台或页面停止绘制的情况。
          const timer = w.setTimeout(() => { w.cancelAnimationFrame(frame); resolve(); }, 100);
          const frame = w.requestAnimationFrame(() => { w.clearTimeout(timer); resolve(); });
        });
      }
      if (el.isConnected && el[key] !== next) throw Error('VALUE_REVERTED: fill value was reverted after frame');
    }
    return {success:true, tag, mode:editable ? 'contenteditable' : 'value', value_length:o.value.length};
  }
  async function run(reportMiss = false) {
    const deadline = performance.now() + o.waitMs;
    let previous, last, reason = 'not found';
    let fastRecheck = true;
    for (;;) {
      const nodes = find();
      // Rust 调用方需要区分定位失败与动作派发后的异常，普通调用仍抛出原错误。
      if (reportMiss && (nodes.length > 1 || (!nodes.length && !o.ensure))) return {locatorMiss:nodes.length};
      if (nodes.length > 1) throw Error(`strict locator matched ${nodes.length} elements, expected 1`);
      const el = nodes[0];
      if (!o.ensure) {
        if (!el) throw Error('locator matched 0 elements, expected 1');
        return await apply(el);
      }
      let rect;
      if (!el) reason = 'not found or hidden';
      else if (disabled(el)) reason = 'disabled';
      else if (o.action === 'fill' && (el.readOnly || el.matches('[aria-readonly=true]'))) reason = 'read-only';
      else if (ancestor(el, n => n.ownerDocument.defaultView.getComputedStyle(n).opacity === '0')) reason = 'transparent';
      else {
        if (previous !== el || !last) el.scrollIntoView({block:'center',inline:'center',behavior:'instant'});
        const geo = geometry(el);
        if (!geo.ok) reason = geo.reason;
        else {
          rect = geo.key;
          if (previous !== el || rect !== last) reason = 'unstable';
          else if (performance.now() <= deadline) return await apply(el);
        }
      }
      previous = el;
      last = rect;
      const remaining = deadline - performance.now();
      if (reportMiss && remaining <= 0 && !el) return {locatorMiss:0};
      if (remaining <= 0) throw Error(`ensure timeout: ${reason}`);
      // 后台页定时器会被节流。首次可操作时让出一个任务再定位，仍不稳定则按原间隔重试。
      if (rect && el.ownerDocument.hidden && fastRecheck) {
        fastRecheck = false;
        await new Promise(resolve => {
          const {port1, port2} = new MessageChannel();
          port1.onmessage = () => { port1.close(); port2.close(); resolve(); };
          port2.postMessage(null);
        });
        continue;
      }
      await new Promise(resolve => setTimeout(resolve, Math.min(remaining, Math.max(20, o.intervalMs))));
    }
  }
  return {find, describe, run};
}
