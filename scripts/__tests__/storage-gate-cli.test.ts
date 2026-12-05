import { expect, test } from 'bun:test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

test.each([
  ['storage-serving-gate', ['--unknown', 'unused.json'], 'unknown or misplaced option --unknown'],
  ['storage-serving-gate', ['invalid.json', 'null.json'], 'invalid JSON in invalid.json'],
  ['storage-serving-gate', ['missing.json', 'null.json'], 'cannot read missing.json'],
  ['storage-serving-gate', ['null.json', 'null.json'], 'storage report: missing object'],
  ['runtime-gate-evidence', ['invalid.json'], 'invalid JSON in invalid.json'],
  ['runtime-gate-evidence', ['null.json'], 'milestone index: missing object'],
  ['runtime-gate-evidence', ['missing.json'], 'cannot read missing.json'],
  ['storage-checkpoint-trace', ['invalid.json'], 'invalid JSON in invalid.json'],
  ['storage-checkpoint-trace', ['null.json'], 'diagnostic report: missing object'],
] as const)('%s rejects %j without a stack trace', async (command, args, message) => {
  const cwd = mkdtempSync(join(tmpdir(), 'storage-gate-cli-'));
  try {
    await Bun.write(join(cwd, 'invalid.json'), '{');
    await Bun.write(join(cwd, 'null.json'), 'null');
    const script = fileURLToPath(new URL(`../${command}.ts`, import.meta.url));
    const result = Bun.spawnSync([process.execPath, script, ...args], {
      cwd, env: { ...process.env, GITHUB_REPOSITORY: 'example/storage' },
    });
    expect(result.exitCode).toBe(1);
    expect(result.stdout.toString()).toBe('');
    const stderr = result.stderr.toString().trim();
    expect(stderr).toContain(message);
    expect(stderr.split('\n')).toHaveLength(1);
  } finally {
    rmSync(cwd, { force: true, recursive: true });
  }
});
