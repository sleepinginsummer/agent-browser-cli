import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { binary, closeTab, gate, openBackground, runCli } from './e2e_helpers.mjs';
import { createServer } from 'node:http';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const file = rel => fileURLToPath(new URL(rel, import.meta.url));

async function startFixtureServer() {
  const html = readFileSync(file('./fixtures/shadow-mail.html'), 'utf8');
  const server = createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(html);
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  return {
    url: `http://127.0.0.1:${port}/shadow-mail.html`,
    close: () => new Promise(resolve => server.close(resolve)),
  };
}

test('E2E: real Chrome Shadow DOM mail search, filter, --raw, and --timings', { skip: gate('ABC_REAL_E2E') }, async () => {
  const fixture = await startFixtureServer();
  let tabKey = null;
  try {
    // 1. 打开本地 Shadow DOM 办公测试页并等待扩展会话挂载
    tabKey = await openBackground(fixture.url, "!!document.getElementById('mail-app')?.shadowRoot");

    // 2. wait --selector --deep 等待多层 Shadow DOM 邮件列表渲染就绪
    const waited = JSON.parse(execFileSync(binary, ['wait', '--tab', tabKey, '--selector', '.mail-item', '--deep', '--timeout', '10'], { encoding: 'utf8' }));
    assert.equal(waited.ok, true, waited.error);

    // 3. exec --fast --raw + --timings：纯文本无引号输出，stderr 输出分阶段耗时
    const rawRes = runCli(['exec', '--fast', '--raw', '--timings', '--tab', tabKey, 'return document.title']);
    assert.equal(rawRes.status, 0, rawRes.stderr);
    assert.equal(rawRes.stdout.trim(), '影域邮箱 - 真实办公 Shadow DOM 测试页');
    assert.match(rawRes.stderr, /\[timing\]/);
    assert.match(rawRes.stderr, /cli_init/);
    assert.match(rawRes.stderr, /daemon_request/);
    assert.match(rawRes.stderr, /bridge_roundtrip/);

    // 4. find --deep --compact 查找 Shadow DOM 内搜索按钮
    const found = execFileSync(binary, ['find', '搜索', '--deep', '--compact', '--tab', tabKey], { encoding: 'utf8' });
    assert.match(found, /button "搜索"/);

    // 5. 一条 batch 完成：填写关键词 -> 点击搜索(wait_change) -> 等结果稳定 -> deep extract + filter + limit
    const searchBatch = [
      { action: 'fill', target: '#search-input', value: '合作', deep: true },
      { action: 'click', target: '#search-btn', deep: true, wait_change: '.mail-list', wait_timeout: 5 },
      { action: 'wait', selector: '.mail-item, .empty-result', deep: true, stable_ms: 100 },
      {
        action: 'extract',
        target: '.mail-item',
        deep: true,
        fields: { subject: '.subject', sender: '.sender', date: '.date' },
        filter: { field: 'subject', contains_any: ['赞助', '合作', 'sponsor'], exclude: '退订', ignore_case: true },
        limit: 10
      }
    ];
    const searchOut = JSON.parse(execFileSync(binary, ['batch', '--compact', '--tab', tabKey, JSON.stringify(searchBatch)], { encoding: 'utf8' }));
    assert.equal(searchOut.length, 2, `unexpected searchOut: ${JSON.stringify(searchOut)}`);
    assert.equal(searchOut[0].subject, '商务合作与住宅代理赞助邀约');
    assert.equal(searchOut[1].subject, '年终代理渠道合作方案');

    // 6. click + wait_change + 零结果场景（后台标签页稳定触发，不误报超时，正确识别 .empty-result）
    const emptyBatch = [
      { action: 'fill', target: '#search-input', value: '绝对不存在的关键词XYZ', deep: true },
      { action: 'click', target: '#search-btn', deep: true, wait_change: '.mail-list', wait_timeout: 5 },
      { action: 'wait', selector: '.empty-result', deep: true, timeout: 5 },
      { action: 'text', target: '.empty-result', deep: true }
    ];
    const emptyOut = JSON.parse(execFileSync(binary, ['batch', '--compact', '--tab', tabKey, JSON.stringify(emptyBatch)], { encoding: 'utf8' }));
    assert.equal(typeof emptyOut, 'string', `emptyBatch failed: ${JSON.stringify(emptyOut)}`);
    assert.match(emptyOut, /未找到相关邮件/);
  } finally {
    try { closeTab(tabKey); } finally { await fixture.close(); }
  }
});
