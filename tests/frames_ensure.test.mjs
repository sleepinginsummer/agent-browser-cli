// CHROME=/path/to/chrome node --test tests/frames_ensure.test.mjs. No extension or daemon needed.
import test from 'node:test';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {existsSync, mkdtempSync, readFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {once} from 'node:events';
import vm from 'node:vm';

const chrome = process.env.CHROME || process.env.CHROME_BIN ||
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const background = readFileSync(new URL('../assets/browser_bridge/background.js', import.meta.url), 'utf8');

function extract(source, startText, endText) {
  const start = source.indexOf(startText);
  const end = source.indexOf(endText, start + startText.length);
  assert.ok(start >= 0 && end > start, `无法从 background.js 提取 ${startText}`);
  return source.slice(start, end);
}

const frameControlsSource = extract(background, 'function frameControls(options)', 'async function handleFrameControls');
const handleFrameControlsSource = extract(background, 'async function handleFrameControls', 'function axRevision');

async function openPage(t) {
  const profile = mkdtempSync(join(tmpdir(), 'frame-ensure-test-'));
  const proc = spawn(chrome, ['--headless', '--no-first-run', '--disable-background-networking',
    '--remote-debugging-pipe', `--user-data-dir=${profile}`, 'about:blank'],
    {stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe']});
  t.after(async () => {
    if (proc.exitCode == null && proc.signalCode == null) {
      const ended = once(proc, 'exit');
      proc.kill();
      await ended;
    }
    rmSync(profile, {recursive: true, force: true, maxRetries: 3});
  });
  let buffer = '', id = 0, sessionId;
  const pending = new Map();
  proc.stdio[4].setEncoding('utf8').on('data', data => {
    const chunks = (buffer + data).split('\0');
    buffer = chunks.pop();
    for (const chunk of chunks) {
      const msg = JSON.parse(chunk);
      pending.get(msg.id)?.(msg);
      pending.delete(msg.id);
    }
  });
  const call = (method, params = {}) => new Promise((resolve, reject) => {
    pending.set(++id, msg => msg.error ? reject(Error(msg.error.message)) : resolve(msg.result));
    proc.stdio[3].write(JSON.stringify({id, sessionId, method, params}) + '\0');
  });
  const {targetId} = await call('Target.createTarget', {url: 'about:blank'});
  ({sessionId} = await call('Target.attachToTarget', {targetId, flatten: true}));
  const evaluate = async (expression, contextId) => {
    const params = {expression, returnByValue: true, awaitPromise: true};
    if (contextId !== undefined) params.contextId = contextId;
    const {result, exceptionDetails} = await call('Runtime.evaluate', params);
    if (exceptionDetails) throw Error(exceptionDetails.exception?.description || exceptionDetails.text);
    return result.value;
  };
  return {call, evaluate};
}

test('frameControls @f click/fill --ensure 等待可见可用稳定且拒绝遮挡/只读/超时/失效/导航',
  {skip: !existsSync(chrome), timeout: 30000}, async t => {
  const {call: _call, evaluate} = await openPage(t);
  await evaluate(`(() => {
    document.body.innerHTML = \`
      <button id="go">go</button>
      <button id="moving">moving</button>
      <input id="field" aria-label="field" value="base">
      <div id="aria-wrap"><button id="aria-btn">aria</button></div>
      <div id="box" style="position:relative;width:320px;height:180px">
        <button id="covered">covered</button>
      </div>
      <div id="hide-wrap"><button id="hide-btn">hide</button></div>
    \`;
    window.clicks = 0;
    for (const id of ['go', 'moving', 'aria-btn', 'covered', 'hide-btn']) {
      document.getElementById(id).addEventListener('click', () => { window.clicks++; });
    }
    window.__fc = (${frameControlsSource});
  })()`);
  const snapshot = () => evaluate('window.__fc({mode:"snapshot",offset:0,limit:100})');
  const indexOf = (snap, name) => {
    const index = snap.rows.findIndex(row => row.name === name);
    assert.ok(index >= 0, `快照缺少控件 ${name}: ${JSON.stringify(snap.rows)}`);
    return index;
  };
  const act = async (snap, name, mode, extra = {}) => {
    const options = {mode, nonce: snap.nonce, index: indexOf(snap, name), ...extra};
    return evaluate(`(async () => {
      const start = performance.now();
      const result = await window.__fc(${JSON.stringify(options)});
      return {result, elapsed: performance.now() - start};
    })()`);
  };
  const rejectWith = async (promise, pattern) => {
    const {result, elapsed} = await promise;
    assert.equal(result.success, undefined);
    assert.match(String(result.error), pattern);
    return {result, elapsed};
  };

  // 禁用后变为可用：等待并点击一次。
  await evaluate('go.disabled = true');
  let snap = await snapshot();
  await evaluate('setTimeout(() => { go.disabled = false; }, 50), 0');
  let outcome = await act(snap, 'go', 'click', {ensure: true, waitMs: 800, intervalMs: 20});
  assert.equal(outcome.result.value?.success, true);
  assert.equal(await evaluate('window.clicks'), 1);

  // 持续禁用：在预算内超时并保留原因。
  await evaluate('go.disabled = true');
  snap = await snapshot();
  const disabled = await rejectWith(act(snap, 'go', 'click', {ensure: true, waitMs: 90, intervalMs: 20}),
    /ensure timeout: disabled/);
  assert.ok(disabled.elapsed >= 60 && disabled.elapsed < 1000, `超时耗时异常: ${disabled.elapsed}`);
  assert.equal(await evaluate('window.clicks'), 1);
  await evaluate('go.disabled = false');

  // 可见性：display:none、visibility:hidden、opacity:0、aria-hidden、inert。
  snap = await snapshot();
  await evaluate('go.style.display = "none"');
  await rejectWith(act(snap, 'go', 'click', {ensure: true, waitMs: 80, intervalMs: 20}),
    /ensure timeout: not visible or hidden/);
  await evaluate('go.style.display = ""; go.style.visibility = "hidden"');
  await rejectWith(act(snap, 'go', 'click', {ensure: true, waitMs: 80, intervalMs: 20}),
    /ensure timeout: not visible or hidden/);
  await evaluate('go.style.visibility = ""; go.style.opacity = "0"');
  await rejectWith(act(snap, 'go', 'click', {ensure: true, waitMs: 80, intervalMs: 20}),
    /ensure timeout: transparent/);
  await evaluate('go.style.opacity = ""');
  await evaluate('hideWrap = document.getElementById("hide-wrap")');
  await evaluate('hideWrap.setAttribute("aria-hidden", "true")');
  await rejectWith(act(snap, 'hide', 'click', {ensure: true, waitMs: 80, intervalMs: 20}),
    /ensure timeout: not visible or hidden/);
  await evaluate('hideWrap.removeAttribute("aria-hidden"); hideWrap.setAttribute("inert", "")');
  await rejectWith(act(snap, 'hide', 'click', {ensure: true, waitMs: 80, intervalMs: 20}),
    /ensure timeout: (not visible or hidden|disabled)/);
  await evaluate('hideWrap.removeAttribute("inert")');

  // aria-disabled 祖先同样阻止点击，移除后可以操作。
  await evaluate('document.getElementById("aria-wrap").setAttribute("aria-disabled", "true")');
  snap = await snapshot();
  await rejectWith(act(snap, 'aria', 'click', {ensure: true, waitMs: 80, intervalMs: 20}),
    /ensure timeout: disabled/);
  await evaluate('document.getElementById("aria-wrap").removeAttribute("aria-disabled")');
  const beforeAria = await evaluate('window.clicks');
  outcome = await act(snap, 'aria', 'click', {ensure: true, waitMs: 500, intervalMs: 20});
  assert.equal(outcome.result.value?.success, true);
  assert.equal(await evaluate('window.clicks'), beforeAria + 1);

  // fill 只读（readOnly / aria-readonly）等待，解除后成功；稍后解除也能等到。
  await evaluate('field.readOnly = true');
  snap = await snapshot();
  await rejectWith(act(snap, 'field', 'fill', {
    ensure: true, waitMs: 90, intervalMs: 20, payload: {value: 'no', append: false},
  }), /ensure timeout: read-only/);
  assert.equal(await evaluate('field.value'), 'base');
  await evaluate('field.readOnly = false; field.setAttribute("aria-readonly", "true")');
  await rejectWith(act(snap, 'field', 'fill', {
    ensure: true, waitMs: 90, intervalMs: 20, payload: {value: 'no', append: false},
  }), /ensure timeout: read-only/);
  await evaluate('field.removeAttribute("aria-readonly")');
  outcome = await act(snap, 'field', 'fill', {
    ensure: true, waitMs: 500, intervalMs: 20, payload: {value: 'ok', append: false},
  });
  assert.equal(outcome.result.value?.success, true);
  assert.equal(await evaluate('field.value'), 'ok');
  await evaluate('field.readOnly = true; setTimeout(() => { field.readOnly = false; }, 50), 0');
  outcome = await act(snap, 'field', 'fill', {
    ensure: true, waitMs: 800, intervalMs: 20, payload: {value: 'later', append: false},
  });
  assert.equal(outcome.result.value?.success, true);
  assert.equal(await evaluate('field.value'), 'later');

  // 当前 frame 内被覆盖：遮挡超时，覆盖移除后可操作。
  snap = await snapshot();
  await evaluate(`window.cover = document.body.appendChild(document.createElement('div'));
    cover.style = 'position:fixed;inset:0;z-index:99'; void 0`);
  const beforeCovered = await evaluate('window.clicks');
  await rejectWith(act(snap, 'covered', 'click', {ensure: true, waitMs: 90, intervalMs: 20}),
    /ensure timeout: obscured or outside viewport/);
  assert.equal(await evaluate('window.clicks'), beforeCovered);
  await evaluate('cover.remove()');
  outcome = await act(snap, 'covered', 'click', {ensure: true, waitMs: 500, intervalMs: 20});
  assert.equal(outcome.result.value?.success, true);
  assert.equal(await evaluate('window.clicks'), beforeCovered + 1);

  // 运动中的元素不稳定；停止运动后通过。
  await evaluate(`window.moveTimer = setInterval(() => {
    moving.style.transform = 'translateX(' + (performance.now() % 60) + 'px)';
  }, 10); void 0`);
  snap = await snapshot();
  await rejectWith(act(snap, 'moving', 'click', {ensure: true, waitMs: 160, intervalMs: 20}),
    /ensure timeout: unstable/);
  await evaluate('clearInterval(moveTimer); moving.style.transform = ""');
  outcome = await act(snap, 'moving', 'click', {ensure: true, waitMs: 500, intervalMs: 20});
  assert.equal(outcome.result.value?.success, true);

  // 重新快照使旧 nonce 立即过期。
  snap = await snapshot();
  await snapshot();
  const staleResnap = await rejectWith(act(snap, 'go', 'click', {ensure: true, waitMs: 500, intervalMs: 20}),
    /frame 引用失效/);
  assert.ok(staleResnap.elapsed < 250, `过期引用应立即拒绝: ${staleResnap.elapsed}`);

  // 元素从 DOM 移除：立即过期。
  snap = await snapshot();
  await evaluate('go.remove()');
  const staleRemoved = await rejectWith(act(snap, 'go', 'click', {ensure: true, waitMs: 500, intervalMs: 20}),
    /frame 引用失效/);
  assert.ok(staleRemoved.elapsed < 250, `移除元素应立即拒绝: ${staleRemoved.elapsed}`);

  // 等待期间元素被移除：立即过期，而不是等到超时。
  await evaluate(`document.body.insertAdjacentHTML('afterbegin', '<button id="go">go</button>');
    go.addEventListener('click', () => { window.clicks++; });
    go.disabled = true; void 0`);
  snap = await snapshot();
  await evaluate('setTimeout(() => document.getElementById("go").remove(), 40), 0');
  const staleWait = await rejectWith(act(snap, 'go', 'click', {ensure: true, waitMs: 600, intervalMs: 20}),
    /frame 引用失效/);
  assert.ok(staleWait.elapsed < 400, `等待中过期应立即拒绝: ${staleWait.elapsed}`);

  // 等待期间重新快照：旧引用立即过期。
  await evaluate(`document.body.insertAdjacentHTML('afterbegin', '<button id="go">go</button>');
    go.addEventListener('click', () => { window.clicks++; });
    go.disabled = true; void 0`);
  snap = await snapshot();
  await evaluate(`setTimeout(() => {
    window.__fc({mode:'snapshot', offset:0, limit:100});
  }, 40), 0`);
  const staleSnapshotWait = await rejectWith(act(snap, 'go', 'click', {ensure: true, waitMs: 600, intervalMs: 20}),
    /frame 引用失效/);
  assert.ok(staleSnapshotWait.elapsed < 400, `等待中重拍应立即拒绝: ${staleSnapshotWait.elapsed}`);
  await evaluate(`document.getElementById("go")?.remove();
    document.body.insertAdjacentHTML('afterbegin', '<button id="go">go</button>');
    document.getElementById("go").addEventListener('click', () => { window.clicks++; }); void 0`);

  // 快照后同文档导航：旧引用被拒绝。
  snap = await snapshot();
  await evaluate(`history.pushState({}, '', '#moved'); void 0`);
  const navBefore = await rejectWith(act(snap, 'go', 'click', {ensure: true, waitMs: 500, intervalMs: 20}),
    /导航/);
  assert.match(String(navBefore.result.error), /拒绝/);

  // 等待期间发生同文档导航：拒绝操作而不是继续等待或点击。
  snap = await snapshot();
  await evaluate(`go.disabled = true;
    setTimeout(() => history.pushState({}, '', '#moved-again'), 40); void 0`);
  const navDuring = await rejectWith(act(snap, 'go', 'click', {ensure: true, waitMs: 600, intervalMs: 20}),
    /导航/);
  assert.ok(navDuring.elapsed < 400, `导航应立即拒绝: ${navDuring.elapsed}`);
});

test('父 frame 遮挡无法从子 frame 的 @f --ensure 确认（如实保留该局限）',
  {skip: !existsSync(chrome), timeout: 20000}, async t => {
  const {call, evaluate} = await openPage(t);
  const childHtml = '<button id="inside" onclick="this.dataset.clicked=\'yes\'">inside</button>';
  await evaluate(`(() => {
    document.body.style.margin = '0';
    document.body.innerHTML =
      '<iframe id="f" style="position:fixed;left:0;top:0;width:300px;height:120px;border:0"></iframe>' +
      '<div id="cover" style="position:fixed;inset:0;z-index:99;background:rgba(255,0,0,.3)"></div>';
    window.__loaded = new Promise(resolve => {
      const frame = document.getElementById('f');
      frame.onload = () => resolve(true);
      frame.src = 'data:text/html,' + ${JSON.stringify(encodeURIComponent(childHtml))};
    });
  })()`);
  await evaluate('window.__loaded');
  assert.equal(await evaluate('document.elementFromPoint(10, 10)?.id'), 'cover');

  const tree = await call('Page.getFrameTree');
  const child = tree.frameTree.childFrames?.[0];
  assert.ok(child, '应存在子 frame');
  const {executionContextId} = await call('Page.createIsolatedWorld', {
    frameId: child.frame.id,
    worldName: 'agent-browser-cli-frame-test',
  });
  await evaluate(`window.__fc = (${frameControlsSource}); true`, executionContextId);
  const snap = await evaluate('window.__fc({mode:"snapshot",offset:0,limit:20})', executionContextId);
  assert.equal(snap.rows.length, 1);
  assert.equal(snap.rows[0].name, 'inside');
  const clicked = await evaluate(`window.__fc(${JSON.stringify({
    mode: 'click', nonce: snap.nonce, index: 0, ensure: true, waitMs: 500, intervalMs: 20,
  })})`, executionContextId);
  // 子文档命中测试看不到父页面覆盖层，因此这里会成功；这正是无法确认父 frame 遮挡的边界。
  assert.equal(clicked.value?.success, true);
  assert.equal(await evaluate('document.getElementById("inside").dataset.clicked', executionContextId), 'yes');
});

function loadFrameHandlers(executeScript) {
  const context = vm.createContext({
    chrome: {scripting: {executeScript}},
    console,
  });
  vm.runInContext(`${frameControlsSource}\n${handleFrameControlsSource}`, context,
    {filename: 'background-frame-controls.js'});
  return context;
}

test('handleFrameControls 传播 ensure 错误并拒绝导航/已移除 frame', async () => {
  let called = null;
  let context = loadFrameHandlers(async args => {
    called = args;
    return [{
      frameId: 12,
      result: {
        origin: 'https://example.test', title: 't', total: 2, nonce: 'abc',
        rows: [{role: 'button', name: '保存'}, {role: 'textbox', name: ''}],
      },
    }];
  });
  let result = await context.handleFrameControls({
    tabId: 7, frame: 12, options: {mode: 'snapshot', offset: 0, limit: 10},
  });
  assert.equal(result.ok, true);
  assert.deepEqual(JSON.parse(JSON.stringify(called.target)), {tabId: 7, frameIds: [12]});
  const frame = JSON.parse(JSON.stringify(result.data[0]));
  assert.deepEqual(frame.rows.map(row => row.ref), ['@f12-abc-0', '@f12-abc-1']);
  assert.equal(frame.nonce, undefined);

  result = await context.handleFrameControls({
    tabId: 7, frame: 'all', options: {mode: 'list'},
  });
  assert.equal(result.ok, true);
  assert.deepEqual(JSON.parse(JSON.stringify(called.target)), {tabId: 7, allFrames: true});

  called = null;
  context = loadFrameHandlers(async args => {
    called = args;
    return [];
  });
  result = await context.handleFrameControls({
    tabId: 7, frame: 'all', options: {mode: 'click', ensure: true},
  });
  assert.equal(result.ok, false);
  assert.match(result.error, /写操作必须指定 frame/);
  assert.equal(called, null);

  context = loadFrameHandlers(async () => [{frameId: 3, result: Promise.resolve({value: {success: true, tag: 'BUTTON'}})}]);
  result = await context.handleFrameControls({
    tabId: 7, frame: 3, options: {mode: 'click', ensure: true},
  });
  assert.equal(result.ok, true);
  assert.equal(result.data[0].value.success, true);

  context = loadFrameHandlers(async () => [{frameId: 3, result: {error: 'ensure timeout: read-only'}}]);
  result = await context.handleFrameControls({
    tabId: 7, frame: 3, options: {mode: 'fill', ensure: true},
  });
  assert.equal(result.ok, false);
  assert.equal(result.error, 'ensure timeout: read-only');

  context = loadFrameHandlers(async () => [{frameId: 3, result: {error: 'frame 引用失效，请重新获取该 frame 快照'}}]);
  result = await context.handleFrameControls({
    tabId: 7, frame: 3, options: {mode: 'click', ensure: true},
  });
  assert.equal(result.ok, false);
  assert.match(result.error, /引用失效/);
  assert.doesNotMatch(result.error, /导航/);

  context = loadFrameHandlers(async () => { throw Error('Frame with ID 12 was removed.'); });
  result = await context.handleFrameControls({
    tabId: 7, frame: 12, options: {mode: 'click', ensure: true},
  });
  assert.equal(result.ok, false);
  assert.match(result.error, /导航/);
  assert.match(result.error, /拒绝/);
  assert.match(result.error, /快照/);

  context = loadFrameHandlers(async () => [{frameId: 12, result: {error: 'frame 发生导航，已拒绝操作，请重新获取该 frame 快照'}}]);
  result = await context.handleFrameControls({
    tabId: 7, frame: 12, options: {mode: 'fill', ensure: true},
  });
  assert.equal(result.ok, false);
  assert.match(result.error, /导航/);
  assert.match(result.error, /拒绝/);

  context = loadFrameHandlers(async () => []);
  result = await context.handleFrameControls({
    tabId: 7, frame: 12, options: {mode: 'click', ensure: true},
  });
  assert.equal(result.ok, false);
  assert.match(result.error, /拒绝/);
});

test('Rust @f 分支只放开 click/fill --ensure 并传递等待预算', () => {
  const locator = readFileSync(new URL('../src/server/locator.rs', import.meta.url), 'utf8');
  const frames = readFileSync(new URL('../src/server/frames.rs', import.meta.url), 'utf8');
  assert.doesNotMatch(locator, /options\.ensure\s*\|\|\s*options\.filters\.active\(\)/);
  assert.match(locator, /frame 引用不支持主文档的语义筛选/);
  assert.match(locator, /matches!\(&action,\s*Action::Click\s*\|\s*Action::Fill\(_\)\)/);
  assert.match(locator, /frames::act\(state,\s*key,\s*target,\s*action,\s*options\.ensure,\s*timeout\)/);
  assert.match(frames, /"ensure"\s*:\s*ensure/);
  assert.match(frames, /"waitMs"\]\s*=\s*json!\(wait_ms\)/);
  assert.match(frames, /"intervalMs"\]\s*=\s*json!\(50\)/);
});
