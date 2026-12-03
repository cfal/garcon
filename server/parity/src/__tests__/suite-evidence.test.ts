import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { scanServerSuiteFiles } from '../../../../integration-tests/support/server-suite-inventory.js';
import fixtureOnlySuites from '../../suite-fixture-only.json';
import { PIN } from '../bun-version.js';
import { evidencePath, prepareEvidenceAttempt, writeSuiteReport } from '../suite-evidence.js';
import { originalTraceCensus } from '../suite-evidence-census.js';
import { suitesCli } from '../suites-cli.js';
import { groupTrace, writeTraces } from '../traces.js';

const commit = '0123456789abcdef0123456789abcdef01234567';

test('writes the selected inputs and outcomes under the tested commit', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'garcon-suite-evidence-'));
  try {
    const attempt = await prepareEvidenceAttempt(cwd, commit, 'chromium.md');
    await writeSuiteReport(cwd, 'DIFFERS local example: left=pass, right=fail\n', ['tests/chromium'], 'chromium.md', attempt);
    expect(await readFile(join(cwd, 'server/parity/evidence', commit, 'chromium.md'), 'utf8')).toBe(
      `# Suite parity at ${commit}\n\nSuite selectors: ["tests/chromium"].\n\nDIFFERS local example: left=pass, right=fail\n`,
    );
    expect(evidencePath(cwd, commit)).toBe(join(cwd, 'server/parity/evidence', commit, 'suite-outcomes.md'));
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});

test('rejects abbreviated revisions and output paths in an evidence run', () => {
  expect(() => evidencePath('/repo', 'HEAD')).toThrow('full lowercase Git commit SHA');
  expect(() => evidencePath('/repo', commit, '../bad.md')).toThrow('Markdown filename');
});

test('every fixture-only declaration names an existing server suite', () => {
  const directory = fileURLToPath(new URL('../../../../integration-tests/', import.meta.url));
  const suites = new Set(scanServerSuiteFiles(directory));
  expect(Object.keys(fixtureOnlySuites).filter(file => !suites.has(file))).toEqual([]);
});

test('accepts only explicitly declared fixture-only suites without launches', async () => {
  const repo = await mkdtemp(join(tmpdir(), 'garcon-suite-fixture-only-'));
  try {
    const dir = join(repo, 'integration-tests/tests/server');
    const declared = 'tests/server/codex-fixture.test.ts';
    const undeclared = 'tests/server/undeclared-fixture.test.ts';
    await mkdir(dir, { recursive: true });
    const parity = join(repo, 'server/parity');
    await mkdir(parity, { recursive: true });
    await mkdir(join(repo, '.github/workflows'), { recursive: true });
    await writeFile(join(repo, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(parity, 'trace-unstable.json'), '[]');
    await writeFile(join(parity, 'known-differences.json'), '[]');
    await writeFile(join(parity, 'search-rebuild-progress.json'), '[]');
    await writeFile(join(parity, 'suite-trace-regressions.json'), '{"lanes":{}}');
    const fixture = "import { expect, test } from 'bun:test'; test('passes', () => expect(true).toBe(true));";
    const file = (suite: string) => join(repo, 'integration-tests', suite);
    await writeFile(file(declared), fixture);
    await writeFile(file(undeclared), fixture);
    const command = ['--left', 'original,original,original', '--right', 'original,original,original', '--lanes', 'local'];
    expect(await suitesCli([...command, declared], repo)).toBe(1);
    expect(await suitesCli([...command, '--allow-fixture-only', declared], repo)).toBe(0);
    expect(await suitesCli([...command, '--allow-fixture-only', undeclared], repo)).toBe(1);
    await writeFile(file(declared), fixture + `\nawait Bun.write(process.env.GARCON_TEST_SUITE_LAUNCH_LOG!, 'controller:original\\n');`);
    expect(await suitesCli([...command, '--allow-fixture-only', declared], repo)).toBe(1);
  } finally {
    await rm(repo, { recursive: true, force: true });
  }
});

function rawPath(report: string, location: string): string {
  const prefix = `RAW ${location}: `;
  const line = report.split('\n').find(detail => detail.startsWith(prefix));
  if (!line) throw new Error(`No retained raw evidence for ${location}`);
  return line.slice(prefix.length);
}

test('keeps both stacks and the failing assertion for each affected lane', async () => {
  const repo = await mkdtemp(join(tmpdir(), 'garcon-suite-diagnostics-'));
  const cli = fileURLToPath(new URL('../suites-cli.ts', import.meta.url));
  const testDir = join(repo, 'integration-tests/tests/e2e');
  const quiet = 'integration-tests/tests/e2e/quiet.test.ts';
  const records = [{ test: 'Both pass', order: 0, stream: 'broadcasts', socket: 1,
    group: '[null,"snippets-invalidated"]', value: { type: 'snippets-invalidated' } }] as const;
  const fixture = `
import { expect, test } from 'bun:test';
const controller = process.env.GARCON_TEST_CONTROLLER;
await Bun.write(process.env.GARCON_TEST_SUITE_LAUNCH_LOG!, 'controller:' + controller + '\\n');
`;
  try {
    await mkdir(testDir, { recursive: true });
    await mkdir(join(repo, 'server/parity'), { recursive: true });
    await mkdir(join(repo, '.github/workflows'), { recursive: true });
    await writeFile(join(repo, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(repo, 'server/parity/trace-unstable.json'), '[]');
    await writeFile(join(repo, 'server/parity/known-differences.json'), '[]');
    await writeFile(join(repo, 'server/parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(repo, 'server/parity/suite-trace-regressions.json'), '{"lanes":{}}');
    await writeFile(join(testDir, 'stop.test.ts'), fixture + "test('Stop settles', () => expect(controller).toBe('original'));");
    await writeTraces(join(repo, 'server/parity/suite-traces/local'), new Map([[quiet, groupTrace([...records], true)]]));
    await writeFile(join(testDir, 'quiet.test.ts'), fixture + `
import { dirname, join } from 'node:path';
import { mkdir } from 'node:fs/promises';
test('Both pass', async () => {
  const dir = process.env.GARCON_TEST_TRACE_DIR;
  if (dir) {
    const trace = join(dir, ${JSON.stringify(quiet + '.jsonl')});
    await mkdir(dirname(trace), { recursive: true });
    await Bun.write(trace, ${JSON.stringify(JSON.stringify(records[0]) + '\n')});
  }
  expect(true).toBe(true);
});`);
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

    const root = join(repo, 'server/parity/evidence', commit);
    const report = await readFile(join(root, 'recovery.md'), 'utf8');
    expect(await originalTraceCensus(repo, commit, ['local'], [join(root, 'recovery.md')])).toEqual({
      complete: true, lines: ['TRACE CENSUS local: 1/1 strict goldens matched on original; 0 stale'],
    });
    const [heading] = report.split('\n').filter(line => line.startsWith('| Lane |'));
    const partial = heading!.split('|').indexOf(' Partial stack files ');
    const equal = heading!.split('|').indexOf(' Equal files ');
    expect(partial).toBeGreaterThan(0);
    for (const lane of ['local', 'controller-dials']) {
      const totals = report.split('\n').find(line => line.startsWith(`| ${lane} |`))!.split('|');
      expect(totals[equal]?.trim()).toBe('1');
      expect(totals[partial]?.trim()).toBe('0');
      expect(report).toContain(`STACK EVIDENCE ${lane} integration-tests/tests/e2e/quiet.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust`);
      const location = `${lane} integration-tests/tests/e2e/stop.test.ts`;
      expect(report).toContain(`DIFFERS ${location} :: Stop settles: left=pass, right=fail`);
      expect(report).toContain(`ASSERTION ${location} :: Stop settles (right):`);
      expect(report).toMatch(/Expected:.*original/);
      const raw = rawPath(report, location);
      expect(raw).toStartWith('raw/recovery/run-');
      expect(raw).toEndWith(`/${lane}/tests/e2e/stop.test.ts`);
      expect(await readFile(join(root, raw, 'left.xml'), 'utf8')).not.toContain('<failure');
      expect(await readFile(join(root, raw, 'right.xml'), 'utf8')).toContain('<failure');
      expect(await readFile(join(root, raw, 'right.log'), 'utf8')).toMatch(/Expected:.*original/);
      const passing = rawPath(report, `${lane} integration-tests/tests/e2e/quiet.test.ts`);
      for (const [side, implementation] of [['left', 'original'], ['right', 'rust']]) {
        const passingJUnit = await readFile(join(root, passing, `${side}.xml`), 'utf8');
        expect(passingJUnit).toContain('Both pass');
        expect(passingJUnit).not.toContain('<failure');
        expect(await readFile(join(root, passing, `${side}.xml.launches`), 'utf8')).toBe(`controller:${implementation}\n`);
        expect(await readFile(join(root, raw, `${side}.xml.launches`), 'utf8')).toBe(`controller:${implementation}\n`);
      }
    }
  } finally {
    await rm(repo, { recursive: true, force: true });
  }
});

test("keeps a passing suite's stray lines with its evidence and reports them per side", async () => {
  const repo = await mkdtemp(join(tmpdir(), 'garcon-suite-strays-'));
  const cli = fileURLToPath(new URL('../suites-cli.ts', import.meta.url));
  const testDir = join(repo, 'integration-tests/tests/e2e');
  const first = 'pid=4242 side=controller stack=rust executable=opencode';
  const second = 'pid=4243 side=controller stack=rust executable=sleep';
  const fixture = (setup: string) => `
import { appendFile } from 'node:fs/promises';
import { expect, test } from 'bun:test';
const controller = process.env.GARCON_TEST_CONTROLLER;
await Bun.write(process.env.GARCON_TEST_SUITE_LAUNCH_LOG!, 'controller:' + controller + '\\n');
${setup}
test('passes', () => expect(true).toBe(true));
`;
  try {
    await mkdir(testDir, { recursive: true });
    await mkdir(join(repo, 'server/parity'), { recursive: true });
    await mkdir(join(repo, '.github/workflows'), { recursive: true });
    await writeFile(join(repo, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(repo, 'server/parity/trace-unstable.json'), '[]');
    await writeFile(join(repo, 'server/parity/known-differences.json'), '[]');
    await writeFile(join(repo, 'server/parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(repo, 'server/parity/suite-trace-regressions.json'), '{"lanes":{}}');
    await writeFile(join(testDir, 'strays.test.ts'), fixture(
      `if (controller === 'rust') await appendFile(process.env.GARCON_TEST_SUITE_STRAY_LOG!, ${JSON.stringify(`${first}\n${second}\n`)});`,
    ));
    await writeFile(join(testDir, 'quiet.test.ts'), fixture(''));
    const args = ['--left', 'original,original,original', '--right', 'rust,rust,rust',
      '--lanes', 'local', '--evidence', commit, '--report', 'strays.md', 'tests/e2e'];
    const child = Bun.spawn([process.execPath, '-e',
      `import { suitesCli } from ${JSON.stringify(cli)}; process.exitCode = await suitesCli(${JSON.stringify(args)}, ${JSON.stringify(repo)});`], {
      env: { ...process.env, GARCON_TEST_RUST_CONTROLLER_BINARY: process.execPath,
        GARCON_TEST_RUST_EXECUTOR_BINARY: process.execPath, GARCON_TEST_RUST_CLI_BINARY: process.execPath },
      stdout: 'ignore', stderr: 'pipe',
    });
    const [exit, stderr] = await Promise.all([child.exited, new Response(child.stderr).text()]);
    expect({ exit, stderr }).toEqual({ exit: 0, stderr: '' });

    const root = join(repo, 'server/parity/evidence', commit);
    const report = await readFile(join(root, 'strays.md'), 'utf8');
    const location = 'local integration-tests/tests/e2e/strays.test.ts';
    expect(report.split('\n').filter(line => line.startsWith('STRAYS '))).toEqual([
      `STRAYS ${location} (right): 2: ${first}`,
    ]);
    const raw = rawPath(report, location);
    expect(await readFile(join(root, raw, 'right.xml.strays'), 'utf8')).toBe(`${first}\n${second}\n`);
    expect(await Bun.file(join(root, raw, 'left.xml.strays')).exists()).toBe(false);
    const quiet = rawPath(report, 'local integration-tests/tests/e2e/quiet.test.ts');
    for (const side of ['left', 'right']) {
      expect(await Bun.file(join(root, quiet, `${side}.xml.strays`)).exists()).toBe(false);
    }
  } finally {
    await rm(repo, { recursive: true, force: true });
  }
});

test('keeps the first failed evidence intact and appends the passing rerun as a flake', async () => {
  const repo = await mkdtemp(join(tmpdir(), 'garcon-suite-flake-'));
  const cli = fileURLToPath(new URL('../suites-cli.ts', import.meta.url));
  const file = 'tests/e2e/reconnect.test.ts';
  const title = 'renders reconnecting';
  const location = `local integration-tests/${file}`;
  const cause = 'fixture missed the intermediate state';
  const root = join(repo, 'server/parity/evidence', commit);
  try {
    await mkdir(join(repo, 'integration-tests/tests/e2e'), { recursive: true });
    await mkdir(join(repo, 'server/parity'), { recursive: true });
    await mkdir(join(repo, '.github/workflows'), { recursive: true });
    await writeFile(join(repo, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(repo, 'server/parity/trace-unstable.json'), '[]');
    await writeFile(join(repo, 'server/parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(repo, 'server/parity/suite-trace-regressions.json'), '{"lanes":{}}');
    await writeFile(join(repo, 'integration-tests', file), `
import { expect, test } from 'bun:test';
const controller = process.env.GARCON_TEST_CONTROLLER;
await Bun.write(process.env.GARCON_TEST_SUITE_LAUNCH_LOG!, 'controller:' + controller + '\\n');
test(${JSON.stringify(title)}, () => expect(controller === 'original' || process.env.EVIDENCE_RERUN === '1').toBe(true));`);
    const run = async (passing: boolean, extra: string[] = []) => {
      const args = ['--left', 'original,original,original', '--right', 'rust,rust,rust',
        '--lanes', 'local', '--evidence', commit, '--report', 'reconnect.md', ...extra, file];
      const child = Bun.spawn([process.execPath, '-e',
        `import { suitesCli } from ${JSON.stringify(cli)}; process.exitCode = await suitesCli(${JSON.stringify(args)}, ${JSON.stringify(repo)});`], {
        env: { ...process.env, EVIDENCE_RERUN: passing ? '1' : '0', GARCON_TEST_RUST_CONTROLLER_BINARY: process.execPath,
          GARCON_TEST_RUST_EXECUTOR_BINARY: process.execPath, GARCON_TEST_RUST_CLI_BINARY: process.execPath },
        stdout: 'ignore', stderr: 'pipe',
      });
      const [exit, stderr] = await Promise.all([child.exited, new Response(child.stderr).text()]);
      return { exit, stderr };
    };

    expect(await run(false)).toEqual({ exit: 1, stderr: '' });
    const firstPath = join(root, 'reconnect.md');
    const first = await readFile(firstPath, 'utf8');
    expect(first).toContain(`DIFFERS ${location} :: ${title}: left=pass, right=fail`);
    const firstRaw = join(root, rawPath(first, location));
    const files = ['left.xml', 'right.xml', 'left.xml.launches', 'right.xml.launches', 'right.log'];
    const bytes = await Promise.all(files.map(file => readFile(join(firstRaw, file))));

    expect(await run(true)).toMatchObject({ exit: 2, stderr: expect.stringContaining('Evidence already exists') });
    expect(await run(true, ['--rerun-test', title, '--rerun-cause', cause])).toEqual({ exit: 0, stderr: '' });
    expect(await readFile(firstPath, 'utf8')).toBe(first);
    expect(await Promise.all(files.map(file => readFile(join(firstRaw, file))))).toEqual(bytes);

    const reruns = await readdir(join(root, 'reruns'));
    expect(reruns).toHaveLength(1);
    const attempt = join('reruns', reruns[0]!);
    const index = await readFile(join(root, 'flakes.md'), 'utf8');
    expect(index).toContain('## Reruns');
    expect(index).toContain(`${title} at \`${commit}\`. Cause: ${cause}.`);
    expect(index).toContain(`[rerun](${attempt}/reconnect.md)`);
    const retry = await readFile(join(root, attempt, 'reconnect.md'), 'utf8');
    expect(retry).not.toContain(`DIFFERS ${location}`);
    for (const side of ['left', 'right']) {
      expect(await readFile(join(root, attempt, rawPath(retry, location), `${side}.xml`), 'utf8')).not.toContain('<failure');
    }
  } finally {
    await rm(repo, { recursive: true, force: true });
  }
});
