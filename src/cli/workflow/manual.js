// 人工录制器：只在隔离世界中运行，仅保存动作类型和 tag+nth-of-type 结构路径。
// 仅用字段标记过滤隐私控件。录制结果不保存标记、输入值或 URL。
(ops) => {
  const KEY = '__agent_browser_cli_manual_record__';
  const op = String(ops && ops.op || '');
  const marker = String(ops && ops.marker || '');
  if (!marker) return { ok: false, error: '缺少录制标识' };

  const current = globalThis[KEY];
  const existing = current && current.marker === marker ? current : null;

  const isSensitive = (el) => {
    if (!el || el.nodeType !== 1) return true;
    if (el.closest && el.closest('[data-sensitive],[data-private],[data-privacy],[data-secret]')) {
      return true;
    }
    const tag = String(el.localName || '').toLowerCase();
    if (tag !== 'input' && tag !== 'textarea' && tag !== 'select') return false;
    if (tag === 'input') {
      const type = String(el.getAttribute('type') || el.type || 'text').toLowerCase();
      // 密码、文件选择、隐藏字段即使派发 click/change 也不录制。
      if (type === 'password' || type === 'file' || type === 'hidden') return true;
    }
    const autocomplete = String(el.getAttribute('autocomplete') || '').toLowerCase();
    if (/(^|\s)(current-password|new-password|one-time-code|cc-[a-z0-9-]+)(\s|$)/.test(autocomplete)) {
      return true;
    }
    const hint = `${el.getAttribute('name') || ''} ${el.id || ''}`.toLowerCase();
    if (/(^|[^a-z0-9])(password|passwd|passcode|secret|token|otp|cvv|cvc|csc|ssn)([^a-z0-9]|$)/.test(hint)) {
      return true;
    }
    if (/card[-_ ]?(number|no)|credit[-_ ]?card|private[-_ ]?key/.test(hint)) return true;
    return false;
  };

  const changeAction = (el) => {
    const tag = String(el.localName || '').toLowerCase();
    if (tag === 'select') return 'select';
    if (tag === 'textarea') return 'fill';
    if (tag !== 'input') return null;
    const type = String(el.getAttribute('type') || el.type || 'text').toLowerCase();
    // 复选框和单选框由 click 记录一次，避免同一次人工操作产生重复步骤。
    if (type === 'checkbox' || type === 'radio') return null;
    if (['button', 'submit', 'reset', 'image', 'file', 'password', 'hidden'].includes(type)) {
      return null;
    }
    return 'fill';
  };

  const cssPath = (el) => {
    if (!el || el.nodeType !== 1 || el.ownerDocument !== document || !el.isConnected) return null;
    const root = el.getRootNode ? el.getRootNode() : document;
    if (root !== document) return null;
    const parts = [];
    let node = el;
    while (node && node.nodeType === 1) {
      const tag = String(node.localName || '').toLowerCase();
      // 只接受标准标签字符，拒绝自定义命名空间或异常节点拼接出 selector。
      if (!/^[a-z][a-z0-9-]*$/.test(tag)) return null;
      let index = 1;
      let sibling = node.previousElementSibling;
      while (sibling) {
        if (String(sibling.localName || '').toLowerCase() === tag) index++;
        sibling = sibling.previousElementSibling;
      }
      parts.unshift(`${tag}:nth-of-type(${index})`);
      if (!node.parentElement) break;
      node = node.parentElement;
    }
    if (!parts.length || !parts[0].startsWith('html:nth-of-type(')) return null;
    const selector = parts.join(' > ');
    try {
      if (document.querySelector(selector) !== el) return null;
    } catch (_) {
      return null;
    }
    return selector;
  };

  if (op === 'start') {
    if (current && typeof current.stop === 'function') {
      current.stop('replace');
      delete globalThis[KEY];
    }
    const expiresAt = Number(ops && ops.expiresAt);
    if (!Number.isFinite(expiresAt) || expiresAt <= 0) {
      return { ok: false, error: '录制时限无效' };
    }
    const actions = [];
    const controller = new AbortController();
    let stopped = false;
    let expired = false;
    let error = null;
    let timer = 0;

    const finish = (reason) => {
      if (reason === 'timeout') {
        expired = true;
        state.expired = true;
      }
      if (stopped) return;
      stopped = true;
      state.stopped = true;
      controller.abort();
      if (timer) clearTimeout(timer);
      timer = 0;
    };

    const state = {
      marker,
      expiresAt,
      actions,
      stopped: false,
      expired: false,
      error: null,
      stop: finish
    };

    const stopIfExpired = () => {
      if (stopped) return true;
      if (Date.now() >= expiresAt) {
        finish('timeout');
        return true;
      }
      return false;
    };

    const failLocate = (message) => {
      if (!error) error = message;
      state.error = error;
      finish('locate-error');
    };

    const elementOf = (target) => {
      if (!target) return null;
      if (target.nodeType === 1) return target;
      if (target.nodeType === 3 && target.parentElement) return target.parentElement;
      return null;
    };

    const record = (action, el) => {
      const selector = cssPath(el);
      if (!selector) {
        failLocate('无法定位页面事件目标（仅支持同一文档内的元素）');
        return;
      }
      actions.push({ action, target: selector });
    };

    const onClick = (event) => {
      if (!event.isTrusted) return;
      if (stopIfExpired()) return;
      const el = elementOf(event.target);
      if (!el) {
        failLocate('无法定位点击目标');
        return;
      }
      if (isSensitive(el)) return;
      record('click', el);
    };

    const onChange = (event) => {
      if (!event.isTrusted) return;
      if (stopIfExpired()) return;
      const el = elementOf(event.target);
      if (!el) {
        failLocate('无法定位变更目标');
        return;
      }
      if (isSensitive(el)) return;
      const action = changeAction(el);
      if (!action) return;
      record(action, el);
    };

    const arm = () => {
      if (stopped) return;
      const remaining = expiresAt - Date.now();
      if (remaining <= 0) {
        finish('timeout');
        return;
      }
      timer = setTimeout(arm, Math.min(remaining, 2147483647));
    };

    globalThis[KEY] = state;
    document.addEventListener('click', onClick, { capture: true, passive: true, signal: controller.signal });
    document.addEventListener('change', onChange, { capture: true, passive: true, signal: controller.signal });
    arm();
    return { ok: true };
  }

  if (op === 'read') {
    if (!existing) return { missing: true };
    if (!existing.stopped && Date.now() >= existing.expiresAt) existing.stop('timeout');
    return {
      missing: false,
      actions: existing.actions.map((entry) => ({ action: entry.action, target: entry.target })),
      expired: existing.expired || Date.now() >= existing.expiresAt,
      error: existing.error || null
    };
  }

  if (op === 'stop') {
    if (!existing) return { missing: true };
    if (Date.now() >= existing.expiresAt) existing.expired = true;
    const result = {
      missing: false,
      actions: existing.actions.map((entry) => ({ action: entry.action, target: entry.target })),
      expired: existing.expired,
      error: existing.error || null
    };
    existing.stop(String(ops && ops.reason || 'stop'));
    delete globalThis[KEY];
    return result;
  }

  return { ok: false, error: '未知人工录制操作' };
}
