import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import { readFileSync } from 'node:fs';
const bridge = readFileSync(new URL('../assets/browser_bridge/background.js', import.meta.url), 'utf8');

function harness(options = {}) {
  const calls = [];
  const bodies = options.bodies || {};
  const context = vm.createContext({ setTimeout, clearTimeout, URL, chrome: {
    alarms: { clear: async () => {}, create() {} },
    debugger: {
      attach: async () => calls.push('attach'),
      sendCommand: async (_, method, params = {}) => {
        calls.push(method);
        if (method === 'Network.getResponseBody') {
          const body = bodies[params.requestId];
          if (body instanceof Error) throw body;
          if (body !== undefined) return typeof body === 'string' ? {body, base64Encoded: false} : body;
          throw new Error('No resource with given identifier found');
        }
      },
    },
  } });
  vm.runInContext(bridge.slice(bridge.indexOf('const debugSessions ='), bridge.indexOf('chrome.debugger.onEvent.addListener')), context);
  const wait = (phase, id, ttl = 500, extra = {}) => context.handleNetworkWait({tabId: 1, phase, id, url: '/save', ttl, ...extra}, {});
  const emit = (tabId, status, url = '/save', type = 'Fetch', requestId = 'r', headers = {}) => context.onDebuggerEvent({tabId}, 'Network.responseReceived', {
    requestId, response: {status, url, headers}, type,
  });
  const finish = (tabId = 1, requestId = 'r', encodedDataLength = 10) => context.onDebuggerEvent({tabId}, 'Network.loadingFinished', {requestId, encodedDataLength});
  const fail = (tabId = 1, requestId = 'r', errorText = 'ERR_FAILED') => context.onDebuggerEvent({tabId}, 'Network.loadingFailed', {requestId, errorText});
  return { calls, wait, emit, finish, fail, context };
}

test('response survives the gap between arm and take, excludes other tabs, preflight, and stale events', async () => {
  const {calls, wait, emit, context} = harness();
  await context.handleNetworkStart({tabId: 1}, {});
  emit(1, 400);
  await wait('arm', 'a');
  emit(2, 401);
  emit(1, 402, '/other');
  emit(1, 204, '/save', 'Preflight');
  emit(1, 201);
  emit(1, 500);
  assert.equal((await wait('take','a')).response.status, 201);
  assert.equal(calls.includes('Network.disable'), false);
  assert.equal(context.getDebugSession(1).network, true);
});

test('temporary network waits share attach, release on cancel, timeout, and detach', async () => {
  const {calls, wait, emit, context} = harness();
  await Promise.all([wait('arm','a'), wait('arm','b')]);
  await wait('cancel','a');
  const pending = wait('take','b');
  emit(1, 503);
  assert.equal((await pending).response.status, 503);
  assert.deepEqual(calls, ['attach','Network.enable','Network.disable']);
  const session = context.getDebugSession(1);
  assert.equal(session.requests.size, 0);
  await wait('arm','c');
  assert.match((await wait('take','c', 5)).error, /timeout/);
  await wait('arm','d');
  const detached = wait('take','d');
  context.onDebuggerDetach({tabId: 1});
  assert.match((await detached).error, /detached/);
  assert.equal(session.responseWaiters.size, 0);
});

test('expect-json validates response body inside the extension and never returns the body', async () => {
  const secret = 'body-only-secret';
  const {wait, emit, finish} = harness({bodies: {r: {body: JSON.stringify({ok: true, nested: {id: 7}, extra: secret}), base64Encoded: false}}});
  assert.equal((await wait('arm', 'a', 500, {expectJson: {ok: true, nested: {id: 7}}})).armed, 'a');
  emit(1, 200);
  finish(1, 'r');
  const outcome = await wait('take', 'a');
  assert.equal(outcome.ok, true);
  assert.equal(outcome.response.status, 200);
  assert.equal('body' in outcome, false);
  assert.equal('body' in outcome.response, false);
  assert.equal(JSON.stringify(outcome).includes(secret), false);
});

test('expect-json accepts base64 bodies and reports explicit failures', async () => {
  const encoded = Buffer.from(JSON.stringify({ok: true, list: [1, 2]}), 'utf8').toString('base64');
  const success = harness({bodies: {r: {body: encoded, base64Encoded: true}}});
  await success.wait('arm', 'a', 500, {expectJson: {ok: true, list: [1, 2]}});
  success.emit(1, 200);
  success.finish(1, 'r');
  assert.equal((await success.wait('take', 'a')).ok, true);

  for (const [body, message] of [
    ['{"ok":false}', /field "ok" does not match/],
    ['{"other":true}', /missing field "ok"/],
    ['{"ok":true,"nested":{"id":8}}', /field "nested" does not match/],
    ['not json', /not valid JSON/],
    ['[]', /not a JSON object/],
  ]) {
    const {wait, emit, finish} = harness({bodies: {r: {body, base64Encoded: false}}});
    await wait('arm', 'a', 500, {expectJson: body.includes('"nested"') ? {ok: true, nested: {id: 7}} : {ok: true}});
    emit(1, 200);
    finish(1, 'r');
    const outcome = await wait('take', 'a');
    assert.equal(outcome.ok, false, body);
    assert.match(outcome.error, message);
    assert.equal(outcome.response.status, 200);
    assert.equal('body' in outcome, false);
  }
});

test('expect-json enforces input and response size limits before parsing', async () => {
  const hugeExpected = {blob: 'x'.repeat(66 * 1024)};
  const input = harness();
  const arm = await input.wait('arm', 'a', 500, {expectJson: hugeExpected});
  assert.equal(arm.ok, false);
  assert.match(arm.error, /exceeds/);
  assert.equal(input.calls.includes('attach'), false);

  const declared = harness();
  await declared.wait('arm', 'a', 500, {expectJson: {ok: true}});
  declared.emit(1, 200, '/save', 'Fetch', 'r', {'content-length': String(1024 * 1024 + 1)});
  const declaredOutcome = await declared.wait('take', 'a');
  assert.equal(declaredOutcome.ok, false);
  assert.match(declaredOutcome.error, /exceeds/);
  assert.equal(declared.calls.includes('Network.getResponseBody'), false);

  const actual = harness({bodies: {r: {body: `{"ok":true,"blob":"${'x'.repeat(1024 * 1024)}"}`, base64Encoded: false}}});
  await actual.wait('arm', 'a', 500, {expectJson: {ok: true}});
  actual.emit(1, 200);
  actual.finish(1, 'r');
  const actualOutcome = await actual.wait('take', 'a');
  assert.equal(actualOutcome.ok, false);
  assert.match(actualOutcome.error, /exceeds/);
});

test('expect-json reports failed responses explicitly', async () => {
  const {wait, emit, fail} = harness();
  await wait('arm', 'a', 500, {expectJson: {ok: true}});
  emit(1, 200);
  fail(1, 'r', 'ERR_ABORTED');
  const outcome = await wait('take', 'a');
  assert.equal(outcome.ok, false);
  assert.match(outcome.error, /response failed: ERR_ABORTED/);
});

test('tab waits scope URL and new-tab matching to the current tab opener', async () => {
  const {context} = harness();
  assert.equal((await context.handleTabWait({tabId: 1, phase: 'arm', id: 'u', kind: 'url', url: '/done', ttl: 500}, {})).armed, 'u');
  context.handleTabWaitUpdated(2, {url: 'https://example.test/done'}, {id: 2, url: 'https://example.test/done'});
  context.handleTabWaitUpdated(1, {url: 'https://example.test/other'}, {id: 1, url: 'https://example.test/other'});
  context.handleTabWaitUpdated(1, {url: 'https://example.test/done'}, {id: 1, url: 'https://example.test/done', title: 'Done', windowId: 3});
  const urlOutcome = await context.handleTabWait({tabId: 1, phase: 'take', id: 'u', ttl: 500}, {});
  assert.equal(urlOutcome.ok, true);
  assert.equal(urlOutcome.tab.id, 1);
  assert.equal(urlOutcome.tab.url, 'https://example.test/done');

  assert.equal((await context.handleTabWait({tabId: 1, phase: 'arm', id: 'n', kind: 'newTab', url: '/next', ttl: 500}, {})).armed, 'n');
  context.handleTabWaitCreated({id: 5, openerTabId: 2, url: 'https://example.test/next', title: 'wrong opener'});
  context.handleTabWaitCreated({id: 6, openerTabId: 1, url: 'https://example.test/blank', title: 'new'});
  context.handleTabWaitUpdated(6, {url: 'https://example.test/next'}, {id: 6, openerTabId: 1, url: 'https://example.test/next', title: 'Next', windowId: 4});
  const tabOutcome = await context.handleTabWait({tabId: 1, phase: 'take', id: 'n', ttl: 500}, {});
  assert.equal(tabOutcome.ok, true);
  assert.equal(tabOutcome.tab.id, 6);
  assert.equal(tabOutcome.tab.openerTabId, 1);
  assert.equal(tabOutcome.tab.url, 'https://example.test/next');

  await context.handleTabWait({tabId: 1, phase: 'arm', id: 'c', kind: 'url', url: '/x', ttl: 500}, {});
  await context.handleTabWait({tabId: 1, phase: 'cancel', id: 'c'}, {});
  assert.match((await context.handleTabWait({tabId: 1, phase: 'take', id: 'c', ttl: 20}, {})).error, /expired|cancelled/);
  await context.handleTabWait({tabId: 1, phase: 'arm', id: 't', kind: 'url', url: '/x', ttl: 5}, {});
  assert.match((await context.handleTabWait({tabId: 1, phase: 'take', id: 't', ttl: 5}, {})).error, /timeout/);
});

function requestStart(context, requestId, url, tabId = 1, wallTime) {
  context.onDebuggerEvent({tabId}, 'Network.requestWillBeSent', {
    requestId, request: {url,method:'POST'}, ...(wallTime === undefined ? {} : {wallTime}),
  });
}

test('fresh click wait ignores pre-click responses and prefers exact path over longer suffix', async () => {
  const {wait, emit, finish, context} = harness({bodies: {
    get: {body: JSON.stringify({ok: true}), base64Encoded: false},
    post: {body: JSON.stringify({ok: false}), base64Encoded: false},
  }});
  // Standalone wait keeps the documented substring behavior.
  await wait('arm', 'standalone', 500, {url: '/api/save'});
  emit(1, 200, 'https://example.test/api/save/status?run=0', 'Fetch', 'old');
  assert.equal((await wait('take', 'standalone')).response.status, 200);

  // A fresh click wait ignores responses whose request started before arming.
  await wait('arm', 'click', 500, {url: 'POST /api/save', fresh: true});
  emit(1, 200, 'https://example.test/api/save?run=old', 'Fetch', 'inflight');
  // A new request to the longer suffix path is not an exact match.
  requestStart(context, 'get', 'https://example.test/api/save/status?run=1');
  emit(1, 200, 'https://example.test/api/save/status?run=1', 'Fetch', 'get');
  // The response for the old started request is also stale.
  requestStart(context, 'old', 'https://example.test/api/save?run=old', 1, Date.now() / 1000 - 10);
  emit(1, 200, 'https://example.test/api/save?run=old', 'Fetch', 'old');
  requestStart(context, 'post', 'https://example.test/api/save?run=1');
  emit(1, 503, 'https://example.test/api/save?run=1', 'Fetch', 'post');
  const outcome = await wait('take', 'click');
  assert.equal(outcome.ok, true, JSON.stringify(outcome));
  assert.equal(outcome.response.status, 503);
  assert.equal(outcome.response.requestId, 'post');
  assert.equal(outcome.response.url, 'https://example.test/api/save?run=1');
});

test('fresh expect-json ignores an earlier successful longer-path response and validates the exact POST', async () => {
  const {wait, emit, finish, context} = harness({bodies: {
    get: {body: JSON.stringify({ok: true}), base64Encoded: false},
    post: {body: JSON.stringify({ok: false}), base64Encoded: false},
  }});
  await wait('arm', 'a', 500, {url: 'POST /api/save', expectJson: {ok: true}, fresh: true});
  requestStart(context, 'get', 'https://example.test/api/save/status?run=1');
  emit(1, 200, 'https://example.test/api/save/status?run=1', 'Fetch', 'get');
  finish(1, 'get');
  requestStart(context, 'post', 'https://example.test/api/save?run=1');
  emit(1, 200, 'https://example.test/api/save?run=1', 'Fetch', 'post');
  finish(1, 'post');
  const outcome = await wait('take', 'a');
  assert.equal(outcome.ok, false);
  assert.match(outcome.error, /field "ok" does not match/);
  assert.equal(outcome.response.requestId, 'post');
});

test('点击请求失败时返回原因', async () => {
  const {wait, emit, fail, context} = harness();
  await wait('arm', 'f', 500, {url: '/api/save', fresh: true});
  requestStart(context, 'r1', 'https://example.test/api/save');
  fail(1, 'r1', 'ERR_ABORTED');
  const failed = await wait('take', 'f');
  assert.equal(failed.ok, false);
  assert.match(failed.error, /response failed: ERR_ABORTED/);
});

test('同路径并发请求下 expect-json 不因首条不匹配而误判失败，继续校验后续在途响应', async () => {
  const {wait, emit, finish, context} = harness({bodies: {
    r1: {body: JSON.stringify({id: 1, ok: true}), base64Encoded: false},
    r2: {body: JSON.stringify({id: 2, ok: true}), base64Encoded: false},
  }});
  await wait('arm', 'concurrent', 500, {url: 'POST /api/order/update', expectJson: {id: 2, ok: true}, fresh: true});
  requestStart(context, 'r1', 'https://example.test/api/order/update');
  requestStart(context, 'r2', 'https://example.test/api/order/update');
  emit(1, 200, 'https://example.test/api/order/update', 'Fetch', 'r1');
  finish(1, 'r1');
  emit(1, 200, 'https://example.test/api/order/update', 'Fetch', 'r2');
  finish(1, 'r2');
  const outcome = await wait('take', 'concurrent');
  assert.equal(outcome.ok, true, JSON.stringify(outcome));
  assert.equal(outcome.response.requestId, 'r2');
});

test('matchRequest 按请求体 JSON 字段过滤同路径并发请求', async () => {
  const {wait, emit, context} = harness();
  await wait('arm', 'by-body', 500, {
    url: 'POST /api/order/update',
    matchRequest: {id: 211},
    fresh: true,
  });
  context.onDebuggerEvent({tabId: 1}, 'Network.requestWillBeSent', {
    requestId: 'r1',
    request: {url: 'https://example.test/api/order/update', method: 'POST', postData: JSON.stringify({id: 100})},
  });
  context.onDebuggerEvent({tabId: 1}, 'Network.requestWillBeSent', {
    requestId: 'r2',
    request: {url: 'https://example.test/api/order/update', method: 'POST', postData: JSON.stringify({id: 211, action: 'save'})},
  });
  emit(1, 200, 'https://example.test/api/order/update', 'Fetch', 'r1');
  emit(1, 201, 'https://example.test/api/order/update', 'Fetch', 'r2');
  const outcome = await wait('take', 'by-body');
  assert.equal(outcome.ok, true, JSON.stringify(outcome));
  assert.equal(outcome.response.requestId, 'r2');
  assert.equal(outcome.response.status, 201);
});
