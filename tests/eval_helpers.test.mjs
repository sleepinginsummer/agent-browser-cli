import test from 'node:test';
import assert from 'node:assert/strict';
import { ready } from './e2e_helpers.mjs';
import { evaluateMail } from '../scripts/mail-score.mjs';

test('页面就绪必须收到 true，连接中的状态可重试，错误和超时不得放行', async () => {
  const states = [{ ok: false, error: '未连接' }, false, true];
  await ready('test', 'true', () => states.shift());
  assert.equal(states.length, 0);
  await assert.rejects(ready('test', 'true', () => ({ ok: false, error: 'invalid' })), /探测失败/);
  await assert.rejects(ready('test', 'true', () => false, 1), /未在/);
});

test('评测要求工具返回正确邮件、页面确认回复且测试标签已关闭', () => {
  const steps = new Set(['opened', 'search', 'reply', 'empty']);
  const rows = [
    { subject: '商务合作与住宅代理赞助邀约', sender: '星云科技 BD', date: '12-18' },
    { subject: '年终代理渠道合作方案', sender: '云帆网络', date: '12-22' },
  ];
  const score = (data, closed = true, isError = false) => evaluateMail([
    { type: 'tool_execution_start', toolName: 'bash', toolCallId: '1', args: { command: 'batch --compact' } },
    { type: 'tool_execution_end', toolCallId: '1', isError, result: { content: [{ type: 'text', text: [
      '影域邮箱 - 真实办公 Shadow DOM 测试页', '[timing]', 'total 3.5 ms', JSON.stringify(data), '回复已发送', '未找到相关邮件',
    ].join('\n') }] } },
  ], steps, closed);
  assert.ok(score(rows).passed);
  assert.equal(score(rows, false).passed, false);
  assert.equal(score(rows, true, true).passed, false);
  assert.equal(score([rows[0], rows[0]]).passed, false);
  steps.delete('reply');
  assert.equal(score(rows).passed, false);
});
