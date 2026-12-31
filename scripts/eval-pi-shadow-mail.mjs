import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { dirname, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { cliJson, closeTab } from '../tests/e2e_helpers.mjs';
import { evaluateMail } from './mail-score.mjs';
const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, '..');
const releaseDir = resolve(repoRoot, 'target/release');
const skillPath = resolve(repoRoot, 'skills/agent-browser-cli/SKILL.md');
const fixtureHtml = readFileSync(resolve(repoRoot, 'tests/fixtures/shadow-mail.html'), 'utf8');

const model = process.env.PI_EVAL_MODEL || 'magpie/365-4090/qwen4-35b-a3b:xhigh';

const timeout = Number(process.env.PI_EVAL_TIMEOUT_MS ?? 300000);
if (!Number.isSafeInteger(timeout) || timeout <= 0 || timeout > 2147483647) throw new Error('PI_EVAL_TIMEOUT_MS 无效');
if (!cliJson(['status']).connection?.extension_connected) throw new Error('请先连接 Chrome 扩展');
const steps = new Set();
const html = fixtureHtml.replace('<head>', `<head><script>
  window.reportMailStep = name => navigator.sendBeacon('/progress/' + name);
</script>`);
const server = createServer((req, res) => {
  const event = /^\/progress\/(opened|search|reply|empty)$/.exec(req.url);
  if (req.method === 'POST' && event && req.headers.origin === new URL(url).origin) {
    steps.add(event[1]);
    return res.writeHead(204).end();
  }
  if (req.url !== '/shadow-mail.html') return res.writeHead(404).end();
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
  res.end(html);
});
await new Promise(r => server.listen(0, '127.0.0.1', r));
const { port } = server.address();
const url = `http://127.0.0.1:${port}/shadow-mail.html`;

const prompt = `请使用本地命令 agent-browser-cli（已在 PATH 中指向最新 release 构建）完成以下真实办公场景测试，目标页面是 ${url}（嵌套开放 Shadow DOM 邮箱页）：
1. 用 --background 打开该页面，等待邮件列表渲染就绪。
2. 用 exec --fast --raw --timings 获取页面标题（不要带 JSON 引号），记录一次 [timing] 数据。
3. 尽量合并为一条 batch --compact 命令：在搜索框输入“合作”，触发搜索并等待列表变化（wait_change），再提取并过滤出主题含“赞助/合作/sponsor”且不含“退订”的邮件（返回 subject、sender、date）。
4. 点开第一封匹配的商业合作邮件，在回复框填入“收到，欢迎进一步沟通”，点击发送回复，并确认状态显示“回复已发送”。
5. 搜索不存在的关键词“XYZ999”，确认能看到空结果提示“未找到相关邮件”。
6. 关闭你新打开的测试标签页，最后用简洁中文汇报每步结果和 [timing] 数值。
仅操作本次测试 URL，不要读取其他标签页。用 bash 返回标题和计时原文、单行 JSON 结果数组、回复状态及空结果提示，便于自动核对。`;

const env = {
  ...process.env,
  PATH: `${releaseDir}:${process.env.PATH || ''}`,
};

const started = performance.now();
const events = [];
let timedOut = false;
let timer, force;
function testTabs() {
  const tabs = cliJson(['tabs']).result?.metadata?.tabs;
  if (!Array.isArray(tabs)) throw new Error('无法核对评测标签页');
  return tabs.filter(t => t.url?.split(/[?#]/)[0] === url);
}

try {
  console.log(`启动 pi 实测: model=${model}, fixture=${url}`);
  const grouped = process.platform !== 'win32';
  const child = spawn('pi', [
    '--no-session', '--tools', 'bash', '--model', model, '--append-system-prompt', skillPath,
    '--mode', 'json', '-p', prompt,
  ], { env, cwd: repoRoot, detached: grouped, stdio: ['ignore', 'pipe', 'inherit'] });
  const stop = signal => {
    if (!child.pid) return;
    try {
      if (grouped) process.kill(-child.pid, signal);
      else child.kill(signal);
    } catch (err) {
      if (err.code !== 'ESRCH') throw err;
    }
  };
  timer = setTimeout(() => {
    timedOut = true;
    stop('SIGTERM');
    force = setTimeout(() => stop('SIGKILL'), 2000);
  }, timeout);
  const lines = createInterface({ input: child.stdout });
  lines.on('line', line => {
    if (!line.startsWith('{')) return;
    try {
      const event = JSON.parse(line);
      if (event.type === 'tool_execution_start' || event.type === 'tool_execution_end') events.push(event);
      if (event.type === 'message_end' && event.message?.role === 'assistant') {
        for (const part of event.message.content || []) if (part.type === 'text') console.log(part.text);
      }
    } catch { console.warn('忽略无法解析的 pi 事件'); }
  });
  const [code] = await once(child, 'close');
  clearTimeout(timer);
  if (timedOut) stop('SIGKILL');
  const score = evaluateMail(events, steps, testTabs().length === 0);
  console.log(JSON.stringify({ code, timedOut, seconds: (performance.now() - started) / 1000, ...score }, null, 2));
  process.exitCode = timedOut ? 124 : code || (code === 0 && score.passed ? 0 : 1);
} finally {
  clearTimeout(timer);
  clearTimeout(force);
  try {
    // 评分之后才清理，不能把脚本代为关页算成模型成功。
    for (const tab of testTabs()) closeTab(tab.session_key);
  } finally {
    server.closeAllConnections();
    await new Promise(resolveClose => server.close(resolveClose));
  }
}
