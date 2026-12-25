import { afterEach, describe, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { findUnusedTranslationKeys } from '../../web/scripts/check-unused-messages.ts';

const scriptPath = resolve(
  import.meta.dir,
  '../../web/scripts/check-unused-messages.ts',
);
const temps: string[] = [];

function makeFixture(): string {
  const dir = mkdtempSync(join(tmpdir(), 'garcon-unused-messages-'));
  temps.push(dir);
  mkdirSync(join(dir, 'src', '__tests__'), { recursive: true });
  mkdirSync(join(dir, 'messages'), { recursive: true });
  return dir;
}

afterEach(() => {
  for (const dir of temps.splice(0))
    rmSync(dir, { recursive: true, force: true });
});

describe('unused translation key check', () => {
  test('counts only keys named by non-test source files outside skipped directories', () => {
    const dir = makeFixture();
    writeFileSync(
      join(dir, 'src', 'app.ts'),
      'm.app_used();\nm.shared_used();\n',
    );
    writeFileSync(
      join(dir, 'src', 'view.svelte'),
      '<script>import { m } from "m";</script><p>{m.svelte_used()}</p>',
    );
    writeFileSync(join(dir, 'src', 'app.test.ts'), 'm.only_test_used();\n');
    writeFileSync(
      join(dir, 'src', '__tests__', 'helper.ts'),
      'm.helper_only_used();\n',
    );
    mkdirSync(join(dir, 'src', 'paraglide'), { recursive: true });
    writeFileSync(
      join(dir, 'src', 'paraglide', 'gen.ts'),
      'm.generated_only_used();\n',
    );
    writeFileSync(
      join(dir, 'messages', 'en.json'),
      JSON.stringify({
        $schema: 'https://example.invalid/schema.json',
        app_used: 'A',
        svelte_used: 'B',
        shared_used: 'C',
        unused_key: 'D',
        only_test_used: 'E',
        helper_only_used: 'F',
        generated_only_used: 'G',
      }),
    );
    expect(findUnusedTranslationKeys(dir)).toEqual([
      'unused_key',
      'only_test_used',
      'helper_only_used',
      'generated_only_used',
    ]);
  });

  test('CLI exits 1 and prints unused keys, then exits 0 once removed', () => {
    const dir = makeFixture();
    writeFileSync(join(dir, 'src', 'main.ts'), 'm.kept_message();\n');
    writeFileSync(
      join(dir, 'messages', 'en.json'),
      JSON.stringify({ kept_message: 'Keep', stale_message_key: 'Stale' }),
    );
    const failing = Bun.spawnSync([process.execPath, scriptPath, dir]);
    expect(failing.exitCode).toBe(1);
    expect(failing.stdout.toString()).toContain('stale_message_key');
    expect(failing.stdout.toString()).not.toContain('kept_message\n');

    writeFileSync(
      join(dir, 'messages', 'en.json'),
      JSON.stringify({ kept_message: 'Keep' }),
    );
    const clean = Bun.spawnSync([process.execPath, scriptPath, dir]);
    expect(clean.exitCode).toBe(0);
  });
});
