// Evaluate once immediately, then on DOM changes. Timers also cover property-only
// changes and pushState. A pending async predicate never overlaps another run.
(check, timeout, interval, stableMs = 0) => new Promise(resolve => {
  let done = false, running = false, dirty = false, timer, stableTimer, error = null, value = null;
  const nextChange = typeof check === 'string';
  const root = nextChange ? document.querySelector(check) : document;
  if (!root) throw new Error(`wait change: no element for ${check}`);
  const observer = new MutationObserver(records => {
    if (!nextChange) {
      if (stableTimer) { clearTimeout(stableTimer); stableTimer = null; }
      return wake();
    }
    value = records[0].type;
    finish(true);
  });
  const deadline = setTimeout(() => finish(false), timeout);
  function finish(ok) {
    if (done) return;
    done = true;
    observer.disconnect();
    clearTimeout(deadline);
    clearTimeout(timer);
    clearTimeout(stableTimer);
    window.removeEventListener('popstate', wake);
    window.removeEventListener('hashchange', wake);
    resolve({ ok, matched: ok, value, error });
  }
  function wake() {
    if (done) return;
    if (running) { dirty = true; return; }
    clearTimeout(timer);
    timer = setTimeout(run, 0);
  }
  async function run() {
    if (done) return;
    running = true;
    dirty = false;
    try {
      value = await check();
      error = null;
      if (value) {
        if (!stableMs || stableMs <= 0) return finish(true);
        if (!stableTimer) {
          stableTimer = setTimeout(async () => {
            stableTimer = null;
            if (done) return;
            try {
              const verified = await check();
              if (verified) { value = verified; finish(true); }
              else wake();
            } catch (e) {
              error = e.message || String(e);
              wake();
            }
          }, stableMs);
        }
        return;
      }
      if (stableTimer) { clearTimeout(stableTimer); stableTimer = null; }
    } catch (e) {
      error = e.message || String(e);
      if (stableTimer) { clearTimeout(stableTimer); stableTimer = null; }
      if (e.name === 'SyntaxError') return finish(false);
    } finally {
      running = false;
      if (!done && !stableTimer) timer = setTimeout(run, dirty ? 0 : interval);
    }
  }
  observer.observe(root, { subtree: true, childList: true, attributes: true, characterData: true });
  if (nextChange) return;
  window.addEventListener('popstate', wake);
  window.addEventListener('hashchange', wake);
  run();
})
