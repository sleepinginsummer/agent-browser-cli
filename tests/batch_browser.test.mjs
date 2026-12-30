import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';

const chrome = process.env.CHROME_BIN || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const script = file => readFileSync(new URL(`../src/server/${file}`, import.meta.url), 'utf8');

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
