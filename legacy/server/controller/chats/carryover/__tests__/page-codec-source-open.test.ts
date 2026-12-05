import { expect, it } from 'bun:test';
import path from 'node:path';

it('waits for a pending source open before settling a cancelled carryover decode', async () => {
  const fixture = path.join(import.meta.dir, 'fixtures', 'carryover-codec-cancel-source-open.ts');
  const child = Bun.spawn([process.execPath, fixture], { stderr: 'pipe', timeout: 10_000 });
  const [status, stderr] = await Promise.all([child.exited, new Response(child.stderr).text()]);
  expect(stderr).toBe('');
  expect(status).toBe(0);
}, 15_000);
