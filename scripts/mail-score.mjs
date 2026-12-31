// 只采纳成功的工具输出。命令中的选项用于统计使用情况，不作为任务成功的证据。
export function evaluateMail(events, steps, closed) {
  const pending = new Map();
  const commands = [];
  let title = false, results = false, reply = false, empty = false, calls = 0;
  for (const event of events) {
    if (event.type === 'tool_execution_start' && event.toolName === 'bash') {
      calls++;
      pending.set(event.toolCallId, event.args?.command || '');
    }
    if (event.type !== 'tool_execution_end' || !pending.has(event.toolCallId)) continue;
    const command = pending.get(event.toolCallId);
    pending.delete(event.toolCallId);
    if (event.isError || event.result?.isError) continue;
    const out = (event.result?.content || []).map(part => part.text || '').join('\n');
    if (/"ok"\s*:\s*false/.test(out)) continue;
    commands.push(command);
    title ||= /^影域邮箱 - 真实办公 Shadow DOM 测试页$/m.test(out) && /\btotal\s+[\d.]+ ms/.test(out) && out.includes('[timing]');
    reply ||= out.includes('回复已发送');
    empty ||= out.includes('未找到相关邮件');
    for (const line of out.split('\n')) {
      if (!line.trim().startsWith('[') || !line.includes('subject')) continue;
      let rows;
      try { rows = JSON.parse(line); } catch { continue; } // 混有终端日志时不计分
      results ||= Array.isArray(rows) && rows.length === 2 && [
        ['商务合作与住宅代理赞助邀约', '星云科技 BD', '12-18'],
        ['年终代理渠道合作方案', '云帆网络', '12-22'],
      ].every(([subject, sender, date]) => rows.some(r => r?.subject === subject && r.sender === sender && r.date === date));
    }
  }
  const checks = { opened: steps.has('opened'), title, search: steps.has('search') && results,
    reply: steps.has('reply') && reply, empty: steps.has('empty') && empty, closed: steps.has('opened') && closed };
  const text = commands.join('\n');
  const used = { raw: /--raw/.test(text), timings: /--timings/.test(text), deep: /--deep|"deep"\s*:\s*true/.test(text),
    batch: /\bbatch\b/.test(text), wait_change: /wait_change|--wait-change/.test(text), filter: /"filter"/.test(text) };
  return { checks, used, calls, passed: Object.values(checks).every(Boolean) };
}
