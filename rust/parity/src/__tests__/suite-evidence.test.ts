import { expect, test } from 'bun:test';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { evidencePath, writeSuiteReport } from '../suite-evidence.js';

const commit = '0123456789abcdef0123456789abcdef01234567';

test('writes the selected inputs and outcomes under the tested commit', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'garcon-suite-evidence-'));
  try {
    await writeSuiteReport(cwd, 'DIFFERS local example: left=pass, right=fail\n', ['tests/chromium'], 'chromium.md', commit);
    expect(await readFile(join(cwd, 'rust/parity/evidence', commit, 'chromium.md'), 'utf8')).toBe(
      `# Suite parity at ${commit}\n\nSuite selectors: ["tests/chromium"].\n\nDIFFERS local example: left=pass, right=fail\n`,
    );
    expect(evidencePath(cwd, commit)).toBe(join(cwd, 'rust/parity/evidence', commit, 'suite-outcomes.md'));
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});

test('rejects abbreviated revisions and output paths in an evidence run', () => {
  expect(() => evidencePath('/repo', 'HEAD')).toThrow('full lowercase Git commit SHA');
  expect(() => evidencePath('/repo', commit, '../bad.md')).toThrow('Markdown filename');
});
