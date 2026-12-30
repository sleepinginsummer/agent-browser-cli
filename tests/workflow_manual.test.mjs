import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';

const chrome = process.env.CHROME_BIN || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const manual = readFileSync(new URL('../src/cli/workflow/manual.js', import.meta.url), 'utf8');

test('manual recorder stores only safe structural paths and parameterizable changes', {skip: !existsSync(chrome)}, () => {
  const dir = mkdtempSync(join(tmpdir(), 'manual-record-test-'));
  try {
    const page = join(dir, 'test.html');
    writeFileSync(page, `<!doctype html><html><body><script>
      // 此用例用合成事件逐项覆盖字段筛选。下方 CDP 用例单独验证真实事件来源。
      const manual = (${manual.replaceAll("if (!event.isTrusted) return;", "")});
      const marker = 'agent-browser-cli-manual-test';
      function check(ok, message) { if (!ok) throw Error(message); }
      const read = () => manual({op:'read', marker});
      const stop = () => manual({op:'stop', marker, reason:'stop'});
      (async () => {
        document.body.innerHTML = \`
          <div><button id="clickme" class="action">提交订单</button></div>
          <div>
            <input id="nickname" type="text" name="nickname" value="alice">
            <input id="pw" type="password" value="secret-password">
            <input id="upload" type="file">
            <input id="otp" autocomplete="one-time-code" value="one-time-secret">
            <input id="private" data-private value="private-value">
            <textarea id="note">initial text</textarea>
            <select id="choice"><option value="A">甲</option><option value="B">乙</option></select>
            <input id="check" type="checkbox">
          </div>\`;
        const htmlPath = 'html:nth-of-type(1)';
        const bodyPath = htmlPath + ' > body:nth-of-type(1)';
        const first = () => document.querySelector('button');
        const inputs = () => document.querySelectorAll('input');

        let result = manual({op:'start', marker, expiresAt: Date.now() + 5000});
        check(result.ok === true, 'start');
        first().click();
        let snap = read();
        check(snap.actions.length === 1 && snap.actions[0].action === 'click', 'click recorded');
        const clickTarget = snap.actions[0].target;
        check(clickTarget === bodyPath + ' > div:nth-of-type(1) > button:nth-of-type(1)', 'safe path: ' + clickTarget);
        check(document.querySelector(clickTarget) === first(), 'path resolves');
        check(!JSON.stringify(snap).includes('提交订单') && !JSON.stringify(snap).includes('clickme') && !JSON.stringify(snap).includes('class'), 'no text/id/class');

        const setChange = (el, value) => {
          if (value !== undefined) el.value = value;
          el.dispatchEvent(new Event('change', {bubbles:true}));
        };
        const name = document.querySelector('#nickname');
        setChange(name, 'secret-input-value');
        const note = document.querySelector('#note');
        setChange(note, 'private note');
        const choice = document.querySelector('#choice');
        setChange(choice, 'B');
        snap = read();
        check(snap.actions.length === 4, 'input changes recorded');
        check(snap.actions[1].action === 'fill' && document.querySelector(snap.actions[1].target) === name, 'fill target');
        check(snap.actions[2].action === 'fill' && document.querySelector(snap.actions[2].target) === note, 'textarea target');
        check(snap.actions[3].action === 'select' && document.querySelector(snap.actions[3].target) === choice, 'select target');
        const serialized = JSON.stringify(snap);
        for (const hidden of ['secret-input-value', 'private note', 'one-time-secret', 'alice', 'secret-password', 'private-value', 'nickname', 'note']) {
          check(!serialized.includes(hidden), '敏感内容未进入录制: ' + hidden);
        }

        document.querySelector('#check').click();
        check(read().actions.length === 5 && read().actions[4].action === 'click', 'checkbox click once');

        for (const el of [document.querySelector('#pw'), document.querySelector('#upload'), document.querySelector('#otp'), document.querySelector('#private')]) {
          el.dispatchEvent(new MouseEvent('click', {bubbles:true}));
          el.dispatchEvent(new Event('change', {bubbles:true}));
        }
        check(read().actions.length === 5, 'password/file/privacy fields excluded');

        const stopped = stop();
        check(!stopped.missing && stopped.actions.length === 5, 'stop returns actions');
        check(read().missing === true, 'stop removes state and listeners');
        first().click();
        check(read().missing === true, 'click after stop ignored');

        result = manual({op:'start', marker, expiresAt: Date.now() + 30});
        check(result.ok === true, 'restart');
        const early = manual({op:'read', marker});
        check(early.expired === false, 'not expired early');
        await new Promise(resolve => setTimeout(resolve, 80));
        const expired = manual({op:'read', marker});
        check(expired.expired === true && expired.actions.length === 0, 'auto timeout');
        first().click();
        const afterExpire = manual({op:'stop', marker, reason:'timeout'});
        check(afterExpire.expired === true && afterExpire.actions.length === 0, 'expired listener ignores clicks');
        check(read().missing === true, 'timeout cleanup');

        document.body.textContent = 'PASSED';
      })().catch(e => { document.body.textContent = e.stack; });
    </script></body></html>`);
    const dom = execFileSync(chrome, ['--headless', '--no-first-run', '--disable-background-networking',
      '--disable-extensions', `--user-data-dir=${dir}/profile`, '--virtual-time-budget=3000', '--dump-dom',
      pathToFileURL(page).href], {encoding: 'utf8', timeout: 20000, stdio: ['ignore', 'pipe', 'pipe']});
    assert.match(dom, /<body>PASSED<\/body>/);
  } finally {
    rmSync(dir, {recursive: true, force: true, maxRetries: 3});
  }
});

test('manual recorder uses an isolated world and reports navigation as missing',
  {skip: !existsSync(chrome), timeout: 20000}, async t => {
  const profile = mkdtempSync(join(tmpdir(), 'manual-world-test-'));
  const proc = spawn(chrome, ['--headless', '--no-first-run', '--disable-background-networking',
    '--remote-debugging-pipe', `--user-data-dir=${profile}`,
    'data:text/html,<html><body><div><button>x</button></div><div><input type=text></div></body></html>'],
    {stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe']});
  t.after(async () => {
    if (proc.exitCode == null && proc.signalCode == null) {
      const ended = once(proc, 'exit');
      proc.kill();
      await ended;
    }
    rmSync(profile, {recursive: true, force: true, maxRetries: 3});
  });
  let buffer = '', id = 0, sessionId;
  const pending = new Map();
  proc.stdio[4].setEncoding('utf8').on('data', data => {
    const chunks = (buffer + data).split('\0');
    buffer = chunks.pop();
    for (const chunk of chunks) {
      const msg = JSON.parse(chunk);
      pending.get(msg.id)?.(msg);
      pending.delete(msg.id);
    }
  });
  const call = (method, params = {}) => new Promise((resolve, reject) => {
    pending.set(++id, msg => msg.error ? reject(Error(msg.error.message)) : resolve(msg.result));
    proc.stdio[3].write(JSON.stringify({id, sessionId, method, params}) + '\0');
  });
  const {targetId} = await call('Target.createTarget', {url: 'about:blank'});
  ({sessionId} = await call('Target.attachToTarget', {targetId, flatten: true}));
  const tree = await call('Page.getFrameTree');
  const frameId = tree.frameTree.frame.id;
  const world = 'agent-browser-cli-manual-test';
  const worldContext = async () =>
    (await call('Page.createIsolatedWorld', {frameId, worldName: world})).executionContextId;
  const evaluate = async (contextId, expression) => {
    const params = {expression, returnByValue: true, awaitPromise: true};
    if (contextId !== undefined) params.contextId = contextId;
    const reply = await call('Runtime.evaluate', params);
    if (reply.exceptionDetails) throw Error(reply.exceptionDetails.exception?.description || reply.exceptionDetails.text);
    return reply.result.value;
  };
  await call('Page.navigate', {url: 'data:text/html,<html><body><div><button>x</button></div><div><input type=text></div></body></html>'});
  await new Promise(resolve => setTimeout(resolve, 150));
  let contextId = await worldContext();
  assert.deepEqual(
    await evaluate(contextId, `(${manual})({op:'start',marker:'m',expiresAt:${Date.now() + 60000}})`),
    {ok: true}
  );
  assert.equal(await evaluate(undefined, 'typeof globalThis.__agent_browser_cli_manual_record__'), 'undefined');
  await evaluate(undefined, `document.querySelector('button').click();
    const input = document.querySelector('input'); input.value = 'secret';
    input.dispatchEvent(new Event('change', {bubbles: true}));`);
  assert.equal((await evaluate(contextId, `(${manual})({op:'read',marker:'m'})`)).actions.length, 0);
  for (const type of ['mousePressed','mouseReleased']) {
    await call('Input.dispatchMouseEvent', {type, x:16, y:16, button:'left', clickCount:1});
  }
  await evaluate(undefined, "document.querySelector('input').focus()");
  await call('Input.insertText', {text:'private'});
  await evaluate(undefined, "document.querySelector('input').blur()");
  const stopped = await evaluate(contextId, `(${manual})({op:'stop',marker:'m',reason:'stop'})`);
  assert.equal(stopped.actions.length, 2);
  assert.match(stopped.actions[0].target, /^html:nth-of-type\(1\) > body:nth-of-type\(1\)/);
  assert.ok(!JSON.stringify(stopped).includes('secret'));
  assert.equal(await evaluate(contextId, `(${manual})({op:'read',marker:'m'})`).then(() => 'ctx-alive'), 'ctx-alive');
  contextId = await worldContext();
  await evaluate(contextId, `(${manual})({op:'start',marker:'m',expiresAt:${Date.now() + 60000}})`);
  await call('Page.navigate', {url: 'data:text/html,<html><body><p>next</p></body></html>'});
  await new Promise(resolve => setTimeout(resolve, 200));
  const nextContext = await worldContext();
  assert.deepEqual(
    await evaluate(nextContext, `(${manual})({op:'read',marker:'m'})`),
    {missing: true}
  );
});
