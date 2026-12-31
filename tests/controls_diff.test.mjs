// 直接驱动 Chrome CDP 验证控件增量缓存；不需要扩展或 daemon。
import test from 'node:test';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {existsSync, mkdtempSync, readFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {once} from 'node:events';

const chrome = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const controlsSrc = readFileSync(new URL('../assets/controls.js', import.meta.url), 'utf8');
const incrementalSrc = readFileSync(new URL('../assets/controls_incremental.js', import.meta.url), 'utf8');
const worldName = 'agent-browser-cli-controls-incremental';
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

const basePage = `<!doctype html>
<style>#s{height:90px;overflow:auto}.row{height:30px}</style>
<button id="b">保存</button>
<input id="cb" type="checkbox" aria-label="勾选">
<select id="sel"><option>甲</option><option>乙</option></select>
<input id="btn" type="button" value="旧">
<input id="q" aria-label="关键词">
<span id="lab">标签文字</span><button aria-labelledby="lab"></button>
<div id="host"></div>
<div id="s">
  <div class="row"><button>行1</button></div>
  <div class="row"><button>行2</button></div>
  <div class="row"><button>行3</button></div>
  <div class="row"><button>行4</button></div>
  <div class="row"><button>行5</button></div>
  <div class="row"><button>行6</button></div>
</div>
<div style="height:1200px"></div>`;

test('controls incremental collection skips unchanged transfer and invalidates safely',
  {skip: !existsSync(chrome), timeout: 45000}, async t => {
  const profile = mkdtempSync(join(tmpdir(), 'controls-diff-test-'));
  const proc = spawn(chrome, ['--headless', '--no-first-run', '--disable-background-networking',
    '--remote-debugging-pipe', `--user-data-dir=${profile}`, 'about:blank'],
    {stdio:['ignore', 'ignore', 'ignore', 'pipe', 'pipe']});
  t.after(async () => {
    if (proc.exitCode == null && proc.signalCode == null) {
      const ended = once(proc, 'exit');
      proc.kill();
      await ended;
    }
    rmSync(profile, {recursive:true, force:true, maxRetries:3});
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
  const evaluate = async (expression, contextId) => {
    const params = {expression, returnByValue: true, awaitPromise: true};
    if (contextId !== undefined) params.contextId = contextId;
    const reply = await call('Runtime.evaluate', params);
    if (reply.exceptionDetails) {
      throw Error(reply.exceptionDetails.exception?.description || reply.exceptionDetails.text);
    }
    return reply.result.value;
  };
  const navigate = async html => {
    await call('Page.navigate', {url: 'data:text/html;charset=utf-8,' + encodeURIComponent(html)});
    const deadline = Date.now() + 5000;
    while (Date.now() < deadline) {
      try {
        // 导航提交前旧文档也可能是 complete。等新文档完成首轮布局，避免迟到的 resize 使基线失效。
        if (await evaluate(`location.protocol === 'data:' && document.readyState === 'complete' &&
          document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))))`)) return;
      } catch (error) {
        if (!/context|navigat/i.test(error.message)) throw error;
      }
      await sleep(20);
    }
    throw Error('测试页面未就绪');
  };
  const isolatedWorld = async () => {
    const tree = await call('Page.getFrameTree');
    return call('Page.createIsolatedWorld', {frameId: tree.frameTree.frame.id, worldName});
  };
  const collect = opts => `(${incrementalSrc})((${controlsSrc}), ${JSON.stringify(opts)})`;
  const run = async opts => {
    const world = await isolatedWorld();
    const expression = collect(opts);
    const reply = await call('Runtime.evaluate', {
      contextId: world.executionContextId,
      expression,
      serializationOptions: {serialization: 'deep', additionalParameters: {maxNodeDepth: 0}},
    });
    if (reply.exceptionDetails) {
      throw Error(reply.exceptionDetails.exception?.description || reply.exceptionDetails.text);
    }
    const items = reply.result.deepSerializedValue.value;
    return {items, header: JSON.parse(items[0].value), nodes: items.slice(1)};
  };
  const fullBase = {viewport: false, offset: 0, limit: 100, incremental: true};

  await navigate(basePage);
  const first = await run(fullBase);
  assert.equal(first.header.cached, undefined);
  assert.equal(first.header.total, 12);
  assert.equal(first.header.rows.length, 12);
  assert.equal(first.nodes.length, 12);
  for (const node of first.nodes) assert.ok(node.value.backendNodeId > 0);
  // 隔离世界返回的节点仍是真实 DOM 节点，backendNodeId 可用于解析引用。
  const resolved = await call('DOM.resolveNode', {
    backendNodeId: first.nodes[0].value.backendNodeId,
  });
  const resolvedId = await call('Runtime.callFunctionOn', {
    objectId: resolved.object.objectId,
    functionDeclaration: 'function(){ return this.id; }',
    returnByValue: true,
  });
  assert.equal(resolvedId.result.value, 'b');
  const firstButtonBackend = first.nodes[0].value.backendNodeId;

  const hit = await run(fullBase);
  assert.equal(hit.items.length, 1);
  assert.equal(hit.header.cached, true);
  assert.deepEqual(hit.header.rows, []);
  assert.equal(hit.header.total, 12);
  assert.equal(hit.header.returned, 12);

  // DOM 文本变化后失效，重新采集时未改动节点的 backendNodeId 仍稳定。
  await evaluate("document.querySelector('#b').textContent = '更新'");
  const mutated = await run(fullBase);
  assert.equal(mutated.header.cached, undefined);
  assert.equal(mutated.header.rows[0].name, '更新');
  assert.equal(mutated.nodes[0].value.backendNodeId, firstButtonBackend);
  assert.equal((await run(fullBase)).header.cached, true);

  // 属性未变、脚本直接赋值的表单状态也必须触发完整采集。
  await evaluate("document.querySelector('#cb').checked = true");
  const checkbox = await run(fullBase);
  assert.equal(checkbox.header.cached, undefined);
  assert.equal(checkbox.header.rows.find(row => row.role === 'checkbox').checked, true);
  assert.equal((await run(fullBase)).header.cached, true);

  await evaluate("document.querySelector('#sel').selectedIndex = 1");
  const select = await run(fullBase);
  assert.equal(select.header.cached, undefined);
  assert.equal(select.header.rows.find(row => row.role === 'combobox').name, '乙');
  assert.equal((await run(fullBase)).header.cached, true);

  await evaluate("document.querySelector('#btn').value = '新'");
  const buttonValue = await run(fullBase);
  assert.equal(buttonValue.header.cached, undefined);
  assert.ok(buttonValue.header.rows.some(row => row.name === '新'));
  assert.equal((await run(fullBase)).header.cached, true);

  await evaluate("document.querySelector('#q').value = 'secret-value'");
  const textValue = await run(fullBase);
  assert.equal(textValue.header.cached, undefined);
  assert.ok(!JSON.stringify(textValue.header).includes('secret-value'));
  assert.equal((await run(fullBase)).header.cached, true);

  // aria-labelledby 引用的文本变化会改变名称。
  await evaluate("document.querySelector('#lab').textContent = '新标签'");
  const labelRef = await run(fullBase);
  assert.equal(labelRef.header.cached, undefined);
  assert.ok(labelRef.header.rows.some(row => row.name === '新标签'));
  assert.equal((await run(fullBase)).header.cached, true);

  // CSSOM 修改样式规则没有 DOM 变更，也必须被样式指纹发现。
  await evaluate("document.styleSheets[0].insertRule('#b{display:none}', document.styleSheets[0].cssRules.length)");
  const cssom = await run(fullBase);
  assert.equal(cssom.header.cached, undefined);
  assert.ok(!cssom.header.rows.some(row => row.name === '更新'));
  assert.equal((await run(fullBase)).header.cached, true);

  // 内联样式修改走 MutationObserver。
  await evaluate("document.querySelector('#b').style.display = 'none'");
  const inlineStyle = await run(fullBase);
  assert.equal(inlineStyle.header.cached, undefined);
  assert.ok(!inlineStyle.header.rows.some(row => row.name === '更新'));
  await evaluate("document.querySelector('#b').style.display = ''");
  assert.equal((await run(fullBase)).header.cached, undefined);

  // 构造样式表的 replaceSync 同样不产生 DOM 变更。
  await evaluate(`window.cssSheet = new CSSStyleSheet();
    cssSheet.replaceSync('#sel{visibility:hidden}');
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, cssSheet]`);
  const adopted = await run(fullBase);
  assert.equal(adopted.header.cached, undefined);
  assert.ok(!adopted.header.rows.some(row => row.role === 'combobox'));
  assert.equal((await run(fullBase)).header.cached, true);
  await evaluate("cssSheet.replaceSync('#sel{visibility:visible}')");
  const adoptedAgain = await run(fullBase);
  assert.equal(adoptedAgain.header.cached, undefined);
  assert.ok(adoptedAgain.header.rows.some(row => row.role === 'combobox'));

  // 视口模式：同一任务内程序化滚动也必须立即失效，不能等 scroll 事件。
  const viewport = {viewport: true, offset: 0, limit: 100, incremental: true};
  await run(viewport);
  assert.equal((await run(viewport)).header.cached, true);
  const {executionContextId} = await isolatedWorld();
  for (const scroll of ["document.querySelector('#s').scrollTop = 90", 'window.scrollTo(0, 500)', 'window.scrollTo(0, 0)']) {
    // 两次采集放在同一个浏览器任务内，避免延迟派发的 scroll 事件插入两次 CDP 调用之间。
    const [first, second] = await evaluate(`(() => {
      const read = () => ${collect(viewport)}[0];
      ${scroll};
      return [read(), read()];
    })()`, executionContextId);
    assert.equal(JSON.parse(first).cached, undefined, `${scroll} 后应立即失效`);
    assert.equal(JSON.parse(second).cached, true, `${scroll} 后同一任务内应复用缓存`);

    // 滚动事件可能再次使缓存失效。等浏览器处理后建立基线，再验证跨调用复用。
    await evaluate('new Promise(resolve => requestAnimationFrame(resolve))', executionContextId);
    await run(viewport);
    assert.equal((await run(viewport)).header.cached, true, `${scroll} 稳定后应复用缓存`);
  }

  // 并发请求不同分页参数时不互相污染；缓存命中仍保留各自的 total/returned。
  const pageConcurrent = '<button>一</button><button>二</button><button>三</button>';
  await navigate(pageConcurrent);
  const [p0, p1] = await Promise.all([
    run({viewport: false, offset: 0, limit: 1, incremental: true}),
    run({viewport: false, offset: 1, limit: 1, incremental: true}),
  ]);
  assert.equal(p0.header.total, 3);
  assert.equal(p1.header.total, 3);
  const hit0 = await run({viewport: false, offset: 0, limit: 1, incremental: true});
  const hit1 = await run({viewport: false, offset: 1, limit: 1, incremental: true});
  assert.equal(hit0.header.cached, true);
  assert.equal(hit0.header.returned, 1);
  assert.equal(hit1.header.cached, true);
  assert.equal(hit1.header.returned, 1);
  // 分页命中不返回 rows/nodes，daemon 才能复用原基线里的真实引用。
  assert.equal(hit0.items.length, 1);

  // 运行中的 Web Animations 无法证明稳定，不建立缓存。
  await navigate('<button id="a">动画</button>');
  await evaluate("window.anim = a.animate([{opacity:1},{opacity:0}],{duration:10000})");
  const anim1 = await run({viewport: false, offset: 0, limit: 10, incremental: true});
  const anim2 = await run({viewport: false, offset: 0, limit: 10, incremental: true});
  assert.equal(anim1.header.cached, undefined);
  assert.equal(anim2.header.cached, undefined);
  await evaluate("anim.cancel()");
  await sleep(30);
  await run({viewport: false, offset: 0, limit: 10, incremental: true});
  assert.equal((await run({viewport: false, offset: 0, limit: 10, incremental: true})).header.cached, true);

  // 给已有元素 attachShadow 不会产生 MutationRecord，但会影响宿主布局；必须回退。
  await navigate('<button>前</button><div id="host"></div>');
  const noShadow = {viewport: false, offset: 0, limit: 10, incremental: true};
  assert.equal((await run(noShadow)).header.cached, undefined);
  assert.equal((await run(noShadow)).header.cached, true);
  await evaluate("host.attachShadow({mode:'open'}).innerHTML = '<style>:host{display:block;height:20px}</style>'");
  assert.equal((await run(noShadow)).header.cached, undefined);
  assert.equal((await run(noShadow)).header.cached, undefined);

  // 含跨文档 iframe 的页面不走增量缓存，保证跨文档语义与完整采集一致。
  await navigate('<iframe srcdoc="<button>内层</button>"></iframe><button>主文档</button>');
  const frame1 = await run(noShadow);
  const frame2 = await run(noShadow);
  assert.equal(frame1.header.total, 1);
  assert.equal(frame1.header.rows[0].name, '主文档');
  assert.equal(frame2.header.cached, undefined);

  // 导航到新文档后隔离世界重建，旧基线不会跨文档命中。
  await navigate('<button>新页面</button>');
  const navigated = await run(noShadow);
  assert.equal(navigated.header.cached, undefined);
  assert.equal(navigated.header.total, 1);
  assert.equal(navigated.header.rows[0].name, '新页面');
  assert.equal(navigated.header.url.startsWith('data:text/html'), true);
});
