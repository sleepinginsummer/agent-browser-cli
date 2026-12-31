import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { fileURLToPath } from 'node:url';
import { performance } from 'node:perf_hooks';
import { ready as waitForPage } from '../tests/e2e_helpers.mjs';

// 使用本地 release 和正式 npm 启动器。只在本脚本新开的标签页中操作。
const file = path => fileURLToPath(new URL(path, import.meta.url));
const launcher = file('../npm/bin/agent-browser-cli.js');
const binary = file('../target/release/agent-browser-cli' + (process.platform === 'win32' ? '.exe' : ''));
// 默认走原生入口；--wrapper 复测旧启动成本，--installed 测 PATH 中实际安装的命令。
const wrapper = process.argv.includes('--wrapper');
const installed = process.argv.includes('--installed');
const env = { ...process.env };
delete env.AGENT_BROWSER_CLI_BIN;
if (wrapper) env.AGENT_BROWSER_CLI_BIN = binary;
const tabs = [];
const samples = new Map();
function cli(...args) {
  const command = installed ? 'agent-browser-cli' : wrapper ? process.execPath : binary;
  return execFileSync(command, wrapper && !installed ? [launcher, ...args] : args, { env, encoding: 'utf8', maxBuffer: 8 * 1024 * 1024 });
}
function cliWithStderr(...args) {
  const command = installed ? 'agent-browser-cli' : wrapper ? process.execPath : binary;
  const res = spawnSync(command, wrapper && !installed ? [launcher, ...args] : args, { env, encoding: 'utf8', maxBuffer: 8 * 1024 * 1024 });
  if (res.status !== 0) throw new Error(res.stderr || res.stdout || `exit ${res.status}`);
  return { stdout: res.stdout || '', stderr: res.stderr || '' };
}
async function serveFixtures() {
  const ordersHtml = readFileSync(file('../tests/fixtures/orders-300.html'), 'utf8');
  const shadowHtml = readFileSync(file('../tests/fixtures/shadow-mail.html'), 'utf8');
  const server = createServer((req, res) => {
    const body = req.url?.includes('shadow-mail') ? shadowHtml : ordersHtml;
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(body);
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  return {
    ordersUrl: `http://127.0.0.1:${port}/orders-300.html`,
    shadowUrl: `http://127.0.0.1:${port}/shadow-mail.html`,
    close: () => new Promise(resolve => server.close(resolve)),
  };
}
function open(url) {
  const scope = [];
  for (const option of ['browser', 'profile']) {
    const value = env['ABC_TEST_' + option.toUpperCase()];
    if (value) scope.push('--' + option, value);
  }
  const result = JSON.parse(cli('open', url, '--background', ...scope));
  assert.ok(result.ok, result.error);
  const id = result.result.opened_session_key;
  assert.ok(id);
  tabs.push(String(id));
  return String(id);
}
function measure(round, name, ...args) {
  const start = performance.now();
  const output = cli(...args);
  const ms = performance.now() - start;
  if (round > 0) {
    if (!samples.has(name)) samples.set(name, []);
    samples.get(name).push(ms);
  }
  return output;
}
function ready(tab, condition) {
  return waitForPage(tab, condition, args => JSON.parse(cli(...args)), 15000);
}

const fixtures = await serveFixtures();
try {
  const tab = open(env.ABC_TEST_FIXTURE || fixtures.ordersUrl);
  await ready(tab, `document.querySelectorAll('article').length === 300`);
  const shadowTab = process.argv.includes('--shadow') ? open(fixtures.shadowUrl) : null;
  if (shadowTab) {
    await ready(shadowTab, `!!document.getElementById('mail-app')?.shadowRoot`);
    const w = JSON.parse(cli('wait', '--tab', shadowTab, '--selector', '.mail-item', '--deep', '--timeout', '10'));
    assert.equal(w.ok, true, w.error);
  }
  const web = process.argv.includes('--web') ? open('https://www.w3.org/TR/PNG/') : null;
  if (web) await ready(web, `document.title.includes('PNG') && document.links.length > 2000`);
  const rounds = process.argv.includes('--long') ? 30 : 10;
  for (let i = 0; i <= rounds; i++) {
    const steps = [
      { action: 'fill', target: '#q', value: `a${i}` },
      { action: 'fill', target: '#city', value: `b${i}` },
      { action: 'click', target: '#go' },
      { action: 'text', target: '#out' },
    ];
    const result = measure(i, '连续操作', 'batch', '--compact', '--tab', tab, JSON.stringify(steps));
    assert.equal(JSON.parse(result), `a${i}/b${i}`);
    for (const id of [tab, web].filter(Boolean)) {
      const ax = JSON.parse(measure(i, id === tab ? '订单 AX' : '长页 AX', 'snapshot', '--tab', id));
      assert.equal(ax.result.pagination.returned, 200);
      const view = measure(i, id === tab ? '订单视口' : '长页视口', 'snapshot', '--tab', id, '--viewport', '--compact', '--limit', '1000');
      assert.match(view, /@e1 /);
      if (id === tab) {
        assert.match(view, /订单 1 金额 137 元/);
        assert.doesNotMatch(view, /详情 300/);
      }
    }
    const delta = measure(i, '视口无变化', 'snapshot', '--tab', tab, '--viewport', '--compact', '--limit', '1000', '--diff');
    assert.equal(delta.trim(), 'unchanged');
    const match = measure(i, '定位查询按钮', 'find', '查询', '--tab', tab, '--strict', '--compact');
    assert.match(match, /@e1 button "查询"/);
    const all = measure(i, '订单全页控件', 'snapshot', '--tab', tab, '--controls', '--compact', '--limit', '1000');
    assert.match(all, /订单 300 金额 223 元/);
    const run = (name, js) => JSON.parse(measure(i, name, 'exec', '--tab', tab, '--fast', '--compact', js));
    assert.equal(run('最小脚本', 'return 42'), 42);
    assert.equal(measure(i, '轻量纯文本(--raw)', 'exec', '--tab', tab, '--fast', '--raw', 'return document.title').trim(), 'CLI 订单测试');
    assert.deepEqual(run('前三笔', String.raw`return [...document.querySelectorAll('article')].map(e=>e.innerText.match(/\d+/g).slice(0,2).map(Number)).sort((a,b)=>b[1]-a[1]).slice(0,3)`), [[211,991],[80,990],[291,984]]);
    assert.equal(run('脚本填表', `document.querySelector('#q').value='v${i}'; document.querySelector('#city').value='x${i}'; document.querySelector('#go').click(); return document.querySelector('#out').textContent`), `v${i}/x${i}`);
    if (shadowTab) {
      const fDeep = measure(i, 'Shadow DOM 定位(find --deep)', 'find', '搜索', '--deep', '--compact', '--tab', shadowTab);
      assert.match(fDeep, /button "搜索"/);
      const extSteps = [{
        action: 'extract',
        target: '.mail-item',
        deep: true,
        fields: { subject: '.subject', sender: '.sender', date: '.date' },
        filter: { field: 'subject', contains_any: ['赞助', '合作', 'sponsor'], exclude: '退订', ignore_case: true },
        limit: 10
      }];
      const extOut = JSON.parse(measure(i, 'Shadow DOM 提取过滤(batch)', 'batch', '--compact', '--tab', shadowTab, JSON.stringify(extSteps)));
      const first = { subject: '商务合作与住宅代理赞助邀约', sender: '星云科技 BD', date: '12-18' };
      const sponsor = { subject: 'Sponsor Proposal for Agent Browser CLI', sender: 'Acme Cloud', date: '12-20' };
      const last = { subject: '年终代理渠道合作方案', sender: '云帆网络', date: '12-22' };
      assert.deepEqual(extOut, [first, sponsor, last]);
      const q = i % 2 === 0 ? '合作' : 'sponsor';
      const searchSteps = [
        { action: 'fill', target: '#search-input', value: q, deep: true },
        { action: 'click', target: '#search-btn', deep: true, wait_change: '.mail-list', wait_timeout: 5 },
        { action: 'wait', selector: '.mail-item, .empty-result', deep: true },
        {
          action: 'extract',
          target: '.mail-item',
          deep: true,
          fields: { subject: '.subject', sender: '.sender' },
          filter: { field: 'subject', contains_any: ['赞助', '合作', 'sponsor'], exclude: '退订', ignore_case: true },
          limit: 5
        }
      ];
      const searchOut = JSON.parse(measure(i, 'Shadow DOM 搜索+等待+过滤(1次batch)', 'batch', '--compact', '--tab', shadowTab, JSON.stringify(searchSteps)));
      const expected = q === '合作' ? [first, last] : [sponsor];
      assert.deepEqual(searchOut, expected.map(({ subject, sender }) => ({ subject, sender })), `搜索结果错误：${q}`);
      // 还原全部列表供下一轮稳定提取
      const reset = JSON.parse(cli('batch', '--compact', '--tab', shadowTab, JSON.stringify([
        { action: 'click', target: '#reset-btn', deep: true, wait_change: '.mail-list', wait_timeout: 5 },
        ...extSteps
      ])));
      assert.deepEqual(reset, extOut, '重置后没有恢复原始列表');
    }
  }
  for (const [name, values] of samples) {
    values.sort((a, b) => a - b);
    const mid = values.length / 2;
    const median = (values[mid-1] + values[mid]) / 2;
    const p95 = values[Math.ceil(values.length * 0.95)-1];
    console.log(`${name}  中位数 ${median.toFixed(1)} ms  P95 ${p95.toFixed(1)} ms  范围 ${values[0].toFixed(1)}–${values.at(-1).toFixed(1)} ms`);
  }
  const timed = cliWithStderr('exec', '--fast', '--raw', '--timings', '--tab', tab, 'return document.title');
  console.log('\n单次 --timings 采样 (exec --fast --raw):' + timed.stderr);
} finally {
  for (const tab of tabs) {
    const result = JSON.parse(cli('close', '--tab', tab));
    if (!result.ok) console.error(`测试标签 ${tab} 关闭失败`, result.error);
  }
  await fixtures.close();
}
