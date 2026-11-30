import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { PIN } from '../bun-version.js';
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

test('keeps both stacks and the failing assertion for each affected lane', async () => {
  const repo = await mkdtemp(join(tmpdir(), 'garcon-suite-diagnostics-'));
  const cli = fileURLToPath(new URL('../suites-cli.ts', import.meta.url));
  const testDir = join(repo, 'integration-tests/tests/e2e');
  const fixture = `
import { expect, test } from 'bun:test';
const controller = process.env.GARCON_TEST_CONTROLLER;
await Bun.write(process.env.GARCON_TEST_SUITE_LAUNCH_LOG!, 'controller:' + controller + '\\n');
`;
  try {
    await mkdir(testDir, { recursive: true });
    await mkdir(join(repo, 'rust/parity'), { recursive: true });
    await mkdir(join(repo, '.github/workflows'), { recursive: true });
    await writeFile(join(repo, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(repo, 'rust/parity/trace-unstable.json'), '[]');
    await writeFile(join(repo, 'rust/parity/suite-trace-regressions.json'), '{"lanes":{}}');
    await writeFile(join(testDir, 'stop.test.ts'), fixture + "test('Stop settles', () => expect(controller).toBe('original'));");
    await writeFile(join(testDir, 'quiet.test.ts'), fixture + "test('Both pass', () => expect(true).toBe(true));");
    const args = ['--left', 'original,original,original', '--right', 'rust,rust,rust',
      '--lanes', 'local,controller-dials', '--evidence', commit, '--report', 'recovery.md', 'tests/e2e'];
    const child = Bun.spawn([process.execPath, '-e',
      `import { suitesCli } from ${JSON.stringify(cli)}; process.exitCode = await suitesCli(${JSON.stringify(args)}, ${JSON.stringify(repo)});`], {
      env: { ...process.env, GARCON_TEST_RUST_CONTROLLER_BINARY: process.execPath,
        GARCON_TEST_RUST_EXECUTOR_BINARY: process.execPath, GARCON_TEST_RUST_CLI_BINARY: process.execPath },
      stdout: 'ignore', stderr: 'pipe',
    });
    const [exit, stderr] = await Promise.all([child.exited, new Response(child.stderr).text()]);
    expect({ exit, stderr }).toEqual({ exit: 1, stderr: '' });

    const root = join(repo, 'rust/parity/evidence', commit);
    const report = await readFile(join(root, 'recovery.md'), 'utf8');
    const [heading] = report.split('\n').filter(line => line.startsWith('| Lane |'));
    const partial = heading!.split('|').indexOf(' Partial stack files ');
    const equal = heading!.split('|').indexOf(' Equal files ');
    expect(partial).toBeGreaterThan(0);
    for (const lane of ['local', 'controller-dials']) {
      const totals = report.split('\n').find(line => line.startsWith(`| ${lane} |`))!.split('|');
      expect(totals[equal]?.trim()).toBe('0');
      expect(totals[partial]?.trim()).toBe('1');
      expect(report).toContain(`STACK EVIDENCE ${lane} integration-tests/tests/e2e/quiet.test.ts: paired=controller; missing changed=worker,cli`);
      const location = `${lane} integration-tests/tests/e2e/stop.test.ts`;
      expect(report).toContain(`DIFFERS ${location} :: Stop settles: left=pass, right=fail`);
      expect(report).toContain(`ASSERTION ${location} :: Stop settles (right):`);
      expect(report).toMatch(/Expected:.*original/);
      const raw = join('raw/recovery', lane, 'tests/e2e/stop.test.ts');
      expect(report).toContain(`RAW ${location}: ${raw}`);
      expect(await readFile(join(root, raw, 'left.xml'), 'utf8')).not.toContain('<failure');
      expect(await readFile(join(root, raw, 'right.xml'), 'utf8')).toContain('<failure');
      expect(await readFile(join(root, raw, 'right.log'), 'utf8')).toMatch(/Expected:.*original/);
      expect(await Bun.file(join(root, 'raw/recovery', lane, 'tests/e2e/quiet.test.ts/left.xml')).exists()).toBe(false);
    }
  } finally {
    await rm(repo, { recursive: true, force: true });
  }
});
