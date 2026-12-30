import assert from 'node:assert/strict';
import { webcrypto } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import vm from 'node:vm';

const backgroundPath = new URL('../assets/browser_bridge/background.js', import.meta.url);
const contentPath = new URL('../assets/browser_bridge/content.js', import.meta.url);

function eventTarget(listeners = []) {
  return {
    addListener(listener) {
      listeners.push(listener);
    },
    removeListener() {},
  };
}

function createBackgroundContext(dynamicRuleCalls) {
  const onInstalled = [];
  const noOpEvent = eventTarget();
  const chrome = {
    alarms: {
      clear: async () => true,
      create() {},
      onAlarm: noOpEvent,
    },
    debugger: {
      onDetach: noOpEvent,
      async attach() {},
      async detach() {},
      async sendCommand() {
        return {};
      },
      onEvent: noOpEvent,
    },
    declarativeNetRequest: {
      async updateDynamicRules(update) {
        dynamicRuleCalls.push(update);
      },
    },
    extension: {
      async isAllowedFileSchemeAccess() {
        return false;
      },
    },
    runtime: {
      getManifest() {
        return { version: 'test' };
      },
      onInstalled: eventTarget(onInstalled),
      onMessage: noOpEvent,
      onStartup: noOpEvent,
    },
    scripting: {
      async executeScript() {
        return [];
      },
    },
    storage: {
      local: {
        async get(defaults) {
          return defaults;
        },
        async set() {},
      },
    },
    tabGroups: {
      async query() {
        return [];
      },
    },
    tabs: {
      async query() {
        return [];
      },
      onCreated: noOpEvent,
      onRemoved: noOpEvent,
      onUpdated: noOpEvent,
    },
  };

  class FakeWebSocket {}
  FakeWebSocket.CONNECTING = 0;
  FakeWebSocket.OPEN = 1;

  return {
    context: vm.createContext({
      AbortController,
      WebSocket: FakeWebSocket,
      chrome,
      console: { log() {}, warn() {}, error() {} },
      crypto: webcrypto,
      fetch: async () => {
        throw new Error('daemon unavailable in test');
      },
      setTimeout: () => 1,
    }),
    onInstalled,
  };
}

async function flushMicrotasks() {
  await Promise.resolve();
  await Promise.resolve();
}

test('extension startup removes the legacy CSP rule without installing a replacement', async () => {
  const source = await readFile(backgroundPath, 'utf8');
  const dynamicRuleCalls = [];
  const { context, onInstalled } = createBackgroundContext(dynamicRuleCalls);

  vm.runInContext(source, context, { filename: backgroundPath.pathname });
  await flushMicrotasks();

  assert.deepEqual(JSON.parse(JSON.stringify(dynamicRuleCalls[0])), { removeRuleIds: [9999] });
  assert.ok(dynamicRuleCalls.every((update) => !('addRules' in update)));

  for (const listener of onInstalled) await listener({ reason: 'update' });
  assert.ok(dynamicRuleCalls.every((update) => !('addRules' in update)));
});

test('content script leaves page CSP metadata untouched', async () => {
  const source = await readFile(contentPath, 'utf8');
  assert.doesNotMatch(source, /Content-Security-Policy/i);
});

test('single-line exec scripts with a top-level return run every statement', async () => {
  const source = await readFile(backgroundPath, 'utf8');
  const { context } = createBackgroundContext([]);
  vm.runInContext(source, context, { filename: backgroundPath.pathname });

  const errorHandler = 'return { ok: false, error: String(e) };';
  const wrapper = context.buildExecScript(
    'state.count = 1; state.count += 1; return state.count;',
    errorHandler,
  );
  const sandbox = vm.createContext({ console, state: { count: 0 } });
  const result = await vm.runInContext(wrapper, sandbox);
  assert.equal(result.ok, true);
  // 旧实现会把这行当成表达式、只执行第一句，返回 1。
  assert.equal(result.data, 2);

  // 表达式风格仍然按表达式的值返回，不能因为修 return 把它改坏。
  const expressionWrapper = context.buildExecScript('document.title', errorHandler);
  const expressionSandbox = vm.createContext({ document: { title: 'smoke' }, console });
  const expression = await vm.runInContext(expressionWrapper, expressionSandbox);
  assert.equal(expression.data, 'smoke');
});

test('AX 版本命中、超时、并发、导航和强制重采', async () => {
  const { context } = createBackgroundContext([]);
  let now = 100, stamp = 'doc-1', calls = 0;
  context.performance = { now: () => now };
  context.clearTimeout = () => {};
  vm.runInContext(await readFile(backgroundPath, 'utf8'), context);
  context.chrome.scripting.executeScript = async () => [{result:stamp}];
  context.chrome.debugger.sendCommand = async () => {
    calls++;
    return {nodes:[{nodeId:'1',role:{value:'button'}}]};
  };
  const session = {tabId:7};
  const read = opts => context.readAXTree(session, {method:'Accessibility.getFullAXTree', ...opts});
  const [a,b] = await Promise.all([read({axMaxAge:15000}), read({})]);
  assert.equal(calls, 1);
  assert.ok(a.axId);
  assert.equal(a.axId,b.axId);
  const hit = await read({axKnown:a.axId});
  assert.ok(hit.unchanged && hit.cacheHit && !hit.nodes);
  assert.equal((await read({axKnown:'stale'})).nodes.length,1);
  now += 2200;
  assert.ok((await read({axKnown:a.axId,axMaxAge:15000})).unchanged);
  const fresh = await read({axKnown:a.axId});
  assert.notEqual(fresh.axId,a.axId);
  stamp = 'doc-2';
  assert.notEqual((await read({axKnown:fresh.axId})).axId, fresh.axId);
  await read({fresh:true});
  await read({params:{depth:1}});
  assert.equal(calls,5);
  context.invalidateAX(session);
  assert.equal(session.axCache,null);
  stamp = null;
  await read({});
  await read({});
  assert.equal(calls,7);
});
test('AX compaction is opt-in and preserves child order, ancestors and typed fields', async () => {
  const { context } = createBackgroundContext([]);
  vm.runInContext(await readFile(backgroundPath, 'utf8'), context);
  const node = (nodeId, role, childIds = []) => ({ nodeId, role: { type: 'role', value: role }, childIds });
  const raw = { nodes: [
    node('root', 'main', ['p', 'g']),
    node('p', 'paragraph', ['t']),
    node('t', 'StaticText'),
    node('g', 'generic', ['b', 'h']),
    node('h', 'heading'),
    { ...node('b', 'button'), backendDOMNodeId: 42, properties: [{ name: 'focusable' }],
      name: { type: 'computedString', value: '保存', sources: [{}] },
      value: { type: 'boolean', value: false }, description: { value: '😀'.repeat(200) } },
  ] };
  context.chrome.debugger.sendCommand = async ({ tabId }, method, params) => {
    assert.equal(tabId, 7);
    assert.deepEqual(params, {});
    return raw;
  };
  const request = { cmd: 'cdp', tabId: 7, method: 'Accessibility.getFullAXTree', params: {} };
  for (const extra of [{}, { snapshotAX: 0 }, { snapshotAX: 2 }, { snapshotAX: 1, method: 'DOM.getDocument' }]) {
    assert.equal((await context.handleCDP({ ...request, ...extra }, {})).data, raw);
  }
  const result = await context.handleCDP({ ...request, snapshotAX: 1 }, {});
  const { nodes } = JSON.parse(JSON.stringify(result.data));
  assert.deepEqual(nodes.map(n => n.nodeId), ['root', 'g', 'h', 'b']);
  assert.deepEqual(nodes[0].childIds, ['g']);
  assert.deepEqual(nodes[1].childIds, ['b', 'h']);
  assert.deepEqual(nodes[3], { nodeId: 'b', backendDOMNodeId: 42, role: { value: 'button' },
    name: { value: '保存' }, value: raw.nodes[5].value, description: raw.nodes[5].description });
  assert.equal(raw.nodes.length, 6);
  assert.deepEqual(raw.nodes[0].childIds, ['p', 'g']);
});

test('AX long text payload drops inert branches while retaining all links', async t => {
  const { context } = createBackgroundContext([]);
  vm.runInContext(await readFile(backgroundPath, 'utf8'), context);
  const nodes = [{ nodeId: 'root', role: { value: 'RootWebArea' }, childIds: [] }];
  for (let i = 0; i < 10000; i++) {
    const id = String(i);
    nodes[0].childIds.push(id);
    nodes.push({ nodeId: id, role: { value: i % 10 ? 'paragraph' : 'link' },
      backendDOMNodeId: i + 1, childIds: ['t' + id], name: { value: 'item ' + id } });
    nodes.push({ nodeId: 't' + id, role: { value: 'StaticText' }, name: { value: 'text '.repeat(40) } });
  }
  const rawBytes = Buffer.byteLength(JSON.stringify({ nodes }));
  const start = performance.now();
  const compact = JSON.stringify(context.compactAXTree(nodes));
  const ms = performance.now() - start;
  const bytes = Buffer.byteLength(compact);
  t.diagnostic(`${rawBytes} -> ${bytes} bytes, compact + stringify ${ms.toFixed(2)} ms`);
  assert.ok(bytes < rawBytes / 10);
  const kept = JSON.parse(compact).nodes;
  assert.equal(kept.length, 1001);
  assert.deepEqual(kept[0].childIds, kept.slice(1).map(n => n.nodeId));
});

test('batch resolves command references and reports a missing one clearly', async () => {
  const source = await readFile(backgroundPath, 'utf8');
  const { context } = createBackgroundContext([]);
  const sent = [];
  context.chrome.debugger.sendCommand = async (target, method, params) => {
    sent.push({ target, method, params });
    if (target.tabId === 7) return { object: { objectId: 'obj-1' } };
    return {};
  };
  vm.runInContext(source, context, { filename: backgroundPath.pathname });

  const resolved = await context.handleBatch(
    {
      commands: [
        { cmd: 'cdp', tabId: 7, method: 'Runtime.evaluate', params: {} },
        {
          cmd: 'cdp',
          tabId: 7,
          method: 'Runtime.callFunctionOn',
          params: { objectId: '$0.object.objectId' },
        },
      ],
    },
    {},
  );
  assert.equal(resolved.ok, true);
  assert.equal(sent[1].params.objectId, 'obj-1');

  const failed = await context.handleBatch(
    {
      commands: [
        { cmd: 'cdp', tabId: 8, method: 'Runtime.evaluate', params: {} },
        {
          cmd: 'cdp',
          tabId: 8,
          method: 'Runtime.callFunctionOn',
          params: { objectId: '$0.object.objectId' },
        },
      ],
    },
    {},
  );
  assert.equal(failed.ok, false);
  assert.match(String(failed.error), /\$0\.object\.objectId/);
});
