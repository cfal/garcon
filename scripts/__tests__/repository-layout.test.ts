import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { checkoutLayout } from '../layout-paths.ts';
import { liveLayoutSites, markdownLinkProblems, repositoryInputExists, retiredBinaryLines, rustPathSites, tsPathSites, tsSharedPathOperands } from '../repository-layout-checks.ts';

const root = resolve(import.meta.dir, '../..');
const nested = checkoutLayout(['server/Cargo.toml']);
const returned = checkoutLayout(['Cargo.toml']);

function trackedFiles(): string[] {
  const result = Bun.spawnSync(['git', 'ls-files', '-z'], { cwd: root });
  if (result.exitCode !== 0) throw new Error(result.stderr.toString());
  return result.stdout.toString().split('\0').filter(Boolean);
}

function operationalFile(file: string, layout: ReturnType<typeof checkoutLayout>): boolean {
  if (/^docs\/rust\/(?:research\/.*|DECISIONS|GLOSSARY)\.md$/.test(file)) return false;
  if (file.endsWith('.md')) {
    const evidence = layout.parityRoot + '/evidence/';
    return !(file.startsWith(evidence) && /^[0-9a-f]{40}\//.test(file.slice(evidence.length)));
  }
  if (/^\.github\/workflows\/.*\.ya?ml$/.test(file)) return true;
  if (['Dockerfile', '.gitignore', '.dockerignore', '.gitattributes', 'eslint.config.js'].includes(file)) return true;
  if (/(?:^|\/)(?:package|tsconfig[^/]*|manifest)\.json$/.test(file) || file === 'bun.lock') return true;
  // The history gates deliberately contain the retired identities.
  if (/^scripts\/(?:layout-paths|protocol-review-gate|repository-layout-checks)\.ts$/.test(file)) return false;
  if (/^scripts\/[^/]+\.[jt]s$/.test(file) || /^integration-tests\/support\/[^/]+\.ts$/.test(file)) return true;
  return file.startsWith(layout.parityRoot + '/')
    && !file.includes('/__tests__/') && /\.(?:ts|sh)$/.test(file);
}

test('the index and live repository references stay on the active layout', () => {
  const files = trackedFiles();
  const layout = checkoutLayout(files);
  const violations = files.filter(layout.retired).map(file => file + ': tracked at a retired path');
  for (const file of files.filter(file => operationalFile(file, layout))) {
    const source = readFileSync(join(root, file), 'utf8');
    for (const { path, line } of liveLayoutSites(file, source)) {
      if (layout.retired(path)) violations.push(file + ':' + line + ': retired reference to ' + path);
    }
    if (!file.endsWith('.md')) {
      for (const name of new Set(source.match(/@garcon\/[\w-]+/g))) {
        if (layout.retiredPackage(name)) violations.push(file + ': retired package ' + name);
      }
    }
  }
  expect(violations.join('\n')).toBe('');
});

test('only dated records name the retired combined binary', () => {
  const text = /\.(?:[cm]?[jt]sx?|rs|md|toml|ya?ml|json|sh|ps1|txt|html|svelte|css)$|(?:^|\/)(?:Dockerfile|LICENSE)$/;
  const violations = trackedFiles().filter(file => text.test(file)).flatMap(file =>
    retiredBinaryLines(file, readFileSync(join(root, file), 'utf8')).map(line => `${file}:${line}`));
  expect(violations).toEqual([]);
});

test('the retired binary scan keeps the wire header and finds planted names', () => {
  const planted = [
    "headers.set('x-garcon-server-instance', id);",
    'cargo build --release -p garcon-server',
    'CMD ["garcon-server"]',
    'garcon_server::run()',
    'Run garcon-controller beside garcon-executor.',
  ].join('\n');
  expect(retiredBinaryLines('scripts/planted.ts', planted)).toEqual([2, 3, 4]);
  expect(retiredBinaryLines('docs/rust/DECISIONS.md', planted)).toEqual([]);
  expect(retiredBinaryLines('docs/rust/research/planted.md', planted)).toEqual([]);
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
}, 30_000);

test('relative Markdown links resolve inside the checkout', () => {
  const violations = trackedFiles().filter(file => file.endsWith('.md')).flatMap(file =>
    markdownLinkProblems(root, file, readFileSync(join(root, file), 'utf8')));
  expect(violations.join('\n')).toBe('');
});

test('computed paths use the active shared directory', () => {
  const files = trackedFiles();
  const layout = checkoutLayout(files);
  const violations = files.filter(file => /\.[cm]?[jt]sx?$/.test(file) && (
    /^(?:integration-tests|scripts)\//.test(file) || file.startsWith(layout.crateRoot + '/')
  )).flatMap(file => tsSharedPathOperands(file, readFileSync(join(root, file), 'utf8'))
    .filter(site => layout.retired(site.path)).map(site => `${file}:${site.line}: retired reference to ${site.path}`));
  expect(violations.join('\n')).toBe('');
}, 30_000);

test('finds planted relative, bare, and split operands without confusing local common directories', () => {
  const layout = checkoutLayout(['Cargo.toml', 'contract/package.json']);
  const source = [
    "const webRoot = join(import.meta.dir, '../../../web');",
    "const repoRoot = resolve(webRoot, '..');",
    "join(webRoot, '../common');",
    "join(repoRoot, 'common', 'chat-filter-query.ts');",
    "resolve('./common');",
    "join(webRoot, '../contract');",
    "join(import.meta.dir, 'common');",
    "Promise.resolve('common');",
  ].join('\n');
  const sites = tsSharedPathOperands('integration-tests/tests/search-gate/example.test.ts', source);
  expect(sites.map(({ line, path, anchor, text }) => ({ line, path, anchor, text }))).toEqual([
    { line: 3, path: 'common', anchor: 'web', text: '../common' },
    { line: 4, path: 'common', anchor: '.', text: 'common' },
    { line: 5, path: 'common', anchor: '.', text: './common' },
    { line: 6, path: 'contract', anchor: 'web', text: '../contract' },
  ]);
  expect(sites.filter(site => layout.retired(site.path)).map(site => site.line)).toEqual([3, 4, 5]);
});

test('rejects planted missing links and lexical or symlink escapes', () => {
  const scratch = mkdtempSync(join(tmpdir(), 'garcon-markdown-links-'));
  const checkout = join(scratch, 'repo');
  try {
    mkdirSync(join(checkout, 'docs'), { recursive: true });
    writeFileSync(join(checkout, 'README.md'), '');
    writeFileSync(join(scratch, 'outside.md'), '');
    symlinkSync(join(scratch, 'outside.md'), join(checkout, 'docs', 'symlink.md'), 'file');
    const source = [
      '[in](../README.md#heading)',
      '[absent](missing.md)',
      '[outside](../../outside.md)',
      '[via symlink](symlink.md)',
    ].join('\n');
    expect(markdownLinkProblems(checkout, 'docs/test.md', source)).toEqual([
      'docs/test.md:2: missing.md does not exist',
      'docs/test.md:3: ../../outside.md leaves the checkout',
      'docs/test.md:4: symlink.md leaves the checkout',
    ]);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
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
    'server', 'server/parity/README.md', 'legacy/cli/main.ts',
  ]);
});

test('rejects the former shared directory and package without retiring local common directories', () => {
  const renamed = checkoutLayout(['Cargo.toml', 'contract/package.json']);
  expect(renamed.retired('common/chat-types.ts')).toBe(true);
  expect(renamed.retired('legacy/server/common/path.ts')).toBe(true);
  expect(renamed.retiredPackage('@garcon/common')).toBe(true);
  expect(renamed.retiredPackage('@garcon/contract')).toBe(false);
  expect(renamed.retiredPackage('@garcon/server-agent-common')).toBe(false);
});

test('retired trees cannot return and only historical records bypass the path scan', () => {
  for (const layout of [nested, returned]) {
    for (const file of ['legacy/server/main.ts', 'legacy/server-agents/claude/package.json',
      'legacy/cli/main.ts', './legacy/new-file.ts', 'server/legacy/cli/main.ts', 'server/legacy/new-file.ts']) {
      expect(layout.retired(file), file).toBe(true);
    }
  }
  for (const file of ['docs/rust/research/sqlite.md', 'docs/rust/DECISIONS.md', 'docs/rust/GLOSSARY.md']) {
    expect(operationalFile(file, returned), file).toBe(false);
  }
  expect(operationalFile('docs/rust/README.md', returned)).toBe(true);
  expect(operationalFile('crates/garcon-test/tests/cases/wire/manifest.json', returned)).toBe(true);
  expect(operationalFile('crates/garcon-test/tests/fixtures/wire/manifest.json', returned)).toBe(true);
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

const returnedOracle = 'crates/garcon-test/tests/oracles/path.ts';

test('a URL cannot climb outside the returned checkout', () => {
  const sites = tsPathSites(returnedOracle, "new URL('../../../../../integration-tests/', import.meta.url);");
  expect(sites.map(site => site.path)).toContain('../integration-tests');
});

test('dirname cannot climb outside the returned checkout', () => {
  let parent = 'import.meta.dir';
  for (let i = 0; i < 5; i++) parent = 'dirname(' + parent + ')';
  const sites = tsPathSites(returnedOracle, "resolve(" + parent + ", 'web/build');");
  expect(sites.map(site => site.path)).toContain('../web/build');
  expect(tsPathSites(returnedOracle, 'const root = ' + parent + ';').map(site => site.path)).toEqual(['..']);
});

test('a Rust parent chain cannot climb outside the returned checkout', () => {
  const sites = rustPathSites('crates/garcon-test/tests/path.rs',
    'Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().parent().unwrap().join("web/package.json")',
    'crates/garcon-test');
  expect(sites.map(site => site.path)).toContain('../web/package.json');
});

test('checks a subsequent join when the parent count lands on server', () => {
  const sites = tsPathSites('server/' + returnedOracle, [
    "const repoRoot = resolve(import.meta.dir, '../../../..');",
    "join(repoRoot, 'web/build');",
  ].join('\n'));
  expect(sites.map(site => site.path)).toContain('server/web/build');
});

test('catches retired template paths', () => {
  expect(liveLayoutSites('docs/example.md', 'See `server-agents/<id>/`.')
    .some(site => nested.retired(site.path))).toBe(true);
});

test('checks the parity README outside docs', () => {
  const file = 'server/parity/README.md';
  expect(operationalFile(file, nested)).toBe(true);
  expect(liveLayoutSites(file, 'Run `bun parity/cli.ts replay`.')
    .some(site => nested.retired(site.path))).toBe(true);
});

test('checks repo paths in text fences', () => {
  expect(liveLayoutSites('docs/example.md', ['```text', 'bun parity/cli.ts replay', '```'].join('\n'))
    .some(site => nested.retired(site.path))).toBe(true);
});

test('checks old target operands and ignore entries', () => {
  for (const [file, source] of [['.gitignore', '/target'], ['.github/workflows/example.yml', 'run: target/release/garcon-server']]) {
    expect(liveLayoutSites(file!, source!).some(site => nested.retired(site.path))).toBe(true);
  }
});

test('follows manifest constants, path helper chains and mocked modules', () => {
  const rustSites = rustPathSites('crates/garcon-test/tests/path.rs', [
    'const CRATE: &str = env!("CARGO_MANIFEST_DIR");',
    'let path = format!("{CRATE}/../../legacy/server/package.json");',
    'fn crates_root() -> &\'static Path { Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap() }',
    'fn workspace_root() -> &\'static Path { crates_root().parent().unwrap() }',
    'let cargo = workspace_root().join("Cargo.toml");',
    'let over_climb = workspace_root().parent().unwrap().join("web/package.json");',
    'assert!(!crates_root().join("not-a-crate").exists());',
  ].join('\n'), 'crates/garcon-test');
  expect(rustSites.map(site => site.path)).toEqual(expect.arrayContaining([
    'legacy/server/package.json', 'crates', '.', 'Cargo.toml', '../web/package.json',
  ]));
  expect(rustSites.map(site => site.path)).not.toContain('crates/not-a-crate');
  const mockSites = tsPathSites(returnedOracle, "mock.module('../../../../common/json.js', () => ({}));");
  expect(mockSites).toEqual([{ line: 1, path: 'common/json.js', module: true }]);
});

test('only recognizes installed modules under an indexed package', () => {
  const scratch = mkdtempSync(join(tmpdir(), 'garcon-layout-modules-'));
  try {
    const files = ['server/Cargo.toml', 'contract/package.json'];
    for (const path of [...files, 'server/node_modules/pkg/index.js', 'contract/node_modules/pkg/index.js']) {
      mkdirSync(dirname(join(scratch, path)), { recursive: true });
      writeFileSync(join(scratch, path), '');
    }
    const inputExists = repositoryInputExists(scratch, files, checkoutLayout(files));
    expect(inputExists({ line: 1, path: 'server/node_modules/pkg/index.js' })).toBe(false);
    expect(inputExists({ line: 1, path: 'contract/node_modules/pkg/index.js' })).toBe(true);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});
