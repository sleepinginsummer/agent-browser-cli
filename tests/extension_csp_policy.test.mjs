import assert from 'node:assert/strict';
import { webcrypto } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import vm from 'node:vm';

const backgroundPath = new URL('../assets/tmwd_cdp_bridge/background.js', import.meta.url);
const contentPath = new URL('../assets/tmwd_cdp_bridge/content.js', import.meta.url);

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
