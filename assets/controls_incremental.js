// 控件快照的浏览器端增量缓存。只在隔离世界执行，缓存命中时只返回一行元数据，
// 不重新采集 DOM、也不传输节点；任何无法证明未变化的信号都回退完整控件采集。
(controls, options) => {
  const KEY = '__agent_browser_cli_controls_incremental__';
  const o = options || {};
  const forceFull = o.incremental === false;
  const collectOptions = {
    viewport: !!o.viewport,
    offset: Number(o.offset) || 0,
    limit: Number(o.limit) || 0,
  };
  const optionKey = JSON.stringify([collectOptions.viewport, collectOptions.offset, collectOptions.limit]);
  const MAX_ENTRIES = 16;
  // 这些媒体特性变化时浏览器不会派发普通 DOM 事件，既监听 change 也把当前值算入指纹。
  const MEDIA_QUERIES = [
    '(prefers-color-scheme: dark)',
    '(prefers-reduced-motion: reduce)',
    '(prefers-contrast: more)',
    '(prefers-contrast: less)',
    '(forced-colors: active)',
    '(inverted-colors: inverted)',
    '(prefers-reduced-data: reduce)',
    '(hover: hover)',
    '(any-hover: hover)',
    '(pointer: fine)',
    '(any-pointer: fine)',
    '(color-gamut: p3)',
    '(display-mode: browser)',
  ];
  // 可能改变可见性、布局或命中结果的事件。捕获阶段监听，非冒泡事件也能收到。
  const EVENTS = [
    'scroll', 'resize', 'orientationchange', 'visualViewport',
    'input', 'beforeinput', 'change', 'select', 'invalid',
    'focus', 'blur', 'focusin', 'focusout',
    'pointerover', 'pointerout', 'pointerenter', 'pointerleave', 'pointermove',
    'pointerdown', 'pointerup', 'pointercancel',
    'mouseover', 'mouseout', 'mouseenter', 'mouseleave', 'mousemove',
    'mousedown', 'mouseup', 'click', 'dblclick', 'contextmenu',
    'touchstart', 'touchmove', 'touchend', 'touchcancel', 'wheel',
    'keydown', 'keypress', 'keyup',
    'compositionstart', 'compositionupdate', 'compositionend',
    'dragstart', 'drag', 'dragenter', 'dragover', 'dragleave', 'dragend', 'drop',
    'transitionrun', 'transitionstart', 'transitionend', 'transitioncancel',
    'animationstart', 'animationiteration', 'animationend', 'animationcancel',
    'load', 'error', 'abort', 'stalled', 'suspend', 'emptied', 'loadeddata',
    'readystatechange', 'visibilitychange', 'pageshow', 'pagehide',
    'popstate', 'hashchange', 'fullscreenchange', 'webkitfullscreenchange',
    'beforetoggle', 'toggle', 'cancel', 'close',
    'play', 'playing', 'pause', 'ended', 'waiting', 'seeking', 'seeked',
  ];

  const hashStart = () => 2166136261 >>> 0;
  const mixInt = (h, n) => {
    h ^= (Number(n) | 0);
    return Math.imul(h, 16777619) >>> 0;
  };
  const mixStr = (h, value) => {
    const s = String(value == null ? '' : value);
    h = mixInt(h, s.length);
    for (let i = 0; i < s.length; i++) {
      h ^= s.charCodeAt(i);
      h = Math.imul(h, 16777619) >>> 0;
    }
    return h >>> 0;
  };
  const numBuf = new Float64Array(1);
  const numBits = new Uint32Array(numBuf.buffer);
  const mixNum = (h, n) => {
    const v = Number(n);
    if (!Number.isFinite(v)) return mixStr(h, String(v));
    numBuf[0] = v;
    h = mixInt(h, numBits[0]);
    return mixInt(h, numBits[1]);
  };

  function currentState() {
    let s = globalThis[KEY];
    if (s && s.document === document && s.timeOrigin === performance.timeOrigin) return s;
    if (s) {
      try { s.observer && s.observer.disconnect(); } catch (_) {}
      try { s.abort && s.abort.abort(); } catch (_) {}
    }
    s = { document, timeOrigin: performance.timeOrigin, rev: 0, entries: new Map(), observer: null };
    const bump = () => { s.rev = (s.rev + 1) >>> 0; };
    const abort = typeof AbortController === 'function' ? new AbortController() : null;
    s.abort = abort;
    const signal = abort ? abort.signal : undefined;
    const listen = (target, type) => {
      if (!target || typeof target.addEventListener !== 'function') return;
      try {
        if (signal) target.addEventListener(type, bump, { capture: true, passive: true, signal });
        else target.addEventListener(type, bump, true);
      } catch (_) {
        try { target.addEventListener(type, bump, true); } catch (_) {}
      }
    };
    try {
      s.observer = new MutationObserver(bump);
      s.observer.observe(document, {
        subtree: true, childList: true, attributes: true, characterData: true,
      });
    } catch (_) {
      s.observer = null;
    }
    for (const type of EVENTS) {
      if (type === 'visualViewport') continue;
      listen(window, type);
      listen(document, type);
    }
    if (document.fonts && typeof document.fonts.addEventListener === 'function') {
      for (const type of ['loading', 'loadingdone', 'loadingerror']) listen(document.fonts, type);
    }
    try {
      if (window.visualViewport) {
        listen(window.visualViewport, 'resize');
        listen(window.visualViewport, 'scroll');
      }
    } catch (_) {}
    for (const query of MEDIA_QUERIES) {
      try {
        const mq = window.matchMedia(query);
        if (typeof mq.addEventListener === 'function') {
          if (signal) mq.addEventListener('change', bump, { signal });
          else mq.addEventListener('change', bump);
        } else if (typeof mq.addListener === 'function') {
          mq.addListener(bump);
        }
      } catch (_) {}
    }
    globalThis[KEY] = s;
    return s;
  }

  function mixSheet(h, sheet, seen) {
    if (!sheet) return h;
    if (seen.has(sheet)) return h;
    seen.add(sheet);
    try {
      h = mixStr(h, sheet.disabled ? '1' : '0');
      // 媒体列表也能通过 CSSOM 改写，不产生 DOM 变更。
      const media = sheet.media && typeof sheet.media.mediaText === 'string' ? sheet.media.mediaText : '';
      h = mixStr(h, media);
    } catch (_) {
      return null;
    }
    let rules;
    try { rules = sheet.cssRules; } catch (_) { rules = null; }
    if (!rules) {
      // 跨域样式表无法读取 cssRules，但页面脚本同样不能通过 CSSOM 修改它。
      let href = '';
      try { href = sheet.href || ''; } catch (_) {}
      return mixStr(h, 'x' + href);
    }
    h = mixInt(h, rules.length);
    for (let i = 0; i < rules.length; i++) {
      const rule = rules[i];
      let text;
      try { text = rule.cssText || ''; } catch (_) { return null; }
      h = mixStr(h, text);
      let sub = null;
      try { sub = rule.styleSheet || null; } catch (_) {}
      if (sub) {
        h = mixSheet(h, sub, seen);
        if (h === null) return null;
      }
    }
    return h;
  }

  // 样式表、CSSOM 规则、构造样式表和媒体特性都可能在不产生 MutationRecord 时改变可见性。
  function styleFingerprint() {
    let h = hashStart();
    const seen = new Set();
    let sheets;
    try { sheets = document.styleSheets; } catch (_) { return null; }
    h = mixInt(h, sheets.length);
    for (let i = 0; i < sheets.length; i++) {
      h = mixSheet(h, sheets[i], seen);
      if (h === null) return null;
    }
    let adopted;
    try { adopted = document.adoptedStyleSheets || []; } catch (_) { return null; }
    h = mixInt(h, adopted.length);
    for (let i = 0; i < adopted.length; i++) {
      h = mixSheet(h, adopted[i], seen);
      if (h === null) return null;
    }
    for (const query of MEDIA_QUERIES) {
      let matches = false;
      try { matches = window.matchMedia(query).matches; } catch (_) {}
      h = mixInt(h, matches ? 1 : 0);
    }
    return h >>> 0;
  }

  function envFingerprint() {
    let h = hashStart();
    h = mixNum(h, window.innerWidth);
    h = mixNum(h, window.innerHeight);
    h = mixNum(h, window.devicePixelRatio);
    const docEl = document.documentElement;
    if (docEl) {
      h = mixNum(h, docEl.clientWidth);
      h = mixNum(h, docEl.clientHeight);
    }
    if (document.body) {
      h = mixNum(h, document.body.clientWidth);
      h = mixNum(h, document.body.clientHeight);
    }
    h = mixStr(h, document.visibilityState || '');
    h = mixStr(h, document.dir || '');
    h = mixStr(h, document.compatMode || '');
    h = mixInt(h, document.fullscreenElement ? 1 : 0);
    h = mixInt(h, document.pointerLockElement ? 1 : 0);
    try {
      const vv = window.visualViewport;
      if (vv) {
        h = mixNum(h, vv.width);
        h = mixNum(h, vv.height);
        h = mixNum(h, vv.scale);
      }
    } catch (_) {}
    return h >>> 0;
  }

  function validityBits(el) {
    try {
      const v = el.validity;
      if (!v) return 0;
      return (v.badInput ? 1 : 0) |
        (v.customError ? 2 : 0) |
        (v.patternMismatch ? 4 : 0) |
        (v.rangeOverflow ? 8 : 0) |
        (v.rangeUnderflow ? 16 : 0) |
        (v.stepMismatch ? 32 : 0) |
        (v.tooLong ? 64 : 0) |
        (v.tooShort ? 128 : 0) |
        (v.typeMismatch ? 256 : 0) |
        (v.valueMissing ? 512 : 0) |
        (v.valid ? 1024 : 0);
    } catch (_) {
      return -1;
    }
  }

  // 读取并哈希表单状态，不把输入值传到页面外；属性未变但属性值/选中态可能被脚本直接改写。
  function formFingerprint(entry) {
    let h = hashStart();
    const els = entry.formEls;
    h = mixInt(h, els.length);
    for (let i = 0; i < els.length; i++) {
      const el = els[i];
      if (!el || !el.isConnected) return null;
      const tag = el.tagName;
      h = mixStr(h, tag);
      if (tag === 'INPUT') {
        let value;
        try { value = el.value; } catch (_) { return null; }
        h = mixStr(h, value);
        h = mixInt(h, (el.checked ? 1 : 0) | (el.indeterminate ? 2 : 0) | (el.multiple ? 4 : 0));
        const bits = validityBits(el);
        if (bits < 0) return null;
        h = mixInt(h, bits);
      } else if (tag === 'TEXTAREA') {
        let value;
        try { value = el.value; } catch (_) { return null; }
        h = mixStr(h, value);
        const bits = validityBits(el);
        if (bits < 0) return null;
        h = mixInt(h, bits);
      } else if (tag === 'SELECT') {
        h = mixInt(h, el.selectedIndex | 0);
        const options = el.options;
        h = mixInt(h, options.length);
        if (el.multiple) {
          for (let j = 0; j < options.length; j++) {
            h = mixInt(h, options[j].selected ? 1 : 0);
          }
        }
        const bits = validityBits(el);
        if (bits < 0) return null;
        h = mixInt(h, bits);
      }
    }
    return h >>> 0;
  }

  // 滚动可以是程序化 scrollTop 赋值，未必在本次调用前派发 scroll 事件；直接比较所有候选祖先。
  function scrollFingerprint(entry) {
    let h = hashStart();
    h = mixNum(h, window.scrollX || window.pageXOffset || 0);
    h = mixNum(h, window.scrollY || window.pageYOffset || 0);
    const list = entry.scrollables;
    h = mixInt(h, list.length);
    for (let i = 0; i < list.length; i++) {
      const el = list[i];
      if (!el || !el.isConnected) return null;
      h = mixNum(h, el.scrollTop);
      h = mixNum(h, el.scrollLeft);
    }
    return h >>> 0;
  }

  function stableNow(entry) {
    try {
      if (document.readyState !== 'complete') return false;
      if (document.fonts) {
        if (document.fonts.status !== 'loaded') return false;
        if (entry && document.fonts.size !== entry.fontSize) return false;
      }
      if (typeof document.getAnimations === 'function' && document.getAnimations().length) return false;
      const imgs = document.images;
      for (let i = 0; i < imgs.length; i++) {
        if (!imgs[i].complete) return false;
      }
      for (const tag of ['video', 'audio']) {
        const media = document.getElementsByTagName(tag);
        for (let i = 0; i < media.length; i++) {
          if (!media[i].paused) return false;
        }
      }
      return true;
    } catch (_) {
      return false;
    }
  }

  // 跨文档（iframe/object）和 shadow/自定义元素可能带来看不见的跨树变更，直接不走增量缓存。
  function blockingTreePresent() {
    try {
      if (document.querySelector('iframe,frame,object,embed')) return true;
      const all = document.querySelectorAll('*');
      for (let i = 0; i < all.length; i++) {
        const el = all[i];
        if (el.shadowRoot) return true;
        const name = el.localName || '';
        if (name.indexOf('-') >= 0) return true;
      }
      return false;
    } catch (_) {
      return true;
    }
  }

  function openShadowPresent() {
    try {
      const all = document.querySelectorAll('*');
      for (let i = 0; i < all.length; i++) {
        if (all[i].shadowRoot) return true;
      }
      return false;
    } catch (_) {
      return true;
    }
  }

  function unchanged(state, entry) {
    if (!state.observer || entry.rev !== state.rev) return false;
    if (String(location.href) !== entry.url) return false;
    if (document.readyState !== 'complete' || document.readyState !== entry.readyState) return false;
    if (!stableNow(entry)) return false;
    if (document.activeElement !== entry.activeElement) return false;
    const hasFocus = typeof document.hasFocus === 'function' ? document.hasFocus() : true;
    if (hasFocus !== entry.hasFocus) return false;
    if (openShadowPresent()) return false;
    if (envFingerprint() !== entry.envHash) return false;
    if (scrollFingerprint(entry) !== entry.scrollHash) return false;
    const formHash = formFingerprint(entry);
    if (formHash === null || formHash !== entry.formHash) return false;
    const styleHash = styleFingerprint();
    if (styleHash === null || styleHash !== entry.styleHash) return false;
    try {
      if (state.observer.takeRecords().length) {
        state.rev = (state.rev + 1) >>> 0;
        return false;
      }
    } catch (_) {
      return false;
    }
    return true;
  }

  function remember(state, header, returned, candidates, startRev) {
    if (!header || !Array.isArray(header.rows) || header.rows.length !== returned) return;
    if (!candidates || !stableNow(null)) return;
    const styleHash = styleFingerprint();
    if (styleHash === null) return;
    const formEls = [];
    const ancestors = new Set();
    for (let i = 0; i < candidates.length; i++) {
      const el = candidates[i];
      if (!el) continue;
      const tag = el.tagName;
      if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') formEls.push(el);
      let node = el;
      while (node) {
        ancestors.add(node);
        node = node.parentElement;
      }
    }
    for (const extra of [document.scrollingElement, document.documentElement, document.body]) {
      if (extra) ancestors.add(extra);
    }
    const entry = {
      version: Array.from(crypto.getRandomValues(new Uint32Array(4))).join('-'),
      url: header.url,
      document: header.document,
      total: Number(header.total) || 0,
      returned,
      styleHash,
      envHash: envFingerprint(),
      formEls,
      scrollables: Array.from(ancestors),
      rev: state.rev,
      activeElement: document.activeElement,
      hasFocus: typeof document.hasFocus === 'function' ? document.hasFocus() : true,
      fontSize: document.fonts ? document.fonts.size : 0,
      readyState: document.readyState,
    };
    const formHash = formFingerprint(entry);
    if (formHash === null) return;
    entry.formHash = formHash;
    const scrollHash = scrollFingerprint(entry);
    if (scrollHash === null) return;
    entry.scrollHash = scrollHash;
    try {
      if (state.observer && state.observer.takeRecords().length) {
        state.rev = (state.rev + 1) >>> 0;
        return;
      }
    } catch (_) {
      return;
    }
    if (state.rev !== startRev) return;
    entry.rev = state.rev;
    if (state.entries.size >= MAX_ENTRIES && !state.entries.has(optionKey)) {
      const oldest = state.entries.keys().next();
      if (!oldest.done) state.entries.delete(oldest.value);
    }
    state.entries.set(optionKey, entry);
  }

  const state = currentState();
  if (state.observer) {
    try {
      if (state.observer.takeRecords().length) state.rev = (state.rev + 1) >>> 0;
    } catch (_) {}
  }
  if (!forceFull && state.observer) {
    const entry = state.entries.get(optionKey);
    if (entry && unchanged(state, entry)) {
      return [JSON.stringify({
        url: entry.url,
        document: entry.document,
        total: entry.total,
        rows: [],
        cached: true,
        version: entry.version,
        returned: entry.returned,
      })];
    }
  }
  state.entries.delete(optionKey);
  const startRev = state.rev;
  const cacheableDoc = state.observer ? !blockingTreePresent() : false;
  const candidates = cacheableDoc ? [] : null;
  const hooks = candidates ? {
    onCandidate(el) { candidates.push(el); },
  } : undefined;
  const result = controls(collectOptions, undefined, hooks);
  if (cacheableDoc && Array.isArray(result) && result.length >= 1) {
    try {
      const header = JSON.parse(result[0]);
      const returned = result.length - 1;
      remember(state, header, returned, candidates, startRev);
      const entry = state.entries.get(optionKey);
      if (entry) result[0] = JSON.stringify({...header, version:entry.version});
    } catch (_) {
      // 浏览器返回结构异常时不写缓存，保留完整采集结果给 daemon 校验。
    }
  }
  return result;
}
