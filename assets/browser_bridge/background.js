// background.js - Cookie + CDP Bridge
const LEGACY_CSP_RULE_ID = 9999;

async function removeLegacyCspRule() {
  try {
    // Dynamic rules survive extension upgrades, so explicitly migrate existing installs.
    await chrome.declarativeNetRequest.updateDynamicRules({ removeRuleIds: [LEGACY_CSP_RULE_ID] });
  } catch (e) {
    console.warn('[TMWD] Failed to remove legacy CSP rule:', e.message);
  }
}

removeLegacyCspRule();
chrome.runtime.onInstalled.addListener(() => {
  console.log('CDP Bridge installed');
  removeLegacyCspRule();
});

let lastCommandAt = 0;
const DEFAULT_WS_PORT = 18765;
const CLI_API_PORT = 18767;
let wsPort = DEFAULT_WS_PORT;
// browserId 必须跟 profileId 一样持久化：MV3 service worker 每次重启都会重新执行
// 这段代码，随机生成会让 daemon 把同一个浏览器当成新浏览器，会话和 --browser 过滤都会漂移。
let browserId = null;
const extensionVersion = chrome.runtime.getManifest().version;
let profileId = null;
let profileLabel = null;

async function loadClientIdentity() {
  const data = await chrome.storage.local.get({
    browserId: null,
    profileId: null,
    profileLabel: null
  });
  browserId = data.browserId || `browser-${crypto.randomUUID()}`;
  profileId = data.profileId || `profile-${crypto.randomUUID()}`;
  profileLabel = data.profileLabel || null;
  const updates = {};
  if (!data.browserId) updates.browserId = browserId;
  if (!data.profileId) updates.profileId = profileId;
  if (Object.keys(updates).length) await chrome.storage.local.set(updates);
  return { browserId, profileId, profileLabel };
}

function withClientIdentity(payload) {
  return Object.assign({
    browser_id: browserId,
    profile_id: profileId || 'profile-pending',
    profile_label: profileLabel || undefined
  }, payload);
}

async function handleExtMessage(msg, sender) {
  if (msg.cmd === 'status') return await handleStatus();
  if (sender && sender.tab) {
    // content script 只允许查询状态。页面侧的 DOM 桥已经移除，这里再兜一层：
    // 万一有页面借其他途径驱动 content script，也拿不到 cookies/CDP 这些高权限接口。
    return { ok: false, error: 'content scripts may only query status' };
  }
  if (msg.cmd === 'setPort') return await handleSetPort(msg);
  if (msg.cmd === 'setProfileLabel') return await handleSetProfileLabel(msg);
  lastCommandAt = Date.now();
  if (msg.cmd === 'cookies') return await handleCookies(msg, sender);
  if (msg.cmd === 'cdp') return await handleCDP(msg, sender);
  if (msg.cmd === 'batch') return await handleBatch(msg, sender);
  if (msg.cmd === 'frameControls') return await handleFrameControls(msg);
  if (msg.cmd === 'openTab') return await handleOpenTab(msg);
  if (msg.cmd === 'closeTab') return await handleCloseTab(msg, sender);
  if (msg.cmd === 'networkWait') return await handleNetworkWait(msg, sender);
  if (msg.cmd === 'tabWait') return await handleTabWait(msg, sender);
  if (msg.cmd === 'networkStart') return await handleNetworkStart(msg, sender);
  if (msg.cmd === 'networkList') return await handleNetworkList(msg, sender);
  if (msg.cmd === 'networkDetail') return await handleNetworkDetail(msg, sender);
  if (msg.cmd === 'networkClear') return await handleNetworkClear(msg, sender);
  if (msg.cmd === 'networkStop') return await handleNetworkStop(msg, sender);
  if (msg.cmd === 'consoleStart') return await handleConsoleStart(msg, sender);
  if (msg.cmd === 'consoleList') return await handleConsoleList(msg, sender);
  if (msg.cmd === 'consoleClear') return await handleConsoleClear(msg, sender);
  if (msg.cmd === 'consoleStop') return await handleConsoleStop(msg, sender);
  if (msg.cmd === 'debugClearAll') return await handleDebugClearAll();
  if (msg.cmd === 'tabs') {
    try {
      if (msg.method === 'switch') {
        const tab = await chrome.tabs.update(msg.tabId, { active: true });
        // 默认只切换 Chrome 内部 active tab，不抢占系统前台窗口。
        if (msg.allowFocus === true && tab.windowId) await chrome.windows.update(tab.windowId, { focused: true });
        return { ok: true };
      } else {
        const tabs = await queryScriptableTabs();
        const data = tabs.map(t => ({ id: t.id, url: t.url, title: t.title, active: t.active, windowId: t.windowId }));
        return { ok: true, data };
      }
    } catch (e) { return { ok: false, error: e.message }; }
  }
  if (msg.cmd === 'management') {
    try {
      if (msg.method === 'list') {
        const all = await chrome.management.getAll();
        return { ok: true, data: all.map(e => ({ id: e.id, name: e.name, enabled: e.enabled, type: e.type, version: e.version })) };
      }
      if (msg.method === 'reload') {
        chrome.alarms.create('tmwd-self-reload', { when: Date.now() + 200 });
        return { ok: true };
      }
      if (msg.method === 'disable') {
        await chrome.management.setEnabled(msg.extId, false);
        return { ok: true };
      }
      if (msg.method === 'enable') {
        await chrome.management.setEnabled(msg.extId, true);
        return { ok: true };
      }
      return { ok: false, error: 'Unknown method: ' + msg.method };
    } catch (e) { return { ok: false, error: e.message }; }
  }
  if (msg.cmd === 'contentSettings') {
    try {
      const type = msg.type || 'automaticDownloads';
      const setting = msg.setting || 'allow';
      const pattern = msg.pattern || '<all_urls>';
      await chrome.contentSettings[type].set({
        primaryPattern: pattern,
        setting: setting
      });
      return { ok: true };
    } catch (e) { return { ok: false, error: e.message }; }
  }
  return { ok: false, error: 'Unknown cmd: ' + msg.cmd };
}

async function handleStatus() {
  return {
    ok: true,
    data: {
      wsConnected: !!ws && ws.readyState === WebSocket.OPEN,
      wsUrl: getWsUrl(),
      wsPort,
      lastCommandAt,
      browserId,
      profileId,
      profileLabel,
      extensionId: chrome.runtime.id,
      extensionVersion,
      fileSchemeAccess: await chrome.extension.isAllowedFileSchemeAccess()
    }
  };
}

async function handleSetPort(msg) {
  const port = normalizePort(msg.port);
  await saveWsPort(port);
  reconnectWS();
  return {
    ok: true,
    data: {
      wsPort,
      wsUrl: getWsUrl(),
      wsConnected: !!ws && ws.readyState === WebSocket.OPEN
    }
  };
}

function normalizeProfileLabel(label) {
  const raw = String(label || '').trim();
  if (!raw) return null;
  if (raw.length > 40) throw new Error('Profile Label 长度不能超过 40 个字符');
  if (!/^[A-Za-z0-9_.-]+$/.test(raw)) throw new Error('Profile Label 只能包含英文、数字、-、_、.');
  return raw;
}

async function handleSetProfileLabel(msg) {
  const label = normalizeProfileLabel(msg.label);
  profileLabel = label;
  await chrome.storage.local.set({ profileLabel });
  await sendTabsUpdate();
  return {
    ok: true,
    data: {
      browserId,
      profileId,
      profileLabel
    }
  };
}

chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  handleExtMessage(msg, sender).then(sendResponse);
  return true;
});

async function handleCookies(msg, sender) {
  try {
    let url = msg.url || sender.tab?.url;
    if (!url && msg.tabId) {
      const tab = await chrome.tabs.get(msg.tabId);
      url = tab.url;
    }
    const originMatch = url?.match(/^https?:\/\/[^\/]+/);
    if (!originMatch) throw new Error(`仅支持 http(s) 页面的 Cookie: ${url || '(无 URL)'}`);
    const origin = originMatch[0];
    const all = await chrome.cookies.getAll({ url });
    const part = await chrome.cookies.getAll({ url, partitionKey: { topLevelSite: origin } }).catch(() => []);
    // 分区 cookie（CHIPS）可能和普通 cookie 同名同域，去重键必须带上 path 和分区。
    const cookieKey = c => [c.name, c.domain || '', c.path || '', c.partitionKey?.topLevelSite || ''].join('\u0000');
    const merged = [...all];
    const seen = new Set(merged.map(cookieKey));
    for (const c of part) {
      const key = cookieKey(c);
      if (!seen.has(key)) {
        merged.push(c);
        seen.add(key);
      }
    }
    return { ok: true, data: merged };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}


const debugSessions = new Map();
const DEBUG_DETACH_DELAY_MS = 30000;
const DEBUG_DETACH_ALARM_PREFIX = 'tmwd-debug-detach-';

function debugDetachAlarmName(tabId) {
  return `${DEBUG_DETACH_ALARM_PREFIX}${tabId}`;
}

function scheduleDebugDetach(session, reason = 'idle') {
  if (session?.responseWaiters?.size) return;
  if (!session || !session.attached || session.network || session.console) return;
  session.detachReason = reason;
  chrome.alarms.create(debugDetachAlarmName(session.tabId), { delayInMinutes: DEBUG_DETACH_DELAY_MS / 60000 });
}

function resolveTabId(msg, sender) {
  const tabId = Number(msg.tabId || sender.tab?.id);
  if (!Number.isInteger(tabId) || tabId <= 0) throw new Error('no tabId');
  return tabId;
}

// 在扩展隔离世界中记录文档变化，不向页面暴露节点、表单内容或缓存。
// 直接赋值 input.value 不触发 DOM 事件，因此每次额外在本地比较控件状态。
// 在各 frame 独立的扩展世界执行，跨域时只访问 Chrome 已授权的文档。
// 引用保留弱指针和本次快照编号，导航或替换元素后绝不按索引重新查找。
// 在扩展隔离世界中记录文档变化，不向页面暴露节点、表单内容或缓存。
// 直接赋值 input.value 不触发 DOM 事件，因此每次额外在本地比较控件状态。
// 在各 frame 独立的扩展世界执行，跨域时只访问 Chrome 已授权的文档。
// 引用保留弱指针和本次快照编号，导航或替换元素后绝不按索引重新查找。
// --ensure 只校验当前 frame 文档；父 frame 是否被遮挡无法在子文档内确认。
function frameControls(options) {
  const key = Symbol.for('agent-browser-cli.frame');
  const STALE_ERROR = 'frame 引用失效。请用 snapshot --frame 编号 --limit 10 重新获取，并直接用最新 @f 引用执行 fill 或 click，翻页会替换引用';
  const NAVIGATION_ERROR = 'frame 发生导航，已拒绝操作，请重新获取该 frame 快照';
  const meta = {origin: location.origin, title: document.title.slice(0, 120)};
  if (options.mode === 'list') return meta;
  // 不返回输入值或全文，只在目标文档里核对指定的可见结果。
  if (options.mode === 'wait') return new Promise(resolve => {
    let timer, deadline;
    const observer = new MutationObserver(check);
    function done(result) {
      observer.disconnect();
      clearTimeout(timer);
      clearTimeout(deadline);
      resolve(result);
    }
    function check() {
      clearTimeout(timer);
      let node;
      try { node = options.selector ? document.querySelector(options.selector) : document.body; }
      catch (error) { done({error:error.message}); return; }
      if (node && (!options.text || node.innerText?.includes(options.text))) {
        done({matched:true}); return;
      }
      timer = setTimeout(check, options.interval);
    }
    observer.observe(document, {subtree:true,childList:true,attributes:true,characterData:true});
    deadline = setTimeout(() => done({error:'等待 frame 内容超时'}), options.timeout);
    check();
  });
  if (options.mode === 'snapshot') {
    const nodes = [], rows = [];
    const nonce = Array.from(crypto.getRandomValues(new Uint32Array(2)), n => n.toString(16)).join('');
    let total = 0;
    for (const el of document.querySelectorAll('input:not([type=hidden]),textarea,select,button,a[href],[role=button],[contenteditable=true]')) {
      if (!el.getClientRects().length || getComputedStyle(el).visibility !== 'visible' || el.closest('[inert],[aria-hidden=true]')) continue;
      if (total++ < options.offset || nodes.length >= options.limit) continue;
      const inputRole = ({checkbox:'checkbox',radio:'radio',number:'spinbutton',range:'slider',search:'searchbox',submit:'button',reset:'button',button:'button'})[el.type] || 'textbox';
      const role = el.getAttribute('role') || ({A:'link',BUTTON:'button',SELECT:'combobox',TEXTAREA:'textbox',INPUT:inputRole})[el.tagName] || 'textbox';
      const name = el.getAttribute('aria-label') || el.labels?.[0]?.innerText || el.placeholder ||
        (el.matches('input,textarea,select') ? '' : el.innerText) || el.title || '';
      rows.push({role, name: name.trim().slice(0, 160), tag: el.localName});
      nodes.push(new WeakRef(el));
    }
    globalThis[key] = {nonce, nodes, href: location.href};
    return {...meta, total, rows, nonce};
  }
  const cached = globalThis[key];
  const el = cached?.nonce === options.nonce ? cached.nodes[options.index]?.deref() : null;
  if (!el?.isConnected) return {error: STALE_ERROR};
  if (typeof cached.href === 'string' && cached.href !== location.href) return {error: NAVIGATION_ERROR};
  if (options.mode === 'text') return {value: el.innerText ?? el.textContent};
  if (options.mode !== 'click' && options.mode !== 'fill') return {error: '未知 frame 操作'};

  const mode = options.mode;
  const startDocument = document;
  const startURL = location.href;
  const parentOf = node => node.assignedSlot || node.parentElement || node.getRootNode?.().host || null;
  const ancestor = (node, test) => {
    for (let n = node; n; n = parentOf(n)) if (test(n)) return true;
    return false;
  };
  const disabled = node => node.matches(':disabled,[disabled]') ||
    ancestor(node, n => n.matches('[aria-disabled=true i],[inert]'));
  const visible = node => {
    if (!node.isConnected || ancestor(node, n => n.matches('[inert],[aria-hidden=true]'))) return false;
    for (let n = node; n; n = parentOf(n)) {
      const style = getComputedStyle(n);
      if (style.visibility !== 'visible' || style.display === 'none') return false;
    }
    const rect = node.getBoundingClientRect();
    return node.getClientRects().length > 0 && rect.width > 0 && rect.height > 0;
  };
  // 仅在当前 frame 文档内做中心点命中测试；跨域父文档不在这里，无法判断父 frame 遮挡。
  const geometry = node => {
    const rect = node.getBoundingClientRect();
    const width = window.innerWidth || document.documentElement?.clientWidth || 0;
    const height = window.innerHeight || document.documentElement?.clientHeight || 0;
    const left = Math.max(0, rect.left), right = Math.min(width, rect.right);
    const top = Math.max(0, rect.top), bottom = Math.min(height, rect.bottom);
    if (!(right > left) || !(bottom > top)) return null;
    const x = (left + right) / 2, y = (top + bottom) / 2;
    for (let target = node; target; target = target.getRootNode?.().host || null) {
      const root = target.getRootNode();
      const hit = root?.elementFromPoint ? root.elementFromPoint(x, y) : document.elementFromPoint(x, y);
      if (!hit || !ancestor(hit, n => n === target)) return null;
    }
    return [rect.left, rect.top, rect.width, rect.height].join(',');
  };
  const staleNow = () => {
    const current = globalThis[key];
    return current !== cached || current?.nonce !== options.nonce ||
      cached.nodes[options.index]?.deref() !== el || !el.isConnected;
  };
  const navigated = () => location.href !== startURL || document !== startDocument;
  const fillable = () => el.matches('input:not([type=file]),textarea');
  const readonly = () => el.readOnly || el.matches('[aria-readonly=true i]');
  const perform = () => {
    if (mode === 'click') {
      el.click();
      return {value: {success: true, tag: el.tagName}};
    }
    if (!fillable()) return {error: 'frame 目标不可编辑'};
    if (!options.ensure && readonly()) return {error: 'frame 目标不可编辑'};
    el.focus();
    if (options.ensure && (staleNow() || navigated() || disabled(el) || readonly() ||
        !visible(el) || !geometry(el))) {
      return {error: 'fill target changed during focus'};
    }
    el.value = (options.payload.append ? el.value : '') + options.payload.value;
    el.dispatchEvent(new Event('input', {bubbles: true}));
    el.dispatchEvent(new Event('change', {bubbles: true}));
    return {value: {success: true, tag: el.tagName}};
  };

  if (!options.ensure) {
    if (disabled(el)) return {error: 'frame 控件不可用'};
    return perform();
  }
  if (mode === 'fill' && !fillable()) return {error: 'frame 目标不可编辑'};
  return (async () => {
    const deadline = performance.now() + (Number.isFinite(options.waitMs) ? Math.max(0, options.waitMs) : 0);
    const interval = Math.max(20, Number(options.intervalMs) || 50);
    let previous, last, reason = 'not visible or hidden';
    for (;;) {
      if (staleNow()) return {error: STALE_ERROR};
      if (navigated()) return {error: NAVIGATION_ERROR};
      let rect;
      if (!visible(el)) reason = 'not visible or hidden';
      else if (disabled(el)) reason = 'disabled';
      else if (mode === 'fill' && readonly()) reason = 'read-only';
      else if (ancestor(el, n => getComputedStyle(n).opacity === '0')) reason = 'transparent';
      else {
        if (previous !== el || !last) el.scrollIntoView?.({block: 'center', inline: 'center', behavior: 'instant'});
        rect = geometry(el);
        if (!rect) reason = 'obscured or outside viewport';
        else if (previous !== el || rect !== last) reason = 'unstable';
        else if (performance.now() <= deadline) break;
      }
      previous = el;
      last = rect;
      const remaining = deadline - performance.now();
      if (remaining <= 0) return {error: `ensure timeout: ${reason}`};
      await new Promise(resolve => setTimeout(resolve, Math.min(remaining, interval)));
    }
    if (staleNow()) return {error: STALE_ERROR};
    if (navigated()) return {error: NAVIGATION_ERROR};
    return perform();
  })();
}

async function handleFrameControls(msg) {
  try {
    const target = msg.frame === 'all' ? {tabId: msg.tabId, allFrames: true} : {tabId: msg.tabId, frameIds: [msg.frame]};
    if (target.allFrames && !['list', 'snapshot'].includes(msg.options.mode)) throw new Error('写操作必须指定 frame');
    const results = await chrome.scripting.executeScript({target, func: frameControls, args: [msg.options]});
    if (!results?.length) {
      if (!['list', 'snapshot'].includes(msg.options.mode)) throw new Error('frame 已不存在或不可访问，已拒绝操作');
      throw new Error('没有可访问的 frame');
    }
    const frames = [];
    for (const entry of results) {
      const frameId = entry.frameId;
      const result = await entry.result;
      if (!result || result.error) throw new Error(result?.error || '无法读取 frame');
      if (result.rows) result.rows.forEach((row, i) => { row.ref = '@f' + frameId + '-' + result.nonce + '-' + i; });
      delete result.nonce;
      frames.push({frameId, ...result});
    }
    return {ok: true, data: frames};
  } catch (error) {
    const message = String(error?.message || error || '');
    if (msg.options?.mode !== 'list' && msg.options?.mode !== 'snapshot' &&
        /frame.*(?:removed|navigat)|navigated|context.*destroyed|Cannot find context|Promise was collected|No frame with id|No tab with id|tab was closed|页面已导航|导航/i.test(message)) {
      return {ok: false, error: 'frame 在操作前发生导航或已移除，已拒绝操作，请重新获取该 frame 快照'};
    }
    return {ok: false, error: message};
  }
}
function axRevision(ttl) {
  if (document.readyState !== 'complete' || document.getAnimations().some(a => a.playState === 'running')) return null;
  const key = Symbol.for('agent-browser-cli.ax-revision');
  let watch = globalThis[key];
  if (!watch) {
    watch = { id: crypto.randomUUID(), rev: 0 };
    globalThis[key] = watch;
    const dirty = () => { watch.rev++; };
    watch.observer = new MutationObserver(dirty);
    watch.observer.observe(document, {subtree:true, attributes:true, childList:true, characterData:true});
    const controller = new AbortController();
    for (const event of ['input', 'change', 'focusin', 'focusout', 'resize', 'hashchange', 'pageshow', 'slotchange', 'load']) {
      addEventListener(event, dirty, {capture:true, signal:controller.signal});
    }
    watch.dispose = () => {
      watch.observer.disconnect();
      controller.abort();
      delete globalThis[key];
    };
  }
  clearTimeout(watch.timer);
  watch.timer = setTimeout(watch.dispose, ttl + 1000);
  if (watch.observer.takeRecords().length) watch.rev++;
  // 文档观察器看不到影子树内部的变化，存在开放影子树时直接重采。
  if (watch.checkedRevision !== watch.rev) {
    watch.hasShadow = Array.prototype.some.call(document.querySelectorAll('*'), el => !!el.shadowRoot);
    watch.checkedRevision = watch.rev;
  }
  if (watch.hasShadow) return null;
  const fields = document.querySelectorAll('input, textarea, select');
  if (fields.length > 1000 || document.querySelector('input[type=password],iframe,frame')) return null;
  const values = Array.from(fields, el => [el.value, el.checked, el.selectedIndex]);
  const next = JSON.stringify([location.href, innerWidth, innerHeight, scrollX, scrollY, values]);
  if (watch.last !== next) { watch.rev++; watch.last = next; }
  return watch.id + ':' + watch.rev;
}

async function readAXRevision(tabId, ttl) {
  try {
    const [stamp] = await chrome.scripting.executeScript({target:{tabId}, func:axRevision, args:[ttl]});
    return stamp?.result || null;
  } catch (error) {
    // 受限页面可能不允许注入，照常走完整 CDP 请求。
    return null;
  }
}

// 导航、解除调试和新文档接管时，旧请求即使迟到也不能重新写入缓存。
function invalidateAX(session) {
  if (session.axCache) clearTimeout(session.axCache.timer);
  session.axCache = null;
  session.axLoading = null;
}
async function readAXTree(session, msg) {
  const tabId = session.tabId;
  // 只有默认根文档完整树允许复用。深度、frame 参数不能串用。
  if (Object.keys(msg.params || {}).length) {
    const result = await chrome.debugger.sendCommand({tabId}, msg.method, msg.params);
    return Array.isArray(result?.nodes) ? compactAXTree(result.nodes) : result;
  }
  const ttl = Number.isInteger(msg.axMaxAge) ? Math.max(1, Math.min(30000, msg.axMaxAge)) : 2000;
  // 强制重采直接跳过前置版本读取，减少一次页面脚本往返。
  const before = msg.fresh ? null : await readAXRevision(tabId, ttl);
  const cached = session.axCache;
  if (before && !msg.fresh && cached?.stamp === before && performance.now() - cached.at < ttl) {
    // 只有 daemon 持有的版本也一致，才能省略树。旧客户端仍收到完整数据。
    if (msg.axKnown === cached.data.axId) {
      return {axId:cached.data.axId, unchanged:true, cacheHit:true};
    }
    return {...cached.data, cacheHit:true};
  }
  if (cached) clearTimeout(cached.timer);
  session.axCache = null;
  // 同一版本并发翻页共享采集。强制重采始终独立发送 CDP 指令。
  if (before && !msg.fresh && session.axLoading?.stamp === before) return session.axLoading.pending;
  const job = {stamp:before};
  session.axLoading = job;
  job.pending = (async () => {
    const result = await chrome.debugger.sendCommand({tabId}, msg.method, msg.params || {});
    if (!Array.isArray(result?.nodes)) return result;
    const data = compactAXTree(result.nodes);
    if (before && before === await readAXRevision(tabId, ttl) && session.axLoading === job) {
      data.axId = crypto.randomUUID();
      const entry = {stamp:before, data, at:performance.now()};
      session.axCache = entry;
      entry.timer = setTimeout(() => { if (session.axCache === entry) session.axCache = null; }, ttl + 50);
    }
    return data;
  })();
  try {
    return await job.pending;
  } finally {
    if (session.axLoading === job) session.axLoading = null;
  }
}
function getDebugSession(tabId) {
  let session = debugSessions.get(tabId);
  if (!session) {
    session = {
      tabId,
      attached: false,
      network: false,
      console: false,
      requests: new Map(),
      requestOrder: [],
      logs: [],
      detachReason: null
    };
    debugSessions.set(tabId, session);
  }
  return session;
}

function isDebuggerAlreadyAttachedError(error) {
  return /Another debugger is already attached/i.test(String(error?.message || error || ''));
}

async function isDebuggerTargetAttached(tabId) {
  try {
    const targets = await chrome.debugger.getTargets();
    const target = targets.find(t => t.tabId === tabId);
    return !!target?.attached;
  } catch (e) {
    console.log('[TMWD-DEBUG] getTargets failed:', e.message);
    return false;
  }
}

async function attachDebuggerWithRecovery(tabId) {
  try {
    await chrome.debugger.attach({ tabId }, '1.3');
    return;
  } catch (e) {
    if (!isDebuggerAlreadyAttachedError(e)) throw e;

    // daemon 非 graceful 退出时，Chrome 可能还保留本扩展的旧 attach。
    // 这里只在 Chrome 明确报告该 tab 已 attached 后做一次 detach+retry，避免正常路径反复抖动。
    const attached = await isDebuggerTargetAttached(tabId);
    if (!attached) throw e;
    try {
      await chrome.debugger.detach({ tabId });
    } catch (detachError) {
      console.log('[TMWD-DEBUG] stale detach failed:', tabId, detachError.message);
      throw e;
    }
    await chrome.debugger.attach({ tabId }, '1.3');
  }
}

async function ensureDebugAttached(session) {
  await chrome.alarms.clear(debugDetachAlarmName(session.tabId)).catch(() => null);
  session.detachReason = null;
  if (session.attached) return;
  await attachDebuggerWithRecovery(session.tabId);
  session.attached = true;
}

async function detachDebugSession(session, reason = 'manual') {
  if (!session) return;
  invalidateAX(session);
  await chrome.alarms.clear(debugDetachAlarmName(session.tabId)).catch(() => null);
  if (session.attached) {
    try { await chrome.debugger.detach({ tabId: session.tabId }); } catch (e) {
      console.log('[TMWD-DEBUG] detach failed:', session.tabId, reason, e.message);
    }
  }
  session.attached = false;
  for (const id of session.responseWaiters?.keys() || []) releaseResponseWait(session, id, 'debugger detached');
  session.network = false;
  session.console = false;
  session.detachReason = null;
}

async function detachDebugIfIdle(session) {
  if (!session.attached || session.network || session.console) return;
  scheduleDebugDetach(session, 'idle');
}

async function detachAllDebugSessions(reason = 'cleanup') {
  const sessions = [...debugSessions.values()];
  for (const session of sessions) {
    session.requests.clear();
    session.requestOrder = [];
    session.logs = [];
    await detachDebugSession(session, reason);
  }
  debugSessions.clear();
}

// 期望 JSON 与响应体大小限制：响应体只在扩展内读取和校验，不回传正文。
const MAX_EXPECT_JSON_BYTES = 64 * 1024;
const MAX_RESPONSE_BODY_BYTES = 1024 * 1024;

function utf8ByteLength(value) {
  const text = String(value ?? '');
  let bytes = 0;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xD800 && code <= 0xDBFF && i + 1 < text.length) {
      const next = text.charCodeAt(i + 1);
      if (next >= 0xDC00 && next <= 0xDFFF) {
        bytes += 4;
        i++;
      } else bytes += 3;
    } else bytes += 3;
  }
  return bytes;
}

function decodeBase64Bytes(raw) {
  const clean = String(raw ?? '').replace(/\s+/g, '');
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  if (clean.length % 4 === 1) throw new Error('invalid base64 body');
  const padding = clean.endsWith('==') ? 2 : clean.endsWith('=') ? 1 : 0;
  const bytes = new Uint8Array(Math.max(0, Math.floor(clean.length * 3 / 4) - padding));
  let out = 0;
  let buffer = 0;
  let bits = 0;
  for (let i = 0; i < clean.length; i++) {
    const ch = clean[i];
    if (ch === '=') break;
    const value = alphabet.indexOf(ch);
    if (value < 0) throw new Error('invalid base64 body');
    buffer = (buffer << 6) | value;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      bytes[out++] = (buffer >> bits) & 0xff;
      buffer &= bits ? (1 << bits) - 1 : 0;
    }
  }
  return bytes.subarray(0, out);
}

function utf8Decode(bytes) {
  let out = '';
  const chars = [];
  for (let i = 0; i < bytes.length;) {
    const b0 = bytes[i++];
    let code = 0xFFFD;
    if (b0 < 0x80) code = b0;
    else if (b0 >= 0xC2 && b0 <= 0xDF && i < bytes.length) {
      const b1 = bytes[i++];
      if ((b1 & 0xC0) === 0x80) code = ((b0 & 0x1F) << 6) | (b1 & 0x3F);
      else i--;
    } else if (b0 >= 0xE0 && b0 <= 0xEF && i + 1 < bytes.length) {
      const b1 = bytes[i++], b2 = bytes[i++];
      if ((b1 & 0xC0) === 0x80 && (b2 & 0xC0) === 0x80) {
        const value = ((b0 & 0x0F) << 12) | ((b1 & 0x3F) << 6) | (b2 & 0x3F);
        if (value >= 0x800) code = value;
      } else i -= 2;
    } else if (b0 >= 0xF0 && b0 <= 0xF4 && i + 2 < bytes.length) {
      const b1 = bytes[i++], b2 = bytes[i++], b3 = bytes[i++];
      if ((b1 & 0xC0) === 0x80 && (b2 & 0xC0) === 0x80 && (b3 & 0xC0) === 0x80) {
        const value = ((b0 & 0x07) << 18) | ((b1 & 0x3F) << 12) | ((b2 & 0x3F) << 6) | (b3 & 0x3F);
        if (value >= 0x10000 && value <= 0x10FFFF) code = value;
      } else i -= 3;
    }
    chars.push(code);
    if (chars.length >= 2048) {
      out += String.fromCodePoint(...chars);
      chars.length = 0;
    }
  }
  if (chars.length) out += String.fromCodePoint(...chars);
  return out;
}

function responseHeaderLength(headers) {
  if (!headers || typeof headers !== 'object') return null;
  for (const key of Object.keys(headers)) {
    if (key.toLowerCase() === 'content-length') {
      const value = Number(headers[key]);
      return Number.isFinite(value) && value >= 0 ? value : null;
    }
  }
  return null;
  return null;
}

// 点击可用“POST /api/save”限定方法和路径。普通 URL 子串保持兼容。
function urlMatchesWait(entry, url) {
  if (typeof url !== 'string' || !url.includes(entry.url)) return false;
  if (!entry.exactPath) return true;
  try { return new URL(url).pathname === entry.url; }
  catch { return false; }
}

function validateExpectJson(value) {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error('expectJson must be a JSON object');
  }
  if (utf8ByteLength(JSON.stringify(value)) > MAX_EXPECT_JSON_BYTES) {
    throw new Error(`expectJson exceeds ${MAX_EXPECT_JSON_BYTES} bytes`);
  }
}

function jsonValueEqual(actual, expected) {
  if (actual === expected) return true;
  if (actual === null || expected === null || typeof actual !== 'object' || typeof expected !== 'object') return false;
  const actualArray = Array.isArray(actual);
  const expectedArray = Array.isArray(expected);
  if (actualArray !== expectedArray) return false;
  if (expectedArray) {
    if (actual.length !== expected.length) return false;
    for (let i = 0; i < expected.length; i++) {
      if (!jsonValueEqual(actual[i], expected[i])) return false;
    }
    return true;
  }
  const actualKeys = Object.keys(actual);
  const expectedKeys = Object.keys(expected);
  if (actualKeys.length !== expectedKeys.length) return false;
  for (const key of expectedKeys) {
    if (!Object.prototype.hasOwnProperty.call(actual, key) || !jsonValueEqual(actual[key], expected[key])) return false;
  }
  return true;
}

function expectJsonFieldDifference(actual, expected) {
  if (actual === null || typeof actual !== 'object' || Array.isArray(actual)) {
    return 'response body is not a JSON object';
  }
  for (const key of Object.keys(expected)) {
    if (!Object.prototype.hasOwnProperty.call(actual, key)) return `missing field ${JSON.stringify(key)}`;
    if (!jsonValueEqual(actual[key], expected[key])) return `field ${JSON.stringify(key)} does not match`;
  }
  return null;
}

// Arm and acknowledge before the caller clicks. Keep the first matching event
// even if it arrives before the caller asks for the result.
function resolveResponseWait(session, entry, outcome) {
  if (!entry || entry.done) return;
  if (session.responseWaiters?.get(entry.id) !== entry) return;
  entry.done = true;
  clearTimeout(entry.timer);
  entry.outcome = outcome;
  const waiters = entry.waiters || [];
  entry.waiters = [];
  for (const resolve of waiters) resolve(outcome);
}


function waitResponseOutcome(entry) {
  if (entry.done) return Promise.resolve(entry.outcome);
  return new Promise(resolve => (entry.waiters ??= []).push(resolve));
}


function releaseResponseWait(session, id, error) {
  const entry = session.responseWaiters?.get(id);
  if (!entry) return;
  clearTimeout(entry.timer);
  session.responseWaiters.delete(id);
  if (!entry.done) {
    entry.done = true;
    entry.outcome = entry.lastError
      ? { ok: false, error: entry.lastError, ...(entry.lastResponse ? { response: entry.lastResponse } : {}) }
      : { ok: false, error };
    const waiters = entry.waiters || [];
    entry.waiters = [];
    for (const resolve of waiters) resolve(entry.outcome);
  }
  if (!session.responseWaiters.size && session.attached && !session.network) {
    chrome.debugger.sendCommand({ tabId: session.tabId }, 'Network.disable', {}).catch(() => {});
    scheduleDebugDetach(session, 'network-wait');
  }
}

function validateMatchRequest(value) {
  if (typeof value === 'string') {
    if (!value.trim()) throw new Error('match-request must not be empty');
    if (utf8ByteLength(value) > MAX_EXPECT_JSON_BYTES) {
      throw new Error(`match-request exceeds ${MAX_EXPECT_JSON_BYTES} bytes`);
    }
    return;
  }
  if (value === null || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error('match-request must be a non-empty string or JSON object');
  }
  if (utf8ByteLength(JSON.stringify(value)) > MAX_EXPECT_JSON_BYTES) {
    throw new Error(`match-request exceeds ${MAX_EXPECT_JSON_BYTES} bytes`);
  }
}

function requestMatchesWait(entry, request) {
  const expected = entry.matchRequest;
  if (expected == null) return true;
  const postData = typeof request?.postData === 'string' ? request.postData : '';
  const url = typeof request?.url === 'string' ? request.url : '';
  if (typeof expected === 'string') {
    return postData.includes(expected) || url.includes(expected);
  }
  if (!postData) return false;
  try {
    const parsed = JSON.parse(postData);
    return expectJsonFieldDifference(parsed, expected) === null;
  } catch (_) {
    return false;
  }
}

function hasOtherInflight(entry, currentId) {
  if (entry.candidates?.length > 0) return true;
  if (entry.pendingResponses) {
    for (const id of entry.pendingResponses.keys()) {
      if (id !== currentId) return true;
    }
  }
  if (entry.fresh && entry.started) {
    for (const id of entry.started.keys()) {
      if (id !== currentId) return true;
    }
  }
  return false;
}

function drainJsonResponseCandidates(session, entry) {
  if (entry.done || entry.checking || !entry.candidates?.length) return;
  entry.checking = true;
  (async () => {
    try {
      while (!entry.done && entry.candidates.length) {
        if (session.responseWaiters?.get(entry.id) !== entry) return;
        const item = entry.candidates.shift();
        const { requestId, response, headers, encodedDataLength } = item;
        entry.started?.delete(requestId);
        const failOrContinue = (message) => {
          const fullError = `expect-json: ${message}`;
          if (hasOtherInflight(entry, requestId)) {
            entry.lastError = fullError;
            entry.lastResponse = response;
            return false;
          }
          resolveResponseWait(session, entry, { ok: false, error: fullError, response });
          return true;
        };
        const contentLength = responseHeaderLength(headers);
        if (contentLength !== null && contentLength > MAX_RESPONSE_BODY_BYTES) {
          if (failOrContinue(`response body exceeds ${MAX_RESPONSE_BODY_BYTES} bytes`)) return;
          continue;
        }
        if (typeof encodedDataLength === 'number' && Number.isFinite(encodedDataLength) && encodedDataLength > MAX_RESPONSE_BODY_BYTES) {
          if (failOrContinue(`response body exceeds ${MAX_RESPONSE_BODY_BYTES} bytes`)) return;
          continue;
        }
        try {
          if (!session.attached) throw new Error('debugger detached');
          const body = await chrome.debugger.sendCommand({ tabId: session.tabId }, 'Network.getResponseBody', { requestId });
          if (session.responseWaiters?.get(entry.id) !== entry || entry.done) return;
          let text;
          if (body?.base64Encoded) {
            const bytes = decodeBase64Bytes(body.body);
            if (bytes.length > MAX_RESPONSE_BODY_BYTES) {
              if (failOrContinue(`response body exceeds ${MAX_RESPONSE_BODY_BYTES} bytes`)) return;
              continue;
            }
            text = utf8Decode(bytes);
          } else {
            text = String(body?.body ?? '');
            if (utf8ByteLength(text) > MAX_RESPONSE_BODY_BYTES) {
              if (failOrContinue(`response body exceeds ${MAX_RESPONSE_BODY_BYTES} bytes`)) return;
              continue;
            }
          }
          let parsed;
          try {
            parsed = JSON.parse(text);
          } catch (_) {
            if (failOrContinue('response body is not valid JSON')) return;
            continue;
          }
          const difference = expectJsonFieldDifference(parsed, entry.expectJson);
          if (difference) {
            if (failOrContinue(difference)) return;
            continue;
          }
          resolveResponseWait(session, entry, { ok: true, response });
          return;
        } catch (error) {
          if (session.responseWaiters?.get(entry.id) !== entry || entry.done) return;
          if (failOrContinue(`could not read response body: ${error?.message || error}`)) return;
        }
      }
    } finally {
      entry.checking = false;
      if (!entry.done && entry.candidates?.length) drainJsonResponseCandidates(session, entry);
    }
  })();
}

async function handleNetworkWait(msg, sender) {
  try {
    const tabId = resolveTabId(msg, sender);
    const session = getDebugSession(tabId);
    const entries = session.responseWaiters ??= new Map();
    const { id, phase } = msg;
    if (!id) throw new Error('missing network wait id');
    if (phase === 'arm') {
      if (!msg.url || typeof msg.url !== 'string' || entries.has(id)) throw new Error('invalid network wait');
      const expectJson = msg.expectJson ?? null;
      if (expectJson !== null) validateExpectJson(expectJson);
      const matchRequest = msg.matchRequest ?? null;
      if (matchRequest !== null) validateMatchRequest(matchRequest);
      // Share attach across concurrent waiters for this tab.
      session.networkReady ??= (async () => {
        await ensureDebugAttached(session);
        if (!session.network && !entries.size) {
          try {
            await chrome.debugger.sendCommand({ tabId }, 'Network.enable', {});
          } catch (error) {
            scheduleDebugDetach(session, 'network-wait-error');
            throw error;
          }
        }
      })().finally(() => { session.networkReady = null; });
      await session.networkReady;
      const fresh = msg.fresh === true;
      const strict = fresh && /^(GET|POST|PUT|PATCH|DELETE|HEAD) (\/[^?#\s]*)$/.exec(msg.url);
      const url = strict ? strict[2] : msg.url;
      const exactPath = !!strict;
      const now = Date.now();
      const ttl = Number(msg.ttl);
      const deadline = now + (Number.isFinite(ttl) && ttl > 0 ? ttl : 0);
      const timer = setTimeout(() => releaseResponseWait(session, id, 'response timeout'), Math.max(1, deadline - now));
      entries.set(id, {
        id, url, expectJson, matchRequest, exactPath, method: strict ? strict[1] : null,
        fresh,
        activatedAt: fresh ? now / 1000 : null,
        started: new Map(),
        pendingResponses: new Map(),
        candidates: [],
        checking: false,
        lastError: null,
        lastResponse: null,
        timer, done: false, outcome: null, waiters: [],
      });
      return { ok: true, armed: id };
    }
    if (phase === 'cancel') {
      releaseResponseWait(session, id, 'cancelled');
      return { ok: true };
    }
    const entry = entries.get(id);
    if (!entry || phase !== 'take') throw new Error('network wait expired or detached');
    clearTimeout(entry.timer);
    if (!entry.done) entry.timer = setTimeout(() => releaseResponseWait(session, id, 'response timeout'), msg.ttl);
    const outcome = await waitResponseOutcome(entry);
    releaseResponseWait(session, id, 'finished');
    return outcome;
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

async function handleNetworkStart(msg, sender) {
  try {
    const tabId = resolveTabId(msg, sender);
    const session = getDebugSession(tabId);
    await ensureDebugAttached(session);
    await chrome.debugger.sendCommand({ tabId }, 'Network.enable', {});
    session.network = true;
    return { ok: true, status: 'started', tabId, count: session.requestOrder.length };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

async function handleNetworkList(msg, sender) {
  try {
    const tabId = resolveTabId(msg, sender);
    const session = getDebugSession(tabId);
    const filter = String(msg.filter || '').toLowerCase();
    const limit = Math.max(1, Math.min(Number(msg.limit || 100), 1000));
    let items = session.requestOrder.map(id => session.requests.get(id)).filter(Boolean);
    if (filter) {
      items = items.filter(item => [item.url, item.method, item.status, item.mimeType, item.resourceType].some(v => String(v || '').toLowerCase().includes(filter)));
    }
    items = items.slice(-limit).map(summarizeRequest);
    return { ok: true, status: session.network ? 'started' : 'stopped', tabId, count: items.length, requests: items };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

async function handleNetworkDetail(msg, sender) {
  try {
    const tabId = resolveTabId(msg, sender);
    const requestId = String(msg.requestId || '');
    const session = getDebugSession(tabId);
    const item = session.requests.get(requestId);
    if (!item) return { ok: false, error: 'unknown requestId: ' + requestId };
    const detail = Object.assign({}, item);
    if (item.completed && !item.failed && session.attached) {
      try {
        const body = await chrome.debugger.sendCommand({ tabId }, 'Network.getResponseBody', { requestId });
        detail.body = truncateText(body.body || '', 20000);
        detail.base64Encoded = !!body.base64Encoded;
        detail.bodyTruncated = String(body.body || '').length > 20000;
      } catch (e) {
        detail.bodyError = e.message;
      }
    }
    return { ok: true, tabId, request: detail };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

async function handleNetworkClear(msg, sender) {
  try {
    const tabId = resolveTabId(msg, sender);
    const session = getDebugSession(tabId);
    session.requests.clear();
    session.requestOrder = [];
    return { ok: true, status: 'cleared', tabId };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

async function handleNetworkStop(msg, sender) {
  try {
    const tabId = resolveTabId(msg, sender);
    const session = getDebugSession(tabId);
    if (session.responseWaiters?.size) {
      session.network = false;
      session.requests.clear();
      session.requestOrder = [];
      return { ok: true, status: 'stopped', cleared: true, tabId };
    }
    if (session.attached) {
      try { await chrome.debugger.sendCommand({ tabId }, 'Network.disable', {}); } catch (_) {}
    }
    session.network = false;
    session.requests.clear();
    session.requestOrder = [];
    await detachDebugIfIdle(session);
    return { ok: true, status: 'stopped', cleared: true, tabId };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

const tabWaiters = new Map();
const MAX_TAB_WAIT_CANDIDATES = 32;

function tabWaitPayload(tab) {
  return {
    id: tab.id,
    url: tab.url ?? tab.pendingUrl ?? '',
    title: tab.title || '',
    windowId: tab.windowId ?? null,
    openerTabId: tab.openerTabId ?? null
  };
}

function settleTabWait(entry, outcome) {
  if (!entry || entry.done) return;
  entry.done = true;
  clearTimeout(entry.timer);
  entry.resolve(outcome);
}

function releaseTabWait(id, error) {
  const entry = tabWaiters.get(id);
  if (!entry) return;
  clearTimeout(entry.timer);
  tabWaiters.delete(id);
  if (!entry.done) {
    entry.done = true;
    entry.resolve({ ok: false, error });
  }
}

function resolveTabWaitSuccess(entry, tab) {
  if (!entry || entry.done) return;
  settleTabWait(entry, { ok: true, tab: tabWaitPayload(tab) });
}

async function handleTabWait(msg, sender) {
  try {
    const tabId = resolveTabId(msg, sender);
    const { id, phase } = msg;
    if (!id) throw new Error('missing tab wait id');
    if (phase === 'arm') {
      if (tabWaiters.has(id)) throw new Error('invalid tab wait');
      const kind = msg.kind === 'newTab' ? 'newTab' : msg.kind === 'url' ? 'url' : null;
      if (!kind) throw new Error('invalid tab wait kind');
      if (kind === 'url' && (typeof msg.url !== 'string' || !msg.url)) throw new Error('invalid tab wait url');
      if (kind === 'newTab' && msg.url !== undefined && msg.url !== null && (typeof msg.url !== 'string' || !msg.url)) {
        throw new Error('invalid tab wait url');
      }
      let resolve;
      const result = new Promise(done => { resolve = done; });
      const entry = {
        id,
        kind,
        tabId,
        url: kind === 'newTab' ? (msg.url ?? null) : msg.url,
        candidates: new Set(),
        result,
        resolve,
        done: false,
        timer: null
      };
      entry.timer = setTimeout(() => releaseTabWait(id, 'tab wait timeout'), msg.ttl);
      tabWaiters.set(id, entry);
      return { ok: true, armed: id };
    }
    if (phase === 'cancel') {
      releaseTabWait(id, 'cancelled');
      return { ok: true };
    }
    const entry = tabWaiters.get(id);
    if (!entry || phase !== 'take') throw new Error('tab wait expired or cancelled');
    clearTimeout(entry.timer);
    if (!entry.done) entry.timer = setTimeout(() => releaseTabWait(id, 'tab wait timeout'), msg.ttl);
    // 点击后取值时再核对一次当前 URL，避免页面已在目标 URL 而不产生更新事件。
    if (entry.kind === 'url' && !entry.done && typeof chrome.tabs?.get === 'function') {
      try {
        const tab = await chrome.tabs.get(entry.tabId);
        if (!entry.done && String(tab?.url || tab?.pendingUrl || '').includes(entry.url)) {
          resolveTabWaitSuccess(entry, tab);
        }
      } catch (_) {}
    }
    const outcome = await entry.result;
    releaseTabWait(id, 'finished');
    return outcome;
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

function handleTabWaitCreated(tab) {
  if (!tab || !Number.isInteger(tab.id)) return;
  const url = String(tab.url || tab.pendingUrl || '');
  for (const entry of tabWaiters.values()) {
    if (entry.kind !== 'newTab' || entry.done) continue;
    // 只认当前点击标签页作为 opener 打开的新标签页。
    if (tab.openerTabId !== entry.tabId) continue;
    if (entry.candidates.size < MAX_TAB_WAIT_CANDIDATES) entry.candidates.add(tab.id);
    if (!entry.url || url.includes(entry.url)) resolveTabWaitSuccess(entry, tab);
  }
}

function handleTabWaitUpdated(tabId, changeInfo, tab) {
  if (!Number.isInteger(tabId)) return;
  const url = typeof changeInfo?.url === 'string' ? changeInfo.url : String(tab?.url || '');
  for (const entry of tabWaiters.values()) {
    if (entry.done) continue;
    if (entry.kind === 'url' && entry.tabId === tabId) {
      if (url.includes(entry.url)) {
        const info = Object.assign({}, tab && typeof tab === 'object' ? tab : {}, { id: tabId, url });
        resolveTabWaitSuccess(entry, info);
      }
    } else if (entry.kind === 'newTab' && entry.candidates?.has(tabId)) {
      if (entry.url && url.includes(entry.url)) {
        const info = Object.assign({}, tab && typeof tab === 'object' ? tab : {}, {
          id: tabId,
          url,
          openerTabId: entry.tabId
        });
        resolveTabWaitSuccess(entry, info);
      }
    }
  }
}

function handleTabWaitRemoved(tabId) {
  for (const entry of tabWaiters.values()) {
    if (entry.done) continue;
    if ((entry.kind === 'url' && entry.tabId === tabId) || (entry.kind === 'newTab' && entry.candidates?.has(tabId))) {
      settleTabWait(entry, { ok: false, error: 'tab was closed before wait completed' });
    }
  }
}

async function handleConsoleStart(msg, sender) {
  try {
    const tabId = resolveTabId(msg, sender);
    const session = getDebugSession(tabId);
    await ensureDebugAttached(session);
    await chrome.debugger.sendCommand({ tabId }, 'Runtime.enable', {});
    await chrome.debugger.sendCommand({ tabId }, 'Log.enable', {}).catch(() => null);
    session.console = true;
    return { ok: true, status: 'started', tabId, count: session.logs.length };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

async function handleConsoleList(msg, sender) {
  try {
    const tabId = resolveTabId(msg, sender);
    const session = getDebugSession(tabId);
    const level = String(msg.level || '').toLowerCase();
    const limit = Math.max(1, Math.min(Number(msg.limit || 100), 1000));
    let logs = session.logs;
    if (level) logs = logs.filter(item => String(item.level || '').toLowerCase() === level);
    return { ok: true, status: session.console ? 'started' : 'stopped', tabId, count: logs.length, logs: logs.slice(-limit) };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

async function handleConsoleClear(msg, sender) {
  try {
    const tabId = resolveTabId(msg, sender);
    const session = getDebugSession(tabId);
    session.logs = [];
    return { ok: true, status: 'cleared', tabId };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

async function handleConsoleStop(msg, sender) {
  try {
    const tabId = resolveTabId(msg, sender);
    const session = getDebugSession(tabId);
    if (session.attached) {
      try { await chrome.debugger.sendCommand({ tabId }, 'Runtime.disable', {}); } catch (_) {}
      try { await chrome.debugger.sendCommand({ tabId }, 'Log.disable', {}); } catch (_) {}
    }
    session.console = false;
    session.logs = [];
    await detachDebugIfIdle(session);
    return { ok: true, status: 'stopped', cleared: true, tabId };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

function summarizeRequest(item) {
  return {
    requestId: item.requestId,
    url: item.url,
    method: item.method,
    status: item.status,
    mimeType: item.mimeType,
    resourceType: item.resourceType,
    completed: !!item.completed,
    failed: !!item.failed,
    errorText: item.errorText,
    timestamp: item.timestamp
  };
}

function rememberRequest(session, requestId) {
  if (!session.requests.has(requestId)) session.requestOrder.push(requestId);
  while (session.requestOrder.length > 1000) {
    const old = session.requestOrder.shift();
    session.requests.delete(old);
  }
  let item = session.requests.get(requestId);
  if (!item) {
    item = { requestId };
    session.requests.set(requestId, item);
  }
  return item;
}

function pushLog(session, item) {
  session.logs.push(item);
  if (session.logs.length > 1000) session.logs.splice(0, session.logs.length - 1000);
}

function remoteObjectText(arg) {
  if (!arg) return '';
  if ('value' in arg) {
    if (typeof arg.value === 'string') return truncateText(arg.value, 2000);
    try { return truncateText(JSON.stringify(arg.value), 2000); } catch (_) { return String(arg.value); }
  }
  return truncateText(arg.description || arg.type || '', 2000);
}

function truncateText(text, max) {
  const value = String(text || '');
  return value.length > max ? value.slice(0, max) : value;
}

function onDebuggerEvent(source, method, params) {
  const tabId = source.tabId;
  if (!tabId) return;
  const session = debugSessions.get(tabId);
  if (!session) return;
  if (method === 'Network.requestWillBeSent' && session.responseWaiters?.size) {
    const requestId = params.requestId;
    const requestUrl = typeof params.request?.url === 'string' ? params.request.url : '';
    const wallTime = typeof params.wallTime === 'number' && Number.isFinite(params.wallTime) ? params.wallTime : null;
    for (const entry of session.responseWaiters.values()) {
      if (entry.done || (!entry.fresh && entry.matchRequest == null) || !requestId) continue;
      if (entry.fresh && (entry.activatedAt == null || (wallTime !== null && wallTime < entry.activatedAt))) continue;
      if (entry.method && params.request?.method !== entry.method) continue;
      if (!urlMatchesWait(entry, requestUrl)) continue;
      if (entry.matchRequest != null && !requestMatchesWait(entry, params.request)) continue;
      if (entry.started.size < 2048) entry.started.set(requestId, { url: requestUrl, wallTime });
    }
  }
  if (method === 'Network.responseReceived' && session.responseWaiters?.size && params.type !== 'Preflight') {
    const response = params.response || {};
    const { url, status, headers } = response;
    for (const entry of session.responseWaiters.values()) {
      if (entry.done || !urlMatchesWait(entry, url)) continue;
      if ((entry.fresh || entry.matchRequest != null) && !entry.started?.has(params.requestId)) continue;
      const metadata = { requestId: params.requestId, url, status, resourceType: params.type };
      if (entry.expectJson) {
        const contentLength = responseHeaderLength(headers);
        if (contentLength !== null && contentLength > MAX_RESPONSE_BODY_BYTES) {
          entry.started?.delete(params.requestId);
          const errMsg = `expect-json: response body exceeds ${MAX_RESPONSE_BODY_BYTES} bytes`;
          if (hasOtherInflight(entry, params.requestId)) {
            entry.lastError = errMsg;
            entry.lastResponse = metadata;
          } else {
            resolveResponseWait(session, entry, { ok: false, error: errMsg, response: metadata });
          }
        } else {
          entry.pendingResponses.set(params.requestId, { requestId: params.requestId, response: metadata, headers });
        }
      } else {
        resolveResponseWait(session, entry, { ok: true, response: metadata });
      }
    }
  }
  if (session.responseWaiters?.size && method === 'Network.loadingFinished') {
    for (const entry of session.responseWaiters.values()) {
      if (!entry.expectJson || entry.done) continue;
      const pending = entry.pendingResponses?.get(params.requestId);
      if (!pending) continue;
      entry.pendingResponses.delete(params.requestId);
      if ((entry.fresh || entry.matchRequest != null) && !entry.started?.has(params.requestId)) continue;
      entry.candidates.push({ ...pending, encodedDataLength: params.encodedDataLength });
      drainJsonResponseCandidates(session, entry);
    }
  }
  if (session.responseWaiters?.size && method === 'Network.loadingFailed') {
    for (const entry of session.responseWaiters.values()) {
      if (entry.done) continue;
      const pending = entry.pendingResponses?.get(params.requestId);
      if (pending) {
        entry.pendingResponses.delete(params.requestId);
        entry.started?.delete(params.requestId);
        const errMsg = `expect-json: response failed: ${params.errorText || 'network error'}`;
        if (hasOtherInflight(entry, params.requestId)) {
          entry.lastError = errMsg;
          entry.lastResponse = pending.response;
        } else {
          resolveResponseWait(session, entry, { ok: false, error: errMsg, response: pending.response });
        }
        continue;
      }
      if ((!entry.fresh && entry.matchRequest == null) || !entry.started?.has(params.requestId)) continue;
      const started = entry.started.get(params.requestId);
      entry.started.delete(params.requestId);
      if (!started?.url || !urlMatchesWait(entry, started.url)) continue;
      const message = `response failed: ${params.errorText || 'network error'}`;
      const errMsg = entry.expectJson ? `expect-json: ${message}` : message;
      if (hasOtherInflight(entry, params.requestId)) {
        entry.lastError = errMsg;
      } else {
        resolveResponseWait(session, entry, { ok: false, error: errMsg });
      }
    }
  }
  // Temporary listeners must not populate the user's network recording.
  if (method.startsWith('Network.') && !session.network) return;
  if (method === 'Network.requestWillBeSent') {
    const item = rememberRequest(session, params.requestId);
    item.url = params.request?.url || item.url;
    item.method = params.request?.method || item.method;
    item.resourceType = params.type || item.resourceType;
    item.timestamp = params.wallTime || params.timestamp || item.timestamp;
    item.requestHeaders = params.request?.headers;
  } else if (method === 'Network.responseReceived') {
    const item = rememberRequest(session, params.requestId);
    item.status = params.response?.status;
    item.statusText = params.response?.statusText;
    item.mimeType = params.response?.mimeType;
    item.responseHeaders = params.response?.headers;
    item.url = params.response?.url || item.url;
    item.resourceType = params.type || item.resourceType;
  } else if (method === 'Network.loadingFinished') {
    const item = rememberRequest(session, params.requestId);
    item.completed = true;
    item.encodedDataLength = params.encodedDataLength;
  } else if (method === 'Network.loadingFailed') {
    const item = rememberRequest(session, params.requestId);
    item.completed = true;
    item.failed = true;
    item.errorText = params.errorText;
  } else if (method === 'Runtime.consoleAPICalled') {
    pushLog(session, {
      level: params.type || 'log',
      text: (params.args || []).map(remoteObjectText).join(' '),
      timestamp: params.timestamp || Date.now(),
      url: params.stackTrace?.callFrames?.[0]?.url || '',
      line: params.stackTrace?.callFrames?.[0]?.lineNumber,
      column: params.stackTrace?.callFrames?.[0]?.columnNumber
    });
  } else if (method === 'Runtime.exceptionThrown') {
    pushLog(session, {
      level: 'error',
      text: params.exceptionDetails?.text || params.exceptionDetails?.exception?.description || 'exception thrown',
      timestamp: params.timestamp || Date.now(),
      url: params.exceptionDetails?.url || '',
      line: params.exceptionDetails?.lineNumber,
      column: params.exceptionDetails?.columnNumber
    });
  } else if (method === 'Log.entryAdded') {
    const e = params.entry || {};
    pushLog(session, {
      level: e.level || 'log',
      text: e.text || '',
      timestamp: e.timestamp || Date.now(),
      url: e.url || '',
      line: e.lineNumber,
      column: undefined
    });
  }
}

function onDebuggerDetach(source) {
  if (!source.tabId) return;
  chrome.alarms.clear(debugDetachAlarmName(source.tabId));
  const session = debugSessions.get(source.tabId);
  if (session) {
    invalidateAX(session);
    session.attached = false;
    for (const id of session.responseWaiters?.keys() || []) releaseResponseWait(session, id, 'debugger detached');
    session.network = false;
    session.console = false;
    session.detachReason = null;
  }
}

chrome.debugger.onEvent.addListener(onDebuggerEvent);
chrome.debugger.onDetach.addListener(onDebuggerDetach);



async function handleCloseTab(msg, sender) {
  try {
    const tabId = Number(msg.tabId || sender.tab?.id);
    if (!Number.isInteger(tabId) || tabId <= 0) throw new Error('tabId is required');
    const session = debugSessions.get(tabId);
    if (session?.attached) await detachDebugSession(session, 'close-tab');
    debugSessions.delete(tabId);
    await chrome.tabs.remove(tabId);
    return { ok: true, data: { status: 'success', tabId } };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

async function handleDebugClearAll() {
  const tabIds = [...debugSessions.keys()];
  await detachAllDebugSessions('debugClearAll');
  return { ok: true, status: 'cleared', tabs: tabIds.length };
}

async function handleOpenTab(msg) {
  try {
    const url = normalizeOpenUrl(msg.url);
    const active = msg.active !== false;
    if (msg.window === true) {
      // window 模式默认不聚焦，避免新窗口打断用户当前工作区。
      const win = await chrome.windows.create({ url, focused: msg.allowFocus === true });
      const tab = Array.isArray(win.tabs) && win.tabs.length ? win.tabs[0] : null;
      const group = tab?.id ? await groupTabIfRequested(tab.id, msg.groupTitle) : { ok: false, skipped: true, reason: 'window created without tab info' };
      return { ok: true, data: { id: tab?.id, url: tab?.url || url, title: tab?.title || '', active: !!tab?.active, windowId: win.id, window: true, group } };
    }
    const tab = await chrome.tabs.create({ url, active });
    const group = await groupTabIfRequested(tab.id, msg.groupTitle);
    // 默认创建/激活标签页但不聚焦浏览器窗口，避免打断当前工作区。
    if (active && msg.allowFocus === true && tab.windowId) await chrome.windows.update(tab.windowId, { focused: true });
    return { ok: true, data: { id: tab.id, url: tab.url || url, title: tab.title || '', active: tab.active, windowId: tab.windowId, window: false, group } };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

async function groupTabIfRequested(tabId, title) {
  const cleanTitle = String(title || '').trim();
  if (!cleanTitle) return null;
  if (!chrome.tabs?.group || !chrome.tabGroups?.update) {
    return { ok: false, skipped: true, reason: 'tabGroups API unavailable' };
  }
  try {
    const existing = await findTabGroupByTitle(cleanTitle);
    const groupId = await chrome.tabs.group(existing ? { tabIds: tabId, groupId: existing.id } : { tabIds: tabId });
    await chrome.tabGroups.update(groupId, { title: cleanTitle });
    return { ok: true, id: groupId, title: cleanTitle };
  } catch (e) {
    // 分组只是整理标签，不影响打开页面的主流程。
    return { ok: false, skipped: true, reason: e.message };
  }
}

async function findTabGroupByTitle(title) {
  if (!chrome.tabGroups?.query) return null;
  const groups = await chrome.tabGroups.query({});
  return groups.find(group => group.title === title) || null;
}

function normalizeOpenUrl(url) {
  const raw = String(url || '').trim();
  if (!raw) throw new Error('url is required');
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(raw)) return raw;
  return 'https://' + raw;
}

async function handleBatch(msg, sender) {
  const R = [];
  const touchedSessions = new Set();
  const resolve$N = (params) => {
    const text = JSON.stringify(params || {}).replace(/"\$(\d+)\.([^"]+)"/g, (_, i, path) => {
      let value = R[+i];
      for (const key of path.split('.')) {
        if (value === null || value === undefined) break;
        value = value[key];
      }
      if (value === undefined) throw new Error(`batch 引用 $${i}.${path} 取不到值，上一条命令可能失败了`);
      return JSON.stringify(value);
    });
    return JSON.parse(text);
  };
  try {
    for (const c of msg.commands) {
      if (c.tabId === undefined && msg.tabId !== undefined) c.tabId = msg.tabId;
      if (c.cmd === 'cookies') {
        R.push(await handleCookies(c, sender));
      } else if (c.cmd === 'tabs') {
        const tabs = await queryScriptableTabs();
        R.push({ ok: true, data: tabs.map(t => ({ id: t.id, url: t.url, title: t.title, active: t.active, windowId: t.windowId })) });
      } else if (c.cmd === 'cdp') {
        const tabId = c.tabId || msg.tabId || sender.tab?.id;
        if (!tabId) throw new Error('no tabId');
        if (c.method === 'Page.bringToFront' && c.allowFocus !== true && msg.allowFocus !== true) {
          R.push({ skipped: true, reason: 'Page.bringToFront requires allowFocus=true' });
          continue;
        }
        const session = getDebugSession(tabId);
        await ensureDebugAttached(session);
        touchedSessions.add(session);
        const response = await chrome.debugger.sendCommand({ tabId }, c.method, resolve$N(c.params));
        // 控件描述在首项，后续只用节点编号。丢弃完整属性，减少跨进程传输。
        if (c.controlRefs && c.method === 'Runtime.evaluate') {
          const items = response?.result?.deepSerializedValue?.value;
          if (Array.isArray(items)) {
            for (let i = 1; i < items.length; i++) {
              items[i] = {value: {backendNodeId: items[i]?.value?.backendNodeId}};
            }
          }
        }
        R.push(response);
      } else {
        R.push({ ok: false, error: 'unknown cmd: ' + c.cmd });
      }
    }
    for (const session of touchedSessions) scheduleDebugDetach(session, 'batch-idle');
    return { ok: true, results: R };
  } catch (e) {
    for (const session of touchedSessions) scheduleDebugDetach(session, 'batch-error');
    return { ok: false, error: e.message, results: R };
  }
}

// 这些角色自身不会产生引用或上下文。逆序遍历保留未知角色和所有有效子节点的祖先。

const axInertRoles = new Set([
  '', 'none', 'generic', 'StaticText', 'InlineTextBox', 'paragraph', 'LineBreak',
  'list', 'listitem', 'ListMarker', 'group', 'image', 'code', 'emphasis', 'strong',
  'table', 'rowgroup', 'row', 'cell', 'columnheader', 'rowheader', 'separator',
]);

function compactAXTree(nodes) {
  const removed = new Set();
  const kept = [];
  // Drop sources, relatedNodes and properties. Preserve typed non-string
  // values so the daemon still uses its own number and boolean formatting.
  const field = ax => ax?.value == null ? undefined :
    typeof ax.value === 'string' ? { value: ax.value } : { type: ax.type, value: ax.value };
  for (let i = nodes.length - 1; i >= 0; --i) {
    const node = nodes[i];
    const children = node.childIds?.filter(id => !removed.has(id));
    if (!children?.length && axInertRoles.has(node.role?.value ?? '')) {
      removed.add(node.nodeId);
      continue;
    }
    kept.push({
      nodeId: node.nodeId,
      childIds: children?.length ? children : undefined,
      backendDOMNodeId: node.backendDOMNodeId,
      role: field(node.role), name: field(node.name),
      value: field(node.value), description: field(node.description),
    });
  }
  return { nodes: kept.reverse() };
}

async function handleCDP(msg, sender) {
  const tabId = msg.tabId || sender.tab?.id;
  if (!tabId) return { ok: false, error: 'no tabId' };
  if (msg.method === 'Page.bringToFront' && msg.allowFocus !== true) {
    return { ok: true, data: { skipped: true, reason: 'Page.bringToFront requires allowFocus=true' } };
  }
  const session = getDebugSession(tabId);
  try {
    await ensureDebugAttached(session);
    const result = msg.snapshotAX === 1 && msg.method === 'Accessibility.getFullAXTree'
      ? await readAXTree(session, msg)
      : await chrome.debugger.sendCommand({ tabId }, msg.method, msg.params || {});
    scheduleDebugDetach(session, 'cdp-idle');
    return { ok: true, data: result };
  } catch (e) {
    scheduleDebugDetach(session, 'cdp-error');
    return { ok: false, error: e.message };
  }
}
// Filter out chrome:// and other internal tabs that can't be scripted.
const isScriptable = (url, fileSchemeAccess = false) => !!url && (/^https?:/i.test(url) || (fileSchemeAccess && /^file:/i.test(url)));

async function queryScriptableTabs() {
  const fileSchemeAccess = await chrome.extension.isAllowedFileSchemeAccess();
  return (await chrome.tabs.query({})).filter(tab => isScriptable(tab.url, fileSchemeAccess));
}


async function injectContentScriptsIntoExistingTabs() {
  const tabs = await queryScriptableTabs();
  for (const tab of tabs) {
    try {
      await chrome.scripting.executeScript({
        target: { tabId: tab.id, allFrames: true },
        files: ['config.js', 'content.js']
      });
    } catch (e) {
      console.log('[TMWD-WS] Inject content script failed:', tab.id, e.message);
    }
  }
}

function buildDialogSuppressionScript(enabled) {
  if (!enabled) {
    return `(() => {
      const state = window.__TMWD_DIALOG_SUPPRESSION__;
      if (!state) return;
      state.count = Math.max(0, Number(state.count || 1) - 1);
      if (state.count > 0) return;
      try {
        window.alert = state.alert;
        window.confirm = state.confirm;
        window.prompt = state.prompt;
      } finally {
        delete window.__TMWD_DIALOG_SUPPRESSION__;
      }
    })()`;
  }
  return `(() => {
    const existing = window.__TMWD_DIALOG_SUPPRESSION__;
    if (existing) {
      existing.count = Number(existing.count || 1) + 1;
      return;
    }
    const state = {
      count: 1,
      alert: window.alert,
      confirm: window.confirm,
      prompt: window.prompt
    };
    window.__TMWD_DIALOG_SUPPRESSION__ = state;
    const toast = (type, msg) => {
      try { console.log('[TMWD] ' + type + ' suppressed during CLI command:', msg); } catch (_) {}
      try {
        const d = document.createElement('div');
        d.textContent = '[' + type + '] ' + msg;
        Object.assign(d.style, {
          position:'fixed', top:'12px', right:'12px', zIndex:'2147483647',
          background:'#222', color:'#fff', padding:'10px 18px', borderRadius:'8px',
          fontSize:'14px', maxWidth:'420px', wordBreak:'break-all',
          boxShadow:'0 4px 16px rgba(0,0,0,.3)', opacity:'1',
          transition:'opacity .5s', pointerEvents:'none'
        });
        (document.body || document.documentElement).appendChild(d);
        setTimeout(() => { d.style.opacity = '0'; }, 3000);
        setTimeout(() => { d.remove(); }, 3600);
      } catch (_) {}
    };
    window.alert = function(msg) { toast('alert', msg); };
    window.confirm = function(msg) { toast('confirm', msg); return true; };
    window.prompt = function(msg, def) { toast('prompt', msg); return def || null; };
  })()`;
}

async function setDialogSuppressionByScripting(tabId, enabled) {
  try {
    await chrome.scripting.executeScript({
      target: { tabId },
      world: 'MAIN',
      func: async (script) => await eval(script),
      args: [buildDialogSuppressionScript(enabled)]
    });
    return true;
  } catch (e) {
    console.log('[TMWD-WS] dialog suppression scripting failed:', e.message);
    return false;
  }
}

async function setDialogSuppressionByCdp(tabId, enabled) {
  try {
    await chrome.debugger.sendCommand({ tabId }, 'Runtime.evaluate', {
      expression: buildDialogSuppressionScript(enabled),
      awaitPromise: true,
      returnByValue: true
    });
    return true;
  } catch (e) {
    console.log('[TMWD-WS] dialog suppression CDP failed:', e.message);
    return false;
  }
}

// --- Shared page/CDP script builder core ---
function buildExecScript(code, errorHandler) {
  return `(async () => {
    function smartProcessResult(result) {
      if (result === null || result === undefined || typeof result !== 'object') return result;
      try { if (result.window === result && result.document) return '[Window: ' + (result.location?.href || 'about:blank') + ']'; } catch(_){}
      if (typeof jQuery !== 'undefined' && result instanceof jQuery) {
        const elements = []; for (let i = 0; i < result.length; i++) { if (result[i] && result[i].nodeType === 1) elements.push(result[i].outerHTML); } return elements;
      }
      if (result instanceof NodeList || result instanceof HTMLCollection) {
        const elements = []; for (let i = 0; i < result.length; i++) { if (result[i] && result[i].nodeType === 1) elements.push(result[i].outerHTML); } return elements;
      }
      if (result.nodeType === 1) return result.outerHTML;
      if (!Array.isArray(result) && typeof result === 'object' && 'length' in result && typeof result.length === 'number') {
        const firstElement = result[0];
        if (firstElement && firstElement.nodeType === 1) {
          const elements = []; const length = Math.min(result.length, 100);
          for (let i = 0; i < length; i++) { const elem = result[i]; if (elem && elem.nodeType === 1) elements.push(elem.outerHTML); } return elements;
        }
      }
      try { return JSON.parse(JSON.stringify(result, function(key, value) { if (typeof value === 'object' && value !== null) { if (value.nodeType === 1) return value.outerHTML; if (value === window || value === document) return '[Object]'; try { if (value.window === value && value.document) return '[Window]'; } catch(_){} } return value; })); } catch (e) { return '[无法序列化: ' + e.message + ']'; }
    }
    try {
      const jsCode = ${JSON.stringify(code)}.trim();
      const lines = jsCode.split(/\\r?\\n/).filter(l => l.trim());
      const lastLine = lines.length > 0 ? lines[lines.length - 1].trim() : '';
      const AsyncFunction = Object.getPrototypeOf(async function(){}).constructor;
      let r;
      function _air(c) { const ls = c.split(/\\r?\\n/); let i = ls.length - 1; while (i >= 0 && !ls[i].trim()) i--; if (i < 0) return c; const t = ls[i].trim(); if (/^(return |return;|return$|let |const |var |if |if\\(|for |for\\(|while |while\\(|switch|try |throw |class |function |async |import |export |\\/\\/|})/.test(t)) return c; ls[i] = ls[i].match(/^(\\s*)/)[1] + 'return ' + t; return ls.join('\\n'); }
      if (lastLine.startsWith('return')) {
        r = await (new AsyncFunction(jsCode))();
      } else {
        try {
          r = eval(jsCode);
          if (r instanceof Promise) r = await r;
        } catch (e) {
          if (!(e instanceof SyntaxError)) throw e;
          // eval 不接受顶层 return：这段是“语句体”，整段按函数体执行。
          // 只在最后一行补 return 会把单行多语句脚本截成第一句。
          if (/return/i.test(e.message)) r = await (new AsyncFunction(jsCode))();
          else if (/await/i.test(e.message)) r = await (new AsyncFunction(_air(jsCode)))();
          else throw e;
        }
      }
      return { ok: true, data: smartProcessResult(r) };
    } catch (e) {
      ${errorHandler}
    }
  })()`;
}

function buildPageScript(code) {
  return buildExecScript(code, `
      const errMsg = e.message || String(e);
      return { ok: false, error: { name: e.name || 'Error', message: errMsg, stack: e.stack || '' },
        csp: errMsg.includes('Refused to evaluate') || errMsg.includes('unsafe-eval') || errMsg.includes('Content Security Policy') };
  `);
}

function buildCdpScript(code) {
  return buildExecScript(code, `
      return { ok: false, error: { name: e.name || 'Error', message: e.message || String(e), stack: e.stack || '' } };
  `);
}

// --- WebSocket Client for TMWebDriver ---
let ws = null;

function normalizePort(port) {
  const value = Number(port);
  if (!Number.isInteger(value) || value < 1 || value > 65535) {
    throw new Error('端口必须是 1-65535');
  }
  if (value === CLI_API_PORT) {
    throw new Error('18767 是 agent-browser-cli API 端口，请换一个插件端口');
  }
  return value;
}

async function loadWsPort() {
  const data = await chrome.storage.local.get({ wsPort: DEFAULT_WS_PORT });
  wsPort = normalizePort(data.wsPort);
  return wsPort;
}

async function saveWsPort(port) {
  wsPort = normalizePort(port);
  await chrome.storage.local.set({ wsPort });
}

function getWsUrl() {
  return `ws://127.0.0.1:${wsPort}`;
}

// daemon 常态是按需启动的，探测不能一直固定 1 秒；失败后指数退避，连上再复位。
const PROBE_DELAY_KEY = 'tmwdProbeDelaySeconds';
const PROBE_DELAY_MIN = 1;
const PROBE_DELAY_MAX = 30;
let probeDelaySeconds = PROBE_DELAY_MIN;

async function loadProbeDelay() {
  try {
    const data = await chrome.storage.session.get({ [PROBE_DELAY_KEY]: PROBE_DELAY_MIN });
    const value = Number(data[PROBE_DELAY_KEY]);
    probeDelaySeconds = Number.isFinite(value) ? Math.min(Math.max(value, PROBE_DELAY_MIN), PROBE_DELAY_MAX) : PROBE_DELAY_MIN;
  } catch (_) {
    probeDelaySeconds = PROBE_DELAY_MIN;
  }
}

async function resetProbeDelay() {
  probeDelaySeconds = PROBE_DELAY_MIN;
  try { await chrome.storage.session.set({ [PROBE_DELAY_KEY]: probeDelaySeconds }); } catch (_) {}
}

function scheduleProbe() {
  // 用 alarm 才能跨过 MV3 service worker 的挂起；下一轮按退避后的间隔触发。
  chrome.alarms.create('tmwd-ws-probe', { delayInMinutes: probeDelaySeconds / 60 });
  probeDelaySeconds = Math.min(probeDelaySeconds * 2, PROBE_DELAY_MAX);
  try { chrome.storage.session.set({ [PROBE_DELAY_KEY]: probeDelaySeconds }).catch(() => {}); } catch (_) {}
}

function scheduleKeepalive() {
  // Keep SW alive while WS is connected (~25s, under 30s SW timeout)
  chrome.alarms.create('tmwd-ws-keepalive', { delayInMinutes: 0.4 }); // ~24s
}

async function isServerAlive() {
  try {
    const ctrl = new AbortController();
    setTimeout(() => ctrl.abort(), 2000);
    await fetch(`http://127.0.0.1:${wsPort}`, { signal: ctrl.signal });
    return true; // Got HTTP response → port is listening
  } catch (e) {
    return false; // Network error (connection refused) or timeout → server not alive
  }
}

chrome.alarms.onAlarm.addListener(async (alarm) => {
  if (alarm.name === 'tmwd-self-reload') {
    chrome.runtime.reload();
    return;
  }
  if (alarm.name.startsWith(DEBUG_DETACH_ALARM_PREFIX)) {
    const tabId = Number(alarm.name.slice(DEBUG_DETACH_ALARM_PREFIX.length));
    const session = debugSessions.get(tabId);
    if (session?.responseWaiters?.size) return;
    if (session?.attached && !session.network && !session.console) {
      await detachDebugSession(session, session.detachReason || 'delayed-idle');
    }
    return;
  }
  if (alarm.name === 'tmwd-ws-keepalive') {
    // Keepalive: ping to keep SW alive + detect dead connections
    if (ws && ws.readyState === WebSocket.OPEN) {
      try { ws.send('{"type":"ping"}'); } catch (_) {}
      scheduleKeepalive();
    } else {
      // Connection lost, switch to probe mode
      ws = null;
      detachAllDebugSessions('keepalive-lost').finally(() => scheduleProbe());
    }
  }
  if (alarm.name === 'tmwd-ws-probe') {
    if (ws && ws.readyState <= 1) return; // Already connected/connecting
    if (await isServerAlive()) {
      console.log('[TMWD-WS] Server detected, connecting...');
      connectWS();
    } else {
      scheduleProbe(); // Server not up, keep probing
    }
  }
});

async function handleWsExec(data) {
  const tabId = data.tabId;
  console.log('[TMWD-WS] Exec request', data.id, 'on tab', tabId);
  ws.send(JSON.stringify({ type: 'ack', id: data.id }));
  if (!tabId) {
    ws.send(JSON.stringify({ type: 'error', id: data.id, error: 'No tabId provided' }));
    return;
  }
  // Use onCreated listener to reliably capture new tabs (avoids race condition with query-diff)
  const newTabIds = new Set();
  const onCreated = (tab) => { newTabIds.add(tab.id); };
  chrome.tabs.onCreated.addListener(onCreated);
  await setDialogSuppressionByScripting(tabId, true);
  try {
    let res;
    try {
      const result = await chrome.scripting.executeScript({
        target: { tabId },
        world: 'MAIN',
        func: async (s) => await eval(s),
        args: [buildPageScript(data.code)]
      });
      res = result[0]?.result;
      if (res === null || res === undefined) {
        console.log('[TMWD-WS] executeScript returned null/undefined, treating as CSP issue');
        res = { ok: false, error: { name: 'Error', message: 'executeScript returned null (possible CSP or context issue)', stack: '' }, csp: true };
      }
    } catch (e) {
      console.log('[TMWD-WS] scripting.executeScript failed:', e.message);
      res = { ok: false, error: { name: e.name || 'Error', message: e.message || String(e), stack: e.stack || '' }, csp: true };
    }
    // CDP fallback for CSP-restricted pages
    if (res && !res.ok && res.csp) {
      console.log('[TMWD-WS] CDP fallback for tab', tabId);
      const wrappedCode = buildCdpScript(data.code);
      try {
        const session = getDebugSession(tabId);
        await ensureDebugAttached(session);
        await setDialogSuppressionByCdp(tabId, true);
        const cdpRes = await chrome.debugger.sendCommand({ tabId }, 'Runtime.evaluate', {
          expression: wrappedCode, awaitPromise: true, returnByValue: true
        });
        await setDialogSuppressionByCdp(tabId, false);
        scheduleDebugDetach(session, 'ws-exec-idle');
        if (cdpRes.exceptionDetails) {
          const desc = cdpRes.exceptionDetails.exception?.description || 'CDP Error';
          res = { ok: false, error: { name: 'Error', message: desc, stack: desc } };
        } else {
          res = cdpRes.result.value;
        }
      } catch (cdpErr) {
        try { await setDialogSuppressionByCdp(tabId, false); } catch (_) {}
        scheduleDebugDetach(getDebugSession(tabId), 'ws-exec-error');
        res = { ok: false, error: { name: 'Error', message: 'CDP fallback failed: ' + cdpErr.message, stack: '' } };
      }
    }
    // 只有调用方声明可能新开标签页时才等收敛窗口；老版本 daemon 没这个字段，按 200ms 兼容。
    const graceMs = Number.isFinite(data.graceMs) ? Math.max(0, Number(data.graceMs)) : 200;
    if (newTabIds.size === 0 && graceMs > 0) await new Promise(r => setTimeout(r, graceMs));
    chrome.tabs.onCreated.removeListener(onCreated);
    // Get full info for captured new tabs
    const newTabs = [];
    for (const id of newTabIds) {
      try { const t = await chrome.tabs.get(id); newTabs.push({id: t.id, url: t.url, title: t.title}); } catch (_) {}
    }
    if (res?.ok) {
      ws.send(JSON.stringify({ type: 'result', id: data.id, result: res.data ?? null, newTabs }));
    } else {
      console.log(res);
      ws.send(JSON.stringify({ type: 'error', id: data.id, error: res?.error || 'Unknown error', newTabs }));
    }
  } catch (e) {
    ws.send(JSON.stringify({ type: 'error', id: data.id, error: { name: e.name || 'Error', message: e.message || String(e), stack: e.stack || '' } }));
  } finally {
    await setDialogSuppressionByScripting(tabId, false);
    chrome.tabs.onCreated.removeListener(onCreated);
  }
}

async function connectWS() {
  await loadWsPort();
  if (ws && ws.readyState <= 1) return; // CONNECTING or OPEN
  const ready = await isServerAlive();
  // 启动事件和首次探测可能同时触发；等待期间另一路已连接时不能覆盖它。
  if (ws && ws.readyState <= 1) return;
  if (!ready) {
    console.warn('[TMWD-WS] Server not ready, retrying later:', getWsUrl());
    ws = null;
    scheduleProbe();
    return;
  }
  ws = null;
  const wsUrl = getWsUrl();
  console.log('[TMWD-WS] Connecting to', wsUrl);
  try {
    ws = new WebSocket(wsUrl);
  } catch (e) {
    console.error('[TMWD-WS] Constructor error:', e);
    ws = null;
    scheduleProbe();
    return;
  }
  const socket = ws;
  ws.onopen = async () => {
    console.log('[TMWD-WS] Connected!');
    scheduleKeepalive(); // Keep SW alive while connected
    resetProbeDelay();
    await loadClientIdentity();
    const tabs = await queryScriptableTabs();
    const fileAccess = await chrome.extension.isAllowedFileSchemeAccess();
    if (socket !== ws || socket.readyState !== WebSocket.OPEN) return;
    socket.send(JSON.stringify(withClientIdentity({
      type: 'ext_ready',
      extension_version: extensionVersion,
      file_scheme_access: fileAccess,
      tabs: tabs.map(t => ({ id: t.id, url: t.url, title: t.title }))
    })));
    console.log('[TMWD-WS] Sent ext_ready with', tabs.length, 'tabs');
  };
  ws.onmessage = async (event) => {
    try {
      const data = JSON.parse(event.data);
      if (data.id && data.code) {
        lastCommandAt = Date.now();
        let code = data.code;
        // If code is a JSON string representing an object, parse it
        if (typeof code === 'string') {
          try { const p = JSON.parse(code); if (p && typeof p === 'object') code = p; } catch (_) {}
        }
        if (typeof code === 'object' && code !== null && code.cmd) {
          // Custom protocol message → route to handleExtMessage
          if (code.tabId === undefined && data.tabId !== undefined) code.tabId = data.tabId;
          const res = await handleExtMessage(code, {});
          ws.send(JSON.stringify({ type: res.ok ? 'result' : 'error', id: data.id, result: res.data ?? res.results ?? res, error: res.error }));
        } else if (typeof code === 'string') {
          // Plain JS code
          await handleWsExec(data);
        } else if (typeof code === 'object' && code !== null) {
          // Object without cmd → legacy extension message
          const msg = code.tabId === undefined && data.tabId !== undefined ? { ...code, tabId: data.tabId } : code;
          const res = await handleExtMessage(msg, {});
          ws.send(JSON.stringify({ type: res.ok ? 'result' : 'error', id: data.id, result: res.data ?? res.results ?? res, error: res.error }));
        }
      }
    } catch (e) {
      console.error('[TMWD-WS] message parse error', e);
    }
  };
  ws.onclose = async () => {
    if (socket !== ws) return;
    console.log('[TMWD-WS] Disconnected');
    ws = null;
    // daemon crash/kill 时 server.rs 无法发送 debugClearAll，扩展必须自行释放 CDP attach。
    await detachAllDebugSessions('ws-close');
    scheduleProbe();
  };
  ws.onerror = (e) => {
    console.warn('[TMWD-WS] Connection warning:', e);
    // onclose will fire after this, which triggers reconnect
  };
}

function reconnectWS() {
  if (ws) {
    try { ws.onclose = null; ws.close(); } catch (_) {}
  }
  ws = null;
  chrome.alarms.clear('tmwd-ws-probe');
  chrome.alarms.clear('tmwd-ws-keepalive');
  connectWS();
}

// Initial connect + wake-up hooks
// 顶层不再重注入 content script：SW 每次重启都会跑这段，等于给所有标签页
// 反复执行 executeScript；已有页面的注入交给 onInstalled / onStartup。
loadProbeDelay().finally(() => connectWS());
chrome.runtime.onStartup.addListener(() => {
  connectWS();
  injectContentScriptsIntoExistingTabs();
});
chrome.runtime.onInstalled.addListener(() => {
  connectWS();
  injectContentScriptsIntoExistingTabs();
});

// Sync tab list on changes
async function sendTabsUpdate() {
  if (!ws || ws.readyState !== WebSocket.OPEN) return;
  const tabs = await queryScriptableTabs();
  await loadClientIdentity();
  const fileAccess = await chrome.extension.isAllowedFileSchemeAccess();
  if (ws?.readyState !== WebSocket.OPEN) return;
  ws.send(JSON.stringify(withClientIdentity({
    type: 'tabs_update',
    extension_version: extensionVersion,
    file_scheme_access: fileAccess,
    tabs: tabs.map(t => ({ id: t.id, url: t.url, title: t.title }))
  })));
}
chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  const session = debugSessions.get(tabId);
  if (session && (changeInfo.status || changeInfo.url)) invalidateAX(session);
  handleTabWaitUpdated(tabId, changeInfo, tab);
  if (changeInfo.status === 'complete') sendTabsUpdate();
});
chrome.tabs.onRemoved.addListener((tabId) => {
  handleTabWaitRemoved(tabId);
  sendTabsUpdate();
});
// 后台页创建新标签时，tabs.openerTabId 可能是前台页。按导航事件核对实际来源。
chrome.webNavigation?.onCreatedNavigationTarget?.addListener(({sourceTabId, tabId, url}) => {
  if (!tabWaiters.size) return;
  handleTabWaitCreated({id:tabId, openerTabId:sourceTabId, url});
});
chrome.tabs.onCreated.addListener((tab) => {
  if (!chrome.webNavigation?.onCreatedNavigationTarget) handleTabWaitCreated(tab);
  sendTabsUpdate();
});
