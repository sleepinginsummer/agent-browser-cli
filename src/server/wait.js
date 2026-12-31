// 普通等待直接返回结果。动作等待先在页面注册，保留触发到读取之间的瞬时变化。
(check, timeout, interval, stableMs = 0, deep = false, id = null) => {
  const nextChange = typeof check === 'string';
  const lookup = () => deep ? __abcDomQuery.queryOne(document, check, true) : document.querySelector(check);
  const root = nextChange ? lookup() : document;
  if (!root && !id) throw new Error(`wait change: no element for ${check}`);
  let done = false, running = false, dirty = false, timer, stableTimer, scanTimer, deadline;
  let error = null, value = null, resolve;
  const result = new Promise(complete => { resolve = complete; });
  const options = { subtree: true, childList: true, attributes: true, characterData: true };
  const observed = new WeakSet();
  const observer = new MutationObserver(records => changed(records[0].type));
  function changed(type) {
    if (done) return;
    if (nextChange) {
      value = type;
      return finish(true);
    }
    clearTimeout(stableTimer);
    stableTimer = null;
    wake();
  }
  function finish(ok) {
    if (done) return;
    done = true;
    observer.disconnect();
    clearTimeout(deadline);
    clearTimeout(timer);
    clearTimeout(stableTimer);
    clearInterval(scanTimer);
    window.removeEventListener('popstate', wake);
    window.removeEventListener('hashchange', wake);
    resolve({ ok, matched: ok, value, error });
  }
  // attachShadow 不产生宿主的 childList 记录，定期补查并在静默结束前再检查一次。
  function discover() {
    if (!deep || !root) return false;
    let added = false;
    for (const host of [root, ...__abcDomQuery.queryAll(root, '*', true)]) {
      const shadow = host.shadowRoot;
      if (shadow && !observed.has(shadow)) {
        observed.add(shadow);
        observer.observe(shadow, options);
        added = true;
      }
    }
    return added;
  }
  function scan() {
    if (done) return;
    if (nextChange && lookup() !== root) return changed('replacement');
    if (discover()) changed('shadowRoot');
  }
  function wake() {
    if (done) return;
    if (running) { dirty = true; return; }
    clearTimeout(timer);
    timer = setTimeout(run, 0);
  }
  async function run(verify = false) {
    if (done || running) return;
    running = true;
    dirty = false;
    try {
      if (deep) scan();
      value = await check();
      error = null;
      if (done || (dirty && stableMs)) return;
      if (value) {
        if (!stableMs || verify) return finish(true);
        if (!stableTimer) {
          stableTimer = setTimeout(() => {
            stableTimer = null;
            run(true);
          }, stableMs);
        }
        return;
      }
      clearTimeout(stableTimer);
      stableTimer = null;
    } catch (e) {
      error = e.message || String(e);
      clearTimeout(stableTimer);
      stableTimer = null;
      if (e.name === 'SyntaxError') return finish(false);
    } finally {
      running = false;
      if (!done && !stableTimer) timer = setTimeout(run, dirty ? 0 : interval);
    }
  }
  if (root) observer.observe(root, options);
  if (nextChange) discover();
  if (nextChange && (deep || id)) scanTimer = setInterval(scan, interval);
  if (!nextChange) {
    window.addEventListener('popstate', wake);
    window.addEventListener('hashchange', wake);
    run();
  }
  if (id) {
    // 即使调用方中断，注册项也会过期。读取时重新计算动作后的等待预算。
    const cancel = () => {
      delete window[id];
      clearTimeout(expiry);
      finish(false);
    };
    const expiry = setTimeout(cancel, timeout);
    window[id] = { cancel, take(ms) {
      delete window[id];
      clearTimeout(expiry);
      if (!done) {
        scan();
        if (!done) deadline = setTimeout(() => { scan(); finish(false); }, ms);
      }
      return result;
    } };
    return true;
  }
  deadline = setTimeout(() => finish(false), timeout);
  return result;
}
