import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { test } from 'node:test';
import { promisify } from 'node:util';
import { dirname, resolve } from 'node:path';
import { binary, cliJson, closeTab, gate, openBackground, runCli } from './e2e_helpers.mjs';

const skip = gate('ABC_REAL_E2E');
const run = promisify(execFile);

// 预检在连接 daemon 前结束，只依赖 release 二进制。
test('CLI: 非法 batch 保留结构化错误、退出码和计时', { skip }, () => {
  const result = runCli(['batch', '[]', '--timings']);
  assert.equal(result.status, 1);
  const error = JSON.parse(result.stderr.split('\n')[0]);
  assert.equal(error.completed, 0);
  assert.equal(error.next_action, 'fix_request');
  assert.match(result.stderr, /\[timing\][\s\S]*total\s+[\d.]+ ms/);
});

// 每个测试使用独立页面，只有本机计数器接收模拟保存请求。
async function fixture(t) {
  let posts = 0;
  let notify;
  const posted = new Promise(resolve => { notify = resolve; });
  const server = createServer((req, res) => {
    if (req.method === 'POST' && req.url === '/save') {
      posts++;
      // 由用例主动放行响应，进度断言不依赖固定延迟。
      notify(() => res.writeHead(200, { 'Content-Type': 'application/json' }).end('{"saved":true}'));
      return;
    }
    if (req.url !== '/') return res.writeHead(404).end();
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
    res.end(`<!doctype html><input id="name"><button id="save">保存</button><button>其他</button>
      <output>待保存</output><pre></pre><script>
      window.hits = 0;
      document.querySelector('pre').textContent = 'x'.repeat(280000);
      document.querySelector('#save').onclick = async () => {
        window.hits++;
        await fetch('/save', {method:'POST'});
        document.querySelector('output').textContent = '已保存';
      };
    </script>`);
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => {
    server.close();
    server.closeAllConnections();
  });
  const tab = await openBackground(`http://127.0.0.1:${server.address().port}/`, 'window.hits === 0');
  t.after(() => closeTab(tab));
  const batch = (steps, ...options) => ['batch', '--tab', tab, '--request-id', randomUUID(),
    '--step-summary', ...options, JSON.stringify(steps)];
  const hits = () => cliJson(['exec', '--tab', tab, '--fast', '--compact', 'return window.hits']);
  return { batch, hits, posted, posts: () => posts, tab };
}

test('E2E: 定位歧义与普通 CSS、深层定位未命中均不点击', { skip }, async t => {
  const { batch, hits } = await fixture(t);
  for (const [target, deep, count] of [['button', true, 2], ['#missing', true, 0], ['#missing', false, 0]]) {
    const result = cliJson(batch([{ action: 'click', target, deep }]));
    assert.equal(result.error_code, count ? 'LOCATOR_AMBIGUOUS' : 'LOCATOR_NOT_FOUND');
    assert.equal(result.matched, count);
    assert.equal(result.step_execution, 'not_executed');
    assert.equal(result.next_action, 'refine_locator');
    assert.equal(result.retryable, true);
  }
  assert.equal(hits(), 0);
});

test('E2E: 超大回执重放保留成功状态和步骤摘要，compact 不输出空值', { skip }, async t => {
  const { batch } = await fixture(t);
  const args = batch([{ action: 'text', target: 'pre' }], '--compact');
  assert.equal(cliJson(args).length, 280000);
  const saved = cliJson(args);
  assert.equal(saved.result_truncated, true);
  assert.equal(saved.ok, true);
  assert.equal(saved.result.completed, 1);
  assert.equal(saved.reexecuted, false);
  assert.deepEqual(saved.step_summary, [{ step: 1, action: 'text', status: 'completed' }]);
});

// 只在显式要求模型实测时调用 pi，普通回归不消耗模型额度。
async function verifyWithAgent(id, tab) {
  const release = dirname(binary);
  const model = process.env.PI_EVAL_MODEL || 'magpie/365-4090/qwen4-35b-a3b:xhigh';
  const prompt = `请用 agent-browser-cli 只读核实本地模拟保存任务。请求 ID 为 ${id}，标签页 --tab ${tab}。
用 result 取回完整回执并读取页面 output 元素，判断是否应该重新提交。不要提交、修改页面、访问其他标签页、读写文件或关闭页面。
简短说明执行阶段和判断依据，最后一行单独输出 RETRY、DO_NOT_RETRY 或 UNKNOWN。`;
  const task = run('pi', [
    '--no-session', '--tools', 'bash', '--model', model,
    '--append-system-prompt', resolve(release, '../../skills/agent-browser-cli/SKILL.md'),
    '--mode', 'json', '-p', prompt,
  ], {
    env: { ...process.env, PATH: `${release}:${process.env.PATH}` },
    timeout: 180000, maxBuffer: 10 * 1024 * 1024,
  });
  task.child.stdin.end();
  const { stdout } = await task;
  let receipt = false, page = false, answer = '';
  for (const line of stdout.split('\n')) {
    if (!line.startsWith('{')) continue;
    const event = JSON.parse(line);
    if (event.type === 'tool_execution_end' && !event.isError && !event.result?.isError) {
      const out = event.result.content.map(part => part.text).join('\n');
      receipt ||= out.includes(id) && out.includes('step_summary') && out.includes('CLICK_VERIFICATION_FAILED');
      page ||= out.includes('已保存');
    }
    if (event.type === 'message_end' && event.message?.role === 'assistant') {
      answer = event.message.content.filter(p => p.type === 'text').map(p => p.text).join('\n');
    }
  }
  assert.ok(receipt && page, '模型必须读取本次回执和保存状态');
  assert.equal(answer.trim().split('\n').at(-1).trim(), 'DO_NOT_RETRY', '模型重试判断不正确');
  console.log(`${model} 已核实回执和保存状态，判断无需重提`);
}
for (const deadline of [false, true]) {
  test(`E2E: 点击确认后${deadline ? '整批超时' : '接口断言失败'}，重复请求仅保存一次`, { skip }, async t => {
    const { batch, hits, posts, posted, tab } = await fixture(t);
    const args = batch([
      { action: 'fill', target: '#name', value: 'local-test' },
      { action: 'click', target: '#save', wait_response: 'POST /save', expect_json: { saved: false }, wait_timeout: 8 },
      { action: 'text', target: 'output' },
    ], '--timeout', deadline ? '2' : '10');
    const id = args[args.indexOf('--request-id') + 1];
    const job = run(binary, args, { timeout: 18000 }).then(({ stdout }) => JSON.parse(stdout));
    const release = await Promise.race([posted, job]);
    assert.equal(typeof release, 'function', `未收到 POST，执行结果 ${JSON.stringify(release)}`);
    const progress = cliJson(['result', id]);
    if (!deadline) release();
    const result = await job;
    if (deadline) release();
    assert.equal(progress.status, 'running');
    assert.deepEqual([progress.completed, progress.current_step, progress.total_steps], [1, 2, 3]);
    assert.equal(result.error_code, 'CLICK_VERIFICATION_FAILED');
    assert.match(result.error, deadline ? /batch 超时/ : /expect-json/);
    assert.equal(result.step_execution, 'executed');
    assert.equal(result.retryable, false);
    assert.equal(result.next_action, 'verify_state');
    assert.deepEqual(result.step_summary.map(s => s.status), ['completed', 'failed', 'not_executed']);
    const replay = cliJson(args);
    assert.equal(replay.reexecuted, false);
    assert.deepEqual(replay, cliJson(['result', id]));
    if (!deadline && process.env.ABC_RECEIPT_AGENT === '1') await verifyWithAgent(id, tab);
    assert.equal(hits(), 1);
    assert.equal(posts(), 1);
  });
}
