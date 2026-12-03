import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { checkoutLayout, liveLayoutSites, repositoryInputExists, rustPathSites, tsPathSites } from '../repository-layout-checks.ts';

const root = resolve(import.meta.dir, '../..');
const nested = checkoutLayout(['server/Cargo.toml']);
const returned = checkoutLayout(['Cargo.toml']);

function trackedFiles(): string[] {
  const result = Bun.spawnSync(['git', 'ls-files', '-z'], { cwd: root });
  if (result.exitCode !== 0) throw new Error(result.stderr.toString());
  return result.stdout.toString().split('\0').filter(Boolean);
}

function operationalFile(file: string, layout: ReturnType<typeof checkoutLayout>): boolean {
  if (file.endsWith('.md')) return /^(?:docs\/|[^/]+$)/.test(file);
  if (/^\.github\/workflows\/.*\.ya?ml$/.test(file)) return true;
  if (['Dockerfile', '.gitignore', '.dockerignore', '.gitattributes', 'eslint.config.js'].includes(file)) return true;
  if (/(?:^|\/)(?:package|tsconfig[^/]*|manifest)\.json$/.test(file) || file === 'bun.lock') return true;
  // The history gates deliberately contain the retired identities.
  if (/^scripts\/(?:layout-paths|protocol-review-gate|test-debt-gate|repository-layout-checks)\.ts$/.test(file)) return false;
  if (/^scripts\/[^/]+\.[jt]s$/.test(file) || /^integration-tests\/support\/[^/]+\.ts$/.test(file)) return true;
  return file.startsWith((layout.workspace === '.' ? '' : layout.workspace + '/') + 'parity/')
    && !file.includes('/__tests__/') && /\.(?:ts|sh)$/.test(file);
}

test('the index and live repository references stay on the active layout', () => {
  const files = trackedFiles();
  const layout = checkoutLayout(files);
  const violations = files.filter(layout.retired).map(file => file + ': tracked at a retired path');
  for (const file of files.filter(file => operationalFile(file, layout))) {
    for (const { path, line } of liveLayoutSites(file, readFileSync(join(root, file), 'utf8'))) {
      if (layout.retired(path)) violations.push(file + ':' + line + ': retired reference to ' + path);
    }
  }
  expect(violations.join('\n')).toBe('');
});

test('crate oracle, fixture and manifest directory operands resolve from their real anchors', () => {
  const files = trackedFiles();
  const layout = checkoutLayout(files);
  const inputExists = repositoryInputExists(root, files, layout);
  const violations: string[] = [];
  let tsSites = 0;
  let rustSites = 0;
  for (const file of files.filter(file => file.startsWith(layout.crateRoot + '/'))) {
    const crate = file.split('/').slice(0, layout.crateRoot.split('/').length + 1).join('/');
    const rust = file.endsWith('.rs');
    const typescript = /\.[cm]?[jt]s$/.test(file) && /\/(?:tests|tools|scripts)\//.test(file);
    if (!rust && !typescript) continue;
    const source = readFileSync(join(root, file), 'utf8');
    const sites = rust ? rustPathSites(file, source, crate) : tsPathSites(file, source);
    if (rust) rustSites += sites.length;
    else tsSites += sites.length;
    for (const { path, line } of sites.filter(site => !inputExists(site))) {
      violations.push(file + ':' + line + ': missing repository input ' + path);
    }
  }
  expect(tsSites).toBeGreaterThan(0);
  expect(rustSites).toBeGreaterThan(0);
  expect(violations.join('\n')).toBe('');
});

test('rejects planted old directory tokens, cwd commands and Markdown links', () => {
  expect(nested.retired('crates/garcon-test/src/new.rs')).toBe(true);
  expect(nested.retired('legacy/new-file.ts')).toBe(true);
  expect(nested.retired('server/crates/garcon-test/src/new.rs')).toBe(false);
  expect(returned.retired('server/crates/garcon-test/src/new.rs')).toBe(true);
  expect(returned.retired('server/legacy/new-file.ts')).toBe(true);
  expect(returned.retired('crates/garcon-test/src/new.rs')).toBe(false);
  const targets = liveLayoutSites('docs/example.md', [
    'Run from ' + '\x60server/\x60' + '.',
    '[current](../server/parity/README.md)',
    '[old](../parity/README.md)',
    'Use ' + '\x60legacy\\cli\\main.ts\x60' + ' on Windows.',
    '[pinned](https://github.com/cfal/garcon/blob/1234/crates/garcon-test/src/lib.rs)',
    'The root pin is ' + '\x60rust-toolchain.toml\x60' + '.',
  ].join('\n'));
  expect(targets.filter(site => nested.retired(site.path)).map(site => site.path)).toEqual([
    'parity/README.md', 'legacy/cli/main.ts', 'rust-toolchain.toml',
  ]);
  expect(targets.filter(site => returned.retired(site.path)).map(site => site.path)).toEqual([
    'server', 'server/parity/README.md',
  ]);
});

test('rejects planted parent counts without a web build or a Cargo compile', () => {
  const scratch = mkdtempSync(join(tmpdir(), 'garcon-layout-paths-'));
  try {
    const files = ['web/package.json', 'server/crates/garcon-test/Cargo.toml', 'common/json.ts'];
    for (const path of files) {
      mkdirSync(dirname(join(scratch, path)), { recursive: true });
      writeFileSync(join(scratch, path), '');
    }
    // A stale build directory must not make the bad anchor look valid.
    mkdirSync(join(scratch, 'server/web/build'), { recursive: true });
    const inputExists = repositoryInputExists(scratch, files, nested);
    const oracle = 'server/crates/garcon-test/tests/oracles/config.ts';
    const tsSites = tsPathSites(oracle, [
      "const good = resolve(import.meta.dir, '../../../../../web/build');",
      "const mismatch = resolve(import.meta.dir, '../../../../web/build');",
      "import { parse } from '../../../../../common/json.js';",
    ].join('\n'));
    expect(tsSites.map(site => site.path)).toEqual(['web/build', 'server/web/build', 'common/json.js']);
    expect(tsSites.filter(site => !inputExists(site)).map(site => site.path)).toEqual(['server/web/build']);

    const rustSites = rustPathSites('server/crates/garcon-test/tests/fixture.rs', [
      'let dir = Path::new(env!("CARGO_MANIFEST_DIR"));',
      'let good = dir.parent().unwrap().join("garcon-test/Cargo.toml");',
      'let mismatch = dir.join("../../common/json.ts");',
    ].join('\n'), 'server/crates/garcon-test');
    expect(rustSites.map(site => site.path)).toEqual(['server/crates/garcon-test/Cargo.toml', 'server/common/json.ts']);
    expect(rustSites.filter(site => !inputExists(site)).map(site => site.path)).toEqual(['server/common/json.ts']);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});
