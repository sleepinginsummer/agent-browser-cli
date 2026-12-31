import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';

const pkg = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
const name = Object.keys(pkg.bin)[0] + (process.platform === 'win32' ? '.exe' : '');
export const binary = fileURLToPath(new URL(`../target/release/${name}`, import.meta.url));

export function runCli(args, timeout = 30000) {
  const res = spawnSync(binary, args, { encoding: 'utf8', timeout });
  if (res.error) throw res.error;
  return res;
}

export function cliJson(args, timeout = 30000) {
  return JSON.parse(execFileSync(binary, args, { encoding: 'utf8', timeout }));
}

// 未显式启用时连 status 都不调用。明确要求执行时，缺少构建产物或扩展应当报错。
export function gate(flag) {
  if (process.env[flag] !== '1') return `未开启 ${flag}`;
  assert.equal(cliJson(['status'], 5000).connection?.extension_connected, true, '请用 release 重启 daemon 并连接 Chrome 扩展');
  return false;
}

// 轮询时主动让出事件循环，本地测试页的 HTTP 服务也运行在这个进程中。
export async function ready(tab, condition = 'true', execute = cliJson, timeout = 20000) {
  const deadline = performance.now() + timeout;
  const probe = `return location.href !== 'about:blank' && ['interactive','complete'].includes(document.readyState) && !!(${condition})`;
  while (performance.now() < deadline) {
    const value = execute(['exec', '--fast', '--compact', '--tab', tab, probe], Math.max(1, Math.ceil(deadline - performance.now())));
    if (value === true) return;
    if (value !== false && !(value?.ok === false && /未连接|context was destroyed|Cannot find context|navigated/i.test(value.error))) {
      throw new Error('页面就绪探测失败，请检查标签页和扩展连接');
    }
    await delay(75);
  }
  throw new Error(`页面未在 ${timeout} ms 内就绪`);
}

export function closeTab(tab) {
  if (tab) assert.equal(cliJson(['close', '--tab', tab], 5000).ok, true, '测试标签页关闭失败');
}

export async function openBackground(url, condition) {
  const opened = cliJson(['open', url, '--background', '--timeout', '20']);
  const tab = opened.result?.opened_session_key;
  assert.ok(opened.ok && tab, '打开测试标签页失败');
  try {
    await ready(tab, condition);
    return tab;
  } catch (error) {
    closeTab(tab);
    throw error;
  }
}
