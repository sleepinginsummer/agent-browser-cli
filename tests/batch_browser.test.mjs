import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';

const chrome = process.env.CHROME_BIN || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const script = file => readFileSync(new URL(`../src/server/${file}`, import.meta.url), 'utf8');
const asset = file => readFileSync(new URL(`../assets/${file}`, import.meta.url), 'utf8');

test('browser checks DOM events, waits and form results', {skip: !existsSync(chrome)}, () => {
  const dir = mkdtempSync(join(tmpdir(), 'actions-test-'));
  try {
    const page = join(dir, 'test.html');
    writeFileSync(page, `<!doctype html><body>
      <select><option>A<option>B</select><input type=checkbox><div>before</div>
      <article class="product"><span class="title">甲</span><span class="price">10</span></article>
      <article class="product"><span class="title">乙</span><span class="price">20</span></article>
      <article class="product"><span class="title">丙</span></article>
      <article class="product"><span class="title">丁</span><span class="price">40</span></article>
      <script>
      const observe = (${script('wait.js')});
      ${script('batch_element.js')}
      const run = (selector, action, args) => batchElement.call(document.querySelector(selector), {action, ...args});
      function check(ok, message) { if (!ok) throw Error(message); }
      (async () => {
        let changes = 0;
        document.addEventListener('change', () => changes++);
        check(run('select','select',{value:'B'}).value === 'B','select');
        check(run('select','select',{value:'X'}).error, 'missing option');
        for(let i=0;i<2;i++) check(run('input','check',{checked:true}).checked, 'check');
        check(changes === 2, 'unexpected events');
        check(run('input','assert',{checked:true}).matched, 'assert');
        check(run('select','assert',{value:'A'}).error, 'negative assertion');
        check(run('select','extract',{field:'value'}).data === 'B','value');
        check(run('body','extract',{all:true,target:'option'}).data.join() === 'A,B', 'list');
        const rows = run('body','extract',{target:'.product',fields:{name:'.title',price:'.price'},limit:3}).data;
        check(rows.length === 3, 'fields limit');
        check(rows[0].name === '甲' && rows[0].price === '10', 'fields row');
        check(rows[2].name === '丙' && rows[2].price === null, 'missing field');
        check(!rows.some(row => row.name === '丁'), 'limit cutoff');
        check(run('body','extract',{target:'.product',fields:{name:'.title'}}).data.length === 4, 'fields without limit');
        check(run('body','extract',{target:'.missing',fields:{name:'.title'}}).data.length === 0, 'empty result');
        check(run('body','extract',{target:'[',fields:{name:'.title'}}).error, 'invalid selector');
        check(run('body','extract',{target:'.product',fields:{name:'['}}).error, 'invalid field selector');
        check(run('body','extract',{all:true,target:'.product',limit:2}).data.length === 2, 'all limit');
        const div = document.querySelector('div');
        const result = observe(() => div.innerText === 'done', 250, 1000);
        setTimeout(() => div.textContent = 'done', 10);
        check((await result).matched, 'mutation');
        setTimeout(() => history.pushState({}, '', '#new'), 10);
        check((await observe(() => location.href.includes('#new'), 200, 20)).matched, 'URL');
        const change = observe('div', 200, 1000);
        div.setAttribute('aria-live', 'polite');
        check((await change).value === 'attributes', 'DOM change');
        const arm = (${script('click_text.js')});
        arm('__test_wait', 'saved', 1000);
        div.onclick = () => { div.textContent = 'saved'; setTimeout(() => div.textContent = '', 5); };
        div.click();
        await new Promise(resolve => setTimeout(resolve, 20));
        check(!div.innerText && window.__test_wait() && !('__test_wait' in window), 'short toast');
        const stale = document.createElement('div');
        stale.textContent = 'stale-saved';
        document.body.append(stale);
        const other = document.createElement('div');
        other.textContent = 'before';
        document.body.append(other);
        arm('__test_stale', 'stale-saved', 1000);
        other.onclick = () => { other.textContent = 'changed'; };
        other.click();
        await new Promise(resolve => setTimeout(resolve, 20));
        check(window.__test_stale() === false, 'stale text must not match new click');
        arm('__test_dup', 'stale-saved', 1000);
        other.onclick = () => { const d = document.createElement('div'); d.textContent = 'stale-saved'; document.body.append(d); };
        other.click();
        await new Promise(resolve => setTimeout(resolve, 10));
        check(window.__test_dup() === true, 'new occurrence of old text');
        arm('__test_async', 'async-done', 1000);
        other.onclick = () => setTimeout(() => { const d = document.createElement('div'); d.textContent = 'async-done'; document.body.append(d); }, 30);
        other.click();
        check(window.__test_async.peek() === false, 'async text must not match immediately');
        await new Promise(resolve => setTimeout(resolve, 60));
        check(window.__test_async.peek() === true && window.__test_async() === true, 'async toast');
        check(!(await observe(() => new Promise(()=>{}), 50, 20)).ok,'hung promise');
        check((await observe(() => true, 50, 20)).ok,'immediate');
        document.body.textContent='PASSED';
      })().catch(e=>document.body.textContent=e.stack);
      </script>`);
    const dom = execFileSync(chrome, ['--headless', '--no-first-run','--disable-background-networking',
      '--disable-extensions', `--user-data-dir=${dir}/profile`, '--virtual-time-budget=2000', '--dump-dom',
      pathToFileURL(page).href], {encoding:'utf8', timeout:20000, stdio:['ignore','pipe','pipe']});
    assert.match(dom, /<body>PASSED<\/body>/);
  } finally {
    rmSync(dir, {recursive:true, force:true, maxRetries:3});
  }
});

test('browser checks nested Shadow DOM queries, wait --deep, and extract filter', {skip: !existsSync(chrome)}, () => {
  const dir = mkdtempSync(join(tmpdir(), 'shadow-batch-test-'));
  try {
    const page = join(dir, 'shadow.html');
    writeFileSync(page, `<!doctype html><body>
      <div id="app"></div>
      <script>
      ${asset('dom_query.js')}
      const observe = (${script('wait.js')});
      ${script('batch_element.js')}
      function check(ok, message) { if (!ok) throw Error(message); }
      (async () => {
        const host = document.getElementById('app');
        const root1 = host.attachShadow({ mode: 'open' });
        root1.innerHTML = '<div class="mail-list"></div>';
        const list = root1.querySelector('.mail-list');
        function addMail(subject, sender) {
          const item = document.createElement('div');
          item.className = 'mail-item';
          const inner = item.attachShadow({ mode: 'open' });
          inner.innerHTML = '<span class="subject"></span><span class="sender"></span>';
          inner.querySelector('.subject').textContent = subject;
          inner.querySelector('.sender').textContent = sender;
          list.appendChild(item);
        }
        addMail('普通周报 1', '同事A');
        addMail('普通周报 2', '同事B');
        addMail('商务合作邀请', '示例公司');
        addMail('Sponsor Proposal', 'Example');
        addMail('合作退订通知', '系统');

        // 1. 浅层查询找不到 Shadow DOM 内部元素，深层查询可以找到
        check(__abcDomQuery.queryAll(document, '.mail-item', false).length === 0, 'shallow should not enter shadow');
        check(__abcDomQuery.queryAll(document, '.mail-item', true).length === 5, 'deep should find all items');
        check(__abcDomQuery.queryOne(document, '.mail-list', true) === list, 'deep queryOne');

        // 2. extract deep + filter 必须先过滤再 limit
        const filtered = batchElement.call(window, {
          action: 'extract',
          target: '.mail-item',
          deep: true,
          fields: { subject: '.subject', sender: '.sender' },
          filter: { field: 'subject', contains_any: ['赞助', '合作', 'sponsor'], exclude: '退订', ignore_case: true },
          limit: 2,
        }).data;
        check(filtered.length === 2, 'filter before limit count: ' + JSON.stringify(filtered));
        check(filtered[0].subject === '商务合作邀请' && filtered[0].sender === '示例公司', 'first filtered row');
        check(filtered[1].subject === 'Sponsor Proposal' && filtered[1].sender === 'Example', 'second filtered row');

        // 3. extract fields 不传 filter.field 时跨所有字段匹配
        const bySender = batchElement.call(window, {
          action: 'extract',
          target: '.mail-item',
          deep: true,
          fields: { subject: '.subject', sender: '.sender' },
          filter: { contains: '示例公司' },
        }).data;
        check(bySender.length === 1 && bySender[0].subject === '商务合作邀请', 'filter across all fields');

        // 4. extract all + deep + filter
        const subjects = batchElement.call(window, {
          action: 'extract',
          target: '.subject',
          all: true,
          deep: true,
          filter: { contains_any: ['sponsor', '合作'], exclude: '退订', ignore_case: true },
        }).data;
        check(subjects.length === 2, 'extract all deep filter: ' + JSON.stringify(subjects));

        // 5. wait --selector --deep 等待动态注入的嵌套 Shadow DOM 元素
        const waitDynamic = observe(() => !!__abcDomQuery.queryOne(document, '.late-badge', true), 500, 20, 0, true);
        setTimeout(() => {
          const badge = document.createElement('span');
          badge.className = 'late-badge';
          badge.textContent = 'ready';
          list.appendChild(badge);
        }, 30);
        check((await waitDynamic).matched, 'wait deep dynamic selector');

        // 6. 深层列表清空时也要结束等待。
        const waitDeepChange = observe('.mail-list', 500, 20, 0, true);
        setTimeout(() => { list.innerHTML = ''; }, 30);
        check((await waitDeepChange).matched, 'wait change deep on empty result');
        check(!list.childElementCount, 'empty result');

        // 深层列表先移除加载提示，再更新旧行。两次变化都应重新开始静默计时。
        list.innerHTML = '<span class="row">old</span><progress></progress>';
        const start = performance.now();
        const stable = observe(() => !!list.querySelector('.row'), 650, 20, 150, true);
        setTimeout(() => list.lastChild.remove(), 100);
        setTimeout(() => { list.firstChild.textContent = 'new'; }, 210);
        const settled = await stable;
        const result = [settled.matched, list.firstChild.textContent, performance.now() - start];
        await new Promise(resolve => setTimeout(resolve, 80));
        const changed = observe('#app', 250, 20, 0, true);
        list.dataset.state = 'ready';
        const attr = await changed;
        check(result[0] && result[1] === 'new' && result[2] >= 359 && attr.matched,
          'stable and nested attribute: ' + JSON.stringify([result, attr]));

        // 动作完成前已经发生的变化也要保留，取回、取消和过期均须清理注册项。
        const arm = (selector, ttl = 400) => observe(selector, ttl, 20, 0, true, '__testChange');
        check(arm('.mail-list'), 'arm');
        list.setAttribute('aria-busy', 'true');
        list.removeAttribute('aria-busy');
        await Promise.resolve();
        check((await window.__testChange.take(100)).matched && !window.__testChange, 'transient change');
        arm('.row');
        list.firstChild.replaceWith(list.firstChild.cloneNode(true));
        check((await window.__testChange.take(100)).matched, 'same text replacement');
        arm('.later');
        list.firstChild.className = 'later';
        check((await window.__testChange.take(100)).matched, 'missing target appears');
        arm('.later');
        list.dataset.unrelated = 'outside';
        check(!(await window.__testChange.take(50)).matched && !window.__testChange, 'unrelated change');
        arm('.later');
        window.__testChange.cancel();
        check(!window.__testChange, 'cancel');
        arm('.later', 30);
        await new Promise(resolve => setTimeout(resolve, 50));
        check(!window.__testChange, 'expiry');
        const nested = observe('#app', 300, 20, 0, true);
        list.firstChild.attachShadow({mode:'open'});
        check((await nested).matched, 'new shadow on existing host');

        document.body.textContent = 'PASSED';
      })().catch(e => { document.body.textContent = e.stack || String(e); });
      </script>`);
    const dom = execFileSync(chrome, ['--headless', '--no-first-run', '--disable-background-networking',
      '--disable-extensions', `--user-data-dir=${dir}/profile`, '--virtual-time-budget=2000', '--dump-dom',
      pathToFileURL(page).href], {encoding:'utf8', timeout:20000, stdio:['ignore','pipe','pipe']});
    assert.match(dom, /<body>PASSED<\/body>/);
  } finally {
    rmSync(dir, {recursive:true, force:true, maxRetries:3});
  }
});
