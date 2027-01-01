import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import test from 'node:test';
import { binary, cliJson, closeTab, gate, openBackground, ready, runCli } from './e2e_helpers.mjs';

const skipReason = gate('ABC_EXTERNAL_E2E');

test('Real E2E: GitHub 仓库页读取与 --raw --timings', { skip: skipReason }, async () => {
  let tabKey = null;
  try {
    tabKey = await openBackground('https://github.com/sleepinginsummer/agent-browser-cli');
    const waited = cliJson(['wait', '--tab', tabKey, '--selector', 'article.markdown-body', '--timeout', '20']);
    assert.equal(waited.ok, true, waited.error);

    const titleRes = runCli(['exec', '--fast', '--raw', '--timings', '--tab', tabKey, 'return document.title']);
    assert.equal(titleRes.status, 0, titleRes.stderr);
    assert.match(titleRes.stdout, /agent-browser-cli/i);
    assert.match(titleRes.stderr, /\[timing\]/);

    const headings = cliJson([
      'batch', '--compact', '--tab', tabKey,
      JSON.stringify([{ action: 'extract', target: 'article.markdown-body h2', all: true, limit: 6 }]),
    ]);
    assert.ok(Array.isArray(headings) && headings.length >= 3, `unexpected headings: ${JSON.stringify(headings)}`);
  } finally {
    closeTab(tabKey);
  }
});

test('Real E2E: 百度后台标签页 --ensure 搜索新闻并读取正文', { skip: skipReason }, async () => {
  let searchTab = null;
  let newsTab = null;
  try {
    searchTab = await openBackground('https://www.baidu.com');
    const waited = cliJson(['wait', '--tab', searchTab, '--selector', 'input, textarea', '--timeout', '15']);
    assert.equal(waited.ok, true, waited.error);

    // 通过视口快照定位当前可见搜索框与「百度一下」按钮（兼容百度首页改版）
    const snap = execFileSync(binary, ['snapshot', '--viewport', '--compact', '--tab', searchTab, '--limit', '30'], {
      encoding: 'utf8',
    });
    const inputMatch = snap.match(/(@e\d+)\s+textbox\b/);
    const btnMatch = snap.match(/(@e\d+)\s+button\s+"百度一下"/);
    assert.ok(inputMatch && btnMatch, `百度首页控件定位失败:\n${snap}`);

    const batchOut = cliJson([
      'batch', '--compact', '--tab', searchTab,
      JSON.stringify([
        { action: 'fill', target: inputMatch[1], value: 'Rust 编程语言 新闻', ensure: true },
        { action: 'click', target: btnMatch[1], ensure: true, wait_change: '#content_left', wait_timeout: 12 },
        { action: 'wait', selector: '#content_left h3 a', timeout: 12 },
        { action: 'extract', target: '#content_left h3 a', all: true, limit: 5 },
      ]),
    ], 40000);
    assert.ok(Array.isArray(batchOut) && batchOut.length >= 1, `百度搜索失败: ${JSON.stringify(batchOut)}`);

    const newsUrlRes = runCli([
      'exec', '--fast', '--raw', '--tab', searchTab,
      'const a = document.querySelector("#content_left h3 a"); return a ? a.href : ""',
    ]);
    const newsUrl = newsUrlRes.stdout.trim();
    assert.ok(newsUrl.startsWith('http'), `未获取到有效新闻链接: ${newsUrl}`);

    newsTab = await openBackground(newsUrl, 'document.body.innerText.trim().length > 50');
    const scanned = cliJson(['scan', '--tab', newsTab, '--text-only', '--max-chars', '800']);
    assert.equal(scanned.ok, true, scanned.error);
    assert.ok((scanned.result?.content || '').trim().length > 50, '新闻正文内容过短');
  } finally {
    try { closeTab(newsTab); } finally { closeTab(searchTab); }
  }
});

test('Real E2E: LINUX DO 列表提取与关键词过滤', { skip: skipReason }, async () => {
  let tabKey = null;
  try {
    tabKey = await openBackground('https://linux.do/latest', '!!document.querySelector("tr.topic-list-item")');

    const latest = cliJson([
      'batch', '--compact', '--tab', tabKey,
      JSON.stringify([{
        action: 'extract',
        target: 'tr.topic-list-item',
        fields: { title: 'a.title', replies: '.posts' },
        limit: 5,
      }]),
    ]);
    assert.ok(Array.isArray(latest) && latest.length >= 1, `LINUX DO 提取失败: ${JSON.stringify(latest)}`);

    const filtered = cliJson([
      'batch', '--compact', '--tab', tabKey,
      JSON.stringify([{
        action: 'extract',
        target: 'tr.topic-list-item',
        fields: { title: 'a.title', replies: '.posts' },
        filter: { field: 'title', contains_any: ['AI', 'Claude', 'Gemini', 'GPT', 'Agent', 'Qwen', 'Codex'], ignore_case: true },
        limit: 5,
      }]),
    ]);
    assert.ok(Array.isArray(filtered) && filtered.every(row => /AI|Claude|Gemini|GPT|Agent|Qwen|Codex/i.test(row.title)), '关键词过滤结果不匹配');
  } finally {
    closeTab(tabKey);
  }
});

const feishuUrl = process.env.ABC_FEISHU_TEST_URL?.trim();
test('Real E2E: 飞书测试文档读取与可选写入', { skip: skipReason || (!feishuUrl && '未指定 ABC_FEISHU_TEST_URL') }, async () => {
  let tabKey = null;
  try {
    const url = new URL(feishuUrl);
    assert.ok(url.protocol === 'https:' && url.hostname.endsWith('.feishu.cn') && /^\/(wiki|docx)\//.test(url.pathname), '请指定飞书测试文档');
    tabKey = await openBackground(url.href, 'document.body.innerText.includes("测试文档")');

    const scanned = cliJson(['scan', '--tab', tabKey, '--text-only', '--max-chars', '2000']);
    assert.equal(scanned.ok, true, scanned.error);
    const content = scanned.result?.content || '';
    assert.ok(content.includes('测试文档'), '没有确认测试文档，请检查登录状态和文档地址');

    if (process.env.ABC_FEISHU_WRITE === '1') {
      // 已在编辑模式时，“编辑”按钮会打开模式菜单，不能据此判断是否可编辑。
      const editor = '[data-block-type="text"] .zone-container.text-editor[contenteditable=true]';
      const editable = `!!document.querySelector('${editor}')`;
      if (cliJson(['exec', '--fast', '--compact', '--tab', tabKey, `return ${editable}`]) !== true) {
        const snap = execFileSync(binary, ['snapshot', '--viewport', '--compact', '--tab', tabKey, '--limit', '40'], {
          encoding: 'utf8',
        });
        const editMatch = snap.match(/(@e\d+)\s+button\s+"编辑"/);
        if (editMatch) cliJson(['click', editMatch[1], '--tab', tabKey, '--compact']);
      }
      await ready(tabKey, `document.title.includes('测试文档') &&
        [...document.querySelectorAll('${editor}')].at(-1)?.querySelector('[data-leaf=true]:not([data-enter])')?.lastChild?.nodeType === Node.TEXT_NODE`);
      const marker = `e2e-write-${Date.now()}`;
      const writeRes = runCli([
        'exec', '--fast', '--raw', '--tab', tabKey,
        `const last = [...document.querySelectorAll('${editor}')].at(-1);
         if (!last || !document.title.includes('测试文档')) return "NO_EDITOR";
         // 光标必须在最后一段的正文叶节点内，不能插到行尾占位符或编辑器根节点之后。
         const leaf = [...last.querySelectorAll('[data-leaf=true]:not([data-enter])')].at(-1);
         const text = leaf?.lastChild;
         if (text?.nodeType !== Node.TEXT_NODE) return "NO_TEXT";
         last.focus();
         window.getSelection().collapse(text, text.length);
         if (!last.contains(window.getSelection().anchorNode)) return "NO_SELECTION";
         return "OK";`,
      ]);
      assert.equal(writeRes.status, 0, '飞书写入执行失败');
      assert.equal(writeRes.stdout.trim(), 'OK', '未能定位文末光标');
      // 等待编辑器收到 selectionchange，再交给它自己的粘贴处理器，避免只改到临时 DOM。
      const pasted = cliJson(['exec', '--fast', '--compact', '--tab', tabKey,
        `const last = [...document.querySelectorAll('${editor}')].at(-1);
         const sel = window.getSelection();
         if (!sel.isCollapsed || !last?.contains(sel.anchorNode)) return false;
         const data = new DataTransfer();
         data.setData('text/plain', ' ${marker}');
         last.dispatchEvent(new ClipboardEvent('paste', {clipboardData:data, bubbles:true, cancelable:true}));
         return true;`]);
      assert.equal(pasted, true, '未能派发粘贴事件');
      // 等编辑器呈现修改，再验证确实切换到新文档，避免误读刷新前的内容。
      const hasMarker = `[...document.querySelectorAll(".zone-container.text-editor")].some(e => e.innerText.includes("${marker}"))`;
      await ready(tabKey, hasMarker);
      // 留出云端同步时间，持久化仍以刷新后的独立读取为准。
      await new Promise(resolve => setTimeout(resolve, 2500));
      const origin = cliJson(['exec', '--fast', '--compact', '--tab', tabKey, 'return performance.timeOrigin']);
      assert.equal(typeof origin, 'number');
      cliJson(['exec', '--fast', '--compact', '--tab', tabKey, 'setTimeout(() => location.reload(), 0); return true']);
      await ready(tabKey, `performance.timeOrigin !== ${origin} && ${hasMarker}`);
    }
  } finally {
    closeTab(tabKey);
  }
});
