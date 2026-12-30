import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { performance } from 'node:perf_hooks';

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
  const deadline = performance.now() + 15000;
  do {
    const state = JSON.parse(cli('exec', '--fast', '--compact', '--tab', tab, `return document.readyState !== 'loading' && (${condition})`));
    if (state === true) return;
    if (state?.ok === false && !state.error?.includes('未连接')) throw new Error(state.error);
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50);
  } while (performance.now() < deadline);
  throw new Error('测试页面未就绪');
}

try {
  const tab = open(env.ABC_TEST_FIXTURE || file('../tests/fixtures/orders-300.html'));
  ready(tab, `document.querySelectorAll('article').length === 300`);
  const web = process.argv.includes('--web') ? open('https://www.w3.org/TR/PNG/') : null;
  if (web) ready(web, `document.title.includes('PNG') && document.links.length > 2000`);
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
    assert.deepEqual(run('前三笔', String.raw`return [...document.querySelectorAll('article')].map(e=>e.innerText.match(/\d+/g).slice(0,2).map(Number)).sort((a,b)=>b[1]-a[1]).slice(0,3)`), [[211,991],[80,990],[291,984]]);
    assert.equal(run('脚本填表', `document.querySelector('#q').value='v${i}'; document.querySelector('#city').value='x${i}'; document.querySelector('#go').click(); return document.querySelector('#out').textContent`), `v${i}/x${i}`);
  }
  for (const [name, values] of samples) {
    values.sort((a, b) => a - b);
    const mid = values.length / 2;
    const median = (values[mid-1] + values[mid]) / 2;
    const p95 = values[Math.ceil(values.length * 0.95)-1];
    console.log(`${name}  中位数 ${median.toFixed(1)} ms  P95 ${p95.toFixed(1)} ms  范围 ${values[0].toFixed(1)}–${values.at(-1).toFixed(1)} ms`);
  }
} finally {
  for (const tab of tabs) {
    const result = JSON.parse(cli('close', '--tab', tab));
    if (!result.ok) console.error(`测试标签 ${tab} 关闭失败`, result.error);
  }
}
