import assert from 'node:assert/strict';
import test from 'node:test';
import { syncMirror } from '../scripts/sync-mirror.mjs';

const pkg = { name: '@test/main', version: '1.1.0', optionalDependencies: { '@test/platform': '1.1.0' } };
const available = () => Response.json({ versions: { [pkg.version]: { version: pkg.version } } });

test('各包同时触发同步，慢包重试不影响已同步包和摘要顺序', async () => {
  const calls = [], waits = [];
  const result = await syncMirror(pkg, {
    log() {}, sleep: async ms => waits.push(ms),
    request: async (url, options) => {
      calls.push([options.method || 'GET', url]);
      if (options.method === 'PUT') return new Response(null, { status: 202 });
      if (url.endsWith('main') && !waits.length) return Response.json({ versions: {} });
      return available();
    },
  });
  assert.deepEqual(calls.map(([method]) => method), ['PUT', 'PUT', 'GET', 'GET', 'GET']);
  assert.ok(calls[0][1].endsWith('/-/package/@test%2Fmain/syncs'));
  assert.ok(calls.at(-1)[1].endsWith('/@test%2Fmain'));
  assert.deepEqual(waits, [30000]);
  assert.deepEqual(result.map(r => r.name), ['@test/main', '@test/platform']);
  assert.ok(result.every(r => r.synced));
});

test('同步失败后仍检查版本，网络超时有重试上限且末次不再等待', async () => {
  const waits = [], logs = [];
  let queries = 0;
  const result = await syncMirror({ ...pkg, optionalDependencies: {} }, {
    log: line => logs.push(line), sleep: async ms => waits.push(ms),
    request: async (_, { method }) => {
      if (method === 'PUT') return new Response(null, { status: 503 });
      queries++;
      throw new Error('timeout');
    },
  });
  assert.equal(queries, 10);
  assert.deepEqual(waits, [5000, 5000, ...Array(9).fill(30000)]);
  assert.equal(result[0].synced, false);
  assert.match(result[0].reason, /timeout/);
  assert.equal(logs.filter(line => line.startsWith('::warning::')).length, 2);
});

test('只读检查不发 PUT，其他版本不能算作本次发布成功', async () => {
  const methods = [];
  const result = await syncMirror(pkg, {
    checkOnly: true, log() {}, sleep: async () => {},
    request: async (url, options) => {
      methods.push(options.method || 'GET');
      return url.endsWith('platform') ? available() : Response.json({ versions: { '1.0.2': { version: '1.0.2' } } });
    },
  });
  assert.deepEqual(methods, Array(11).fill('GET'));
  assert.equal(result[0].reason, '版本尚未出现');
  assert.equal(result[1].synced, true);
});
