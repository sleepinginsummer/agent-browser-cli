// Bridge the interval between dispatch and the post-click check. In particular,
// a toast may already have disappeared when the click command returns. Capture
// the baseline at click capture time so a stale prompt already on the page is
// not mistaken for feedback from this click.
(id, text, ttl) => {
  let seen = false;
  let started = false;
  let finished = false;
  let observer = null;
  let baselineHad = false;
  let baselineCount = 0;
  const includesText = value => typeof value === 'string' && value.includes(text);
  const countOccurrences = value => {
    if (!text || typeof value !== 'string') return 0;
    let count = 0;
    for (let pos = 0;;) {
      const index = value.indexOf(text, pos);
      if (index < 0) return count;
      count++;
      pos = index + Math.max(1, text.length);
    }
  };
  const nodeText = node => {
    if (!node) return '';
    if (node.nodeType === 3) return node.data || '';
    if (node.nodeType !== 1) return '';
    try {
      return node.isConnected ? (node.innerText ?? node.textContent ?? '') : (node.textContent ?? '');
    } catch (_) {
      return node.textContent || '';
    }
  };
  function markSeen() {
    if (seen) return;
    seen = true;
    if (observer) {
      observer.disconnect();
      observer = null;
    }
  }
  function inspect(records) {
    if (seen || finished || !started) return;
    for (const record of records || []) {
      if (record.type === 'childList') {
        let combined = '';
        for (const node of record.addedNodes || []) {
          if (includesText(nodeText(node))) return markSeen();
          combined += node?.textContent || '';
        }
        if (includesText(combined)) return markSeen();
      } else if (record.type === 'characterData') {
        if (includesText(record.target?.data ?? record.target?.textContent ?? '')) return markSeen();
      } else if (record.type === 'attributes' && !baselineHad) {
        if (includesText(record.target?.textContent ?? '')) return markSeen();
      }
    }
    const bodyText = document.body?.innerText ?? '';
    if (!baselineHad) {
      if (includesText(bodyText)) markSeen();
    } else if (countOccurrences(bodyText) > baselineCount) {
      markSeen();
    }
  }
  function start() {
    if (finished || started) return;
    started = true;
    const initial = document.body?.innerText ?? '';
    baselineHad = includesText(initial);
    baselineCount = countOccurrences(initial);
    observer = new MutationObserver(records => inspect(records));
    observer.observe(document, { childList: true, subtree: true, characterData: true, attributes: true });
    queueMicrotask(() => inspect([]));
  }
  function stopListening() {
    if (observer) {
      observer.disconnect();
      observer = null;
    }
    window.removeEventListener('click', start, true);
    clearTimeout(timer);
  }
  function take() {
    finished = true;
    stopListening();
    const result = seen;
    delete window[id];
    return result;
  }
  take.peek = () => seen;
  const timer = setTimeout(() => {
    if (finished) return;
    finished = true;
    stopListening();
    delete window[id];
  }, Math.max(1, Number(ttl) || 0));
  Object.defineProperty(window, id, { value: take, configurable: true });
  window.addEventListener('click', start, { capture: true, once: true });
  return true;
}
