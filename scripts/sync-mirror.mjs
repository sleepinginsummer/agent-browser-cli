import { appendFileSync, readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';

const registry = 'https://registry.npmmirror.com';

// 每个包独立回源、独立重试。已确认的包不再请求，慢包不会阻塞其他包。
export async function syncMirror(pkg, { request = fetch, sleep = delay, log = console.log, checkOnly = false } = {}) {
  const names = [pkg.name, ...Object.keys(pkg.optionalDependencies)];
  const results = await Promise.all(names.map(async name => {
    const encoded = name.replace('/', '%2F');
    const label = `${name}@${pkg.version}`;
    if (!checkOnly) {
      for (let attempt = 1; attempt <= 3; attempt++) {
        try {
          const response = await request(`${registry}/-/package/${encoded}/syncs`, {
            method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: '{}',
            signal: AbortSignal.timeout(10000),
          });
          await response.body?.cancel();
          if (!response.ok) throw new Error(`HTTP ${response.status}`);
          log(`${label} 已请求同步`);
          break;
        } catch (error) {
          log(`${attempt === 3 ? '::warning::' : ''}${label} 第 ${attempt} 次请求同步失败：${error.message}`);
          if (attempt < 3) await sleep(5000);
        }
      }
    }

    // 直接查镜像元数据，不使用 runner 上 npm 的本地缓存。核对指定版本，兼容 beta 标签。
    let reason;
    for (let attempt = 1; attempt <= 10; attempt++) {
      try {
        const response = await request(`${registry}/${encoded}`, {
          headers: { 'Cache-Control': 'no-cache' }, signal: AbortSignal.timeout(10000),
        });
        if (!response.ok) {
          await response.body?.cancel();
          throw new Error(`HTTP ${response.status}`);
        }
        const metadata = await response.json();
        if (metadata.versions?.[pkg.version]?.version === pkg.version) {
          log(`${label} 镜像已同步`);
          return { name, synced: true };
        }
        reason = '版本尚未出现';
      } catch (error) {
        reason = `查询失败：${error.message}`;
      }
      log(`${label} 第 ${attempt} 次检查：${reason}`);
      if (attempt < 10) await sleep(30000);
    }
    log(`::warning::${label} 镜像未确认，${reason}`);
    return { name, synced: false, reason };
  }));
  return results;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const pkg = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
  const checkOnly = process.argv.includes('--check');
  const results = await syncMirror(pkg, { checkOnly });
  if (checkOnly && results.some(r => !r.synced)) process.exitCode = 1;
  // npm 已发布，镜像延迟只告警。按清单顺序统一写入，避免并发写摘要。
  if (process.env.GITHUB_STEP_SUMMARY) {
    const rows = results.map(r => `| ${r.name} | ${r.synced ? '已同步' : r.reason} |`);
    appendFileSync(process.env.GITHUB_STEP_SUMMARY, ['| 包 | 结果 |', '|---|---|', ...rows, ''].join('\n'));
  }
}
