// CHROME=/path/to/chrome node --test tests/locator.test.mjs. No extension or daemon needed.
import test from 'node:test';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {existsSync, mkdtempSync, readFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {once} from 'node:events';

const chrome = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const asset = name => readFileSync(new URL(`../assets/${name}.js`, import.meta.url), 'utf8');
const locator = `(${asset('locator')})`;
const controls = `(${asset('controls')})`;

test('strict locators, nested frames, shadow roots, CDP refs and actionability',
  {skip: !existsSync(chrome), timeout: 20000}, async t => {
  const profile = mkdtempSync(join(tmpdir(), 'locator-test-'));
  const proc = spawn(chrome, ['--headless', '--no-first-run', '--disable-background-networking',
    '--remote-debugging-pipe', `--user-data-dir=${profile}`, 'about:blank'],
    {stdio:['ignore','ignore','ignore','pipe','pipe']});
  t.after(async () => {
    if (proc.exitCode == null && proc.signalCode == null) {
      const ended = once(proc, 'exit');
      proc.kill();
      await ended;
    }
    rmSync(profile, {recursive:true,force:true,maxRetries:3});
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
  const call = (method, params = {}) => new Promise((resolve,reject) => {
    pending.set(++id, m => m.error ? reject(Error(m.error.message)) : resolve(m.result));
    proc.stdio[3].write(JSON.stringify({id,sessionId,method,params}) + '\0');
  });
  const {targetId} = await call('Target.createTarget',{url:'about:blank'});
  ({sessionId} = await call('Target.attachToTarget',{targetId,flatten:true}));
  const evaluate = async expression => {
    const {result,exceptionDetails} = await call('Runtime.evaluate',{expression,returnByValue:true,awaitPromise:true});
    if (exceptionDetails) throw Error(exceptionDetails.exception.description);
    return result.value;
  };
  const action = options => evaluate(`${locator}(${JSON.stringify({action:'click',ensure:true,waitMs:350,intervalMs:25,...options})}).run()`);
  await evaluate(`(async () => {
    document.body.innerHTML = '<button id="a"><span>保存</span></button><section><button>保存</button></section><iframe></iframe><iframe sandbox></iframe>';
    window.clicks = 0;
    document.addEventListener('click', () => clicks++);
    const frame = document.querySelector('iframe');
    frame.srcdoc = '<div></div>';
    await new Promise(r => frame.onload = r);
    const root = frame.contentDocument.querySelector('div').attachShadow({mode:'open'});
    root.innerHTML = '<label for="q">邮箱</label><input id="q" placeholder="Email"><button aria-labelledby="caption">OK</button><span id="caption">确认</span>';
    window.q = root.querySelector('input');
    window.confirmButton = root.querySelector('button');
    confirmButton.onclick = () => clicks++;
  })()`);
  await assert.rejects(action({text:'保存'}), /matched 2/);
  // daemon 用结构化结果区分未派发的定位失败和已经触发的点击异常。
  const checked = css => evaluate(`${locator}(${JSON.stringify({action:'click',css})}).run(true)`);
  assert.deepEqual(await checked('#not-present'), {locatorMiss:0});
  assert.equal((await checked('button')).locatorMiss > 1, true);
  await assert.rejects(action({css:'button',root:'button'}), /root matched/);
  assert.equal(await evaluate('clicks'),0);
  await action({root:'section',role:'button',name:'保存'});
  await action({role:'button',name:'确认'});
  await action({action:'fill',label:'邮箱',value:'a'});
  await action({action:'fill',placeholder:'Email',value:'b',append:true});
  assert.equal(await evaluate('q.value'),'ab');
  assert.equal(await evaluate('clicks'),2);
  const options = '{offset:0,limit:10}';
  const deep = {serialization:'deep',additionalParameters:{maxNodeDepth:0}};
  for (const [extra,total] of [['',2],[`,${locator}({})`,4],[`,${locator}({root:'iframe:first-of-type',label:'邮箱'})`,1]]) {
    const {result} = await call('Runtime.evaluate',{expression:`${controls}(${options}${extra})`,serializationOptions:deep});
    const [header,...nodes] = result.deepSerializedValue.value;
    assert.equal(JSON.parse(header.value).total,total);
    assert.equal(nodes.length,total);
    for (const node of nodes) assert.ok(node.value.backendNodeId > 0);
    if (total === 1) {
      const {object} = await call('DOM.resolveNode',{backendNodeId:nodes[0].value.backendNodeId});
      const {result} = await call('Runtime.callFunctionOn',{objectId:object.objectId,returnByValue:true,awaitPromise:true,
        functionDeclaration:`function(){return ${locator}({ensure:true,action:'fill',waitMs:500,intervalMs:30,value:'ref'},this).run()}`});
      assert.equal(result.value.success,true);
      assert.equal(await evaluate('q.value'),'ref');
    }
  }
  await evaluate(`window.cover = document.body.appendChild(document.createElement('div')); cover.style='position:fixed;inset:0;z-index:99';void 0`);
  await assert.rejects(action({role:'button',name:'确认',waitMs:90}), /obscured/);
  await assert.rejects(action({action:'fill',label:'邮箱',value:'bad',waitMs:90}), /obscured/);
  assert.equal(await evaluate('q.value'),'ref');
  await evaluate('cover.remove(); q.readOnly=true; a.disabled=true');
  await assert.rejects(action({action:'fill',label:'邮箱',value:'bad',waitMs:90}), /read-only/);
  assert.equal(await evaluate('q.value'),'ref');
  await assert.rejects(action({css:'#a',waitMs:90}), /disabled/);
  await evaluate('a.disabled=false;window.timer=setInterval(()=>a.style.transform=`translateX(${performance.now()%60}px)`,10)');
  await assert.rejects(action({css:'#a',waitMs:120}), /unstable/);
  await evaluate(`clearInterval(timer);const button = a;button.remove();setTimeout(()=>document.body.appendChild(button),60)`);
  await action({css:'#a'});
  assert.equal(await evaluate('clicks'),3);
  await evaluate(`q.readOnly=false; q.setAttribute('aria-disabled','true'); setTimeout(()=>q.removeAttribute('aria-disabled'),60)`);
  // 并行启动多个 Chrome 时定时器可能延迟。此处验证恢复后能填写，不测响应速度。
  await action({action:'fill',root:'iframe:first-of-type',role:'textbox',value:'ready',waitMs:1500});
  assert.equal(await evaluate('q.value'), 'ready');
  await evaluate(`document.body.appendChild(document.createElement('div')).attachShadow({mode:'closed'}).innerHTML='<button>closed</button>'`);
  await assert.rejects(action({role:'button',name:'closed',ensure:false}), /matched 0/);
  await evaluate(`document.body.insertAdjacentHTML('beforeend', '<main id="orders"><article>订单 5 金额 10 元 <button>详情 5</button></article><article>订单 6 金额 20 元 <button>详情 6</button></article></main>')`);
  const findIn = options => evaluate(`(${locator})(${JSON.stringify(options)}).find('button').map(el => el.textContent.trim())`);
  assert.deepEqual(await findIn({role:'button',context:'订单 5'}), ['详情 5']);
  assert.deepEqual(await findIn({context:'订单 5',root:'#orders'}), ['详情 5']);
  assert.deepEqual(await findIn({context:'订单 5',root:'article:nth-of-type(2)'}), []);
  assert.deepEqual(await findIn({query:'详情',context:'订单 6'}), ['详情 6']);
  assert.equal(await evaluate(`(${locator})({action:'text',query:'详情 5'}).run()`), '详情 5');
  assert.equal(await evaluate(`(${locator})({action:'text',context:'订单 6'}).run()`), '详情 6');

  // 虚拟列表复用同一按钮节点到不同订单：旧 @e 行身份校验拒绝误点，不自动重点击。
  await evaluate(`document.body.innerHTML = '<main id="orders">' +
    '<article data-order-id="5">订单 5 金额 10 元 <button>详情</button></article>' +
    '<article data-order-id="6">订单 6 金额 20 元 <button>详情</button></article>' +
    '<article class="ctx">订单 7 金额 30 元 <button>详情</button></article>' +
    '<article class="noctx"><textarea>secret</textarea><button>详情</button></article>' +
    '</main>'; window.totalRowClicks = 0;
    document.querySelectorAll('#orders article button').forEach(b => { b.onclick = () => { window.totalRowClicks++; }; });
    const rows = [...document.querySelectorAll('#orders article')];
    window.btn5 = rows[0].querySelector('button'); window.btn6 = rows[1].querySelector('button');
    window.btn7 = rows[2].querySelector('button'); window.btnNoCtx = rows[3].querySelector('button'); void 0`);
  const {result: controlsResult} = await call('Runtime.evaluate', {
    expression: `${controls}({offset:0,limit:10})`, serializationOptions: deep,
  });
  const [headerItem, ...controlNodes] = controlsResult.deepSerializedValue.value;
  assert.equal(controlNodes.length, 5);
  const controlHeader = JSON.parse(headerItem.value);
  const guards = controlHeader.rows.map(row => row._guard);
  assert.equal(guards[0].id, 'data-order-id=5');
  assert.match(guards[0].context, /订单 5/);
  assert.equal(guards[2].id, '');
  assert.match(guards[2].context, /订单 7/);
  assert.equal(guards[4].unknown, true);
  const guarded = (options, refName) => evaluate(
    `${locator}(${JSON.stringify({action:'click', ensure:true, waitMs:180, intervalMs:25, ...options})}, ${refName}).run()`);
  const clicks = () => evaluate('window.totalRowClicks');

  await evaluate(`const row = btn5.closest('article'); row.dataset.orderId = '6';
    row.firstChild.textContent = '订单 6 金额 20 元 '; void 0`);
  await assert.rejects(guarded({expectedRow: guards[0], refId: '@e1'}, 'btn5'),
    /stale ref @e1: row identity changed[\s\S]*重新 snapshot/);
  assert.equal(await clicks(), 0);

  await evaluate(`btn7.closest('article').firstChild.textContent = '订单 8 金额 40 元 '; void 0`);
  await assert.rejects(guarded({expectedRow: guards[2], refId: '@e3'}, 'btn7'),
    /stale ref @e3: row identity changed/);
  await assert.rejects(guarded({expectedRow: guards[4], refId: '@e4'}, 'btnNoCtx'),
    /stale ref @e4: row identity changed[\s\S]*no stable id\/context/);
  assert.equal(await clicks(), 0);

  // 行未变化时仍按原可用性/遮挡检查执行一次。
  await guarded({expectedRow: guards[1], refId: '@e2'}, 'btn6');
  assert.equal(await clicks(), 1);
  await evaluate('btn6.disabled = true');
  await assert.rejects(guarded({expectedRow: guards[1], refId: '@e2', waitMs: 90}, 'btn6'),
    /ensure timeout: disabled/);
  assert.equal(await clicks(), 1);
  await evaluate(`btn6.disabled = false;
    window.cover = document.body.appendChild(document.createElement('div'));
    cover.style = 'position:fixed;inset:0;z-index:99'; void 0`);
  await assert.rejects(guarded({expectedRow: guards[1], refId: '@e2', waitMs: 90}, 'btn6'),
    /obscured by <div>/);
  assert.equal(await clicks(), 1);
  await evaluate('cover.remove()');

  // 受控输入框在下一帧被脚本重置回旧值时，fill --ensure 应报 VALUE_REVERTED。
  await evaluate(`const controlled = document.createElement('input');
    controlled.id = 'controlled-box'; controlled.value = 'old';
    controlled.addEventListener('input', () => { setTimeout(() => { controlled.value = 'old'; }, 0); });
    document.body.appendChild(controlled); void 0`);
  await assert.rejects(
    evaluate(`${locator}(${JSON.stringify({action:'fill', css:'#controlled-box', value:'new', ensure:true, waitMs:300, intervalMs:25})}).run()`),
    /VALUE_REVERTED/
  );
  await evaluate(`const reused = btn5.closest('article'); reused.dataset.orderId = '9';
    reused.firstChild.textContent = '订单 9 金额 90 元 '; void 0`);

  // 动态替换节点后旧引用拒绝；语义 locator 重新定位到新节点并只点击一次。
  await evaluate(`window.btn6Old = btn6;
    const fresh = document.createElement('button'); fresh.textContent = '详情';
    fresh.onclick = () => { window.totalRowClicks++; };
    btn6.replaceWith(fresh); window.btn6 = fresh; void 0`);
  await assert.rejects(guarded({expectedRow: guards[1], refId: '@e2', waitMs: 120}, 'btn6Old'),
    /stale ref @e2: row identity changed[\s\S]*row context missing/);
  assert.equal(await clicks(), 1);
  await evaluate(`${locator}(${JSON.stringify({action:'click', role:'button', context:'订单 6',
    ensure:true, waitMs:300, intervalMs:25})}).run()`);
  assert.equal(await clicks(), 2);

  // 后台标签会暂停动画帧。已派发的填写必须返回核验结果，不能再次写入。
  await evaluate(`document.body.innerHTML = '<input id="background">';
    window.inputs = 0; document.querySelector('#background').oninput = () => window.inputs++`);
  await call('Target.createTarget', {url:'about:blank', background:false});
  assert.equal(await evaluate('document.hidden'), true);
  // 渲染框架可能在当前任务结束时替换按钮，后台页也必须重新确认目标。
  const clicked = await evaluate(`(async () => {
    const calls = [];
    const old = document.body.appendChild(document.createElement('button'));
    old.id = 'save'; old.textContent = '保存'; old.onclick = () => calls.push('old');
    queueMicrotask(() => {
      const current = old.cloneNode(true);
      current.onclick = () => calls.push('new');
      old.replaceWith(current);
    });
    await ${locator}({css:'#save', action:'click', ensure:true, waitMs:3500, intervalMs:25}).run();
    return calls;
  })()`);
  assert.deepEqual(clicked, ['new']);
  const result = await Promise.race([
    action({action:'fill', css:'#background', value:'保存一次', waitMs:4000}),
    new Promise(resolve => setTimeout(() => resolve('后台填写超时'), 5000).unref()),
  ]);
  assert.equal(result.success, true, JSON.stringify(result));
  assert.deepEqual(await evaluate(`[document.querySelector('#background').value, window.inputs]`), ['保存一次', 1]);
});
