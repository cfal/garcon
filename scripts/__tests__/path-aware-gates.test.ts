import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { canonicalPath, layoutConflicts, layoutPaths, layoutRoot } from '../layout-paths.ts';
import { changedFiles, parseTreeChanges, requiresProtocolReview } from '../protocol-review-gate.ts';
import { absentLayoutRoots, addedFiles, testConfigurationProblems, testDebtProblems } from '../test-debt-gate.ts';

const scriptsDir = join(import.meta.dir, '..');
const rustWire = 'garcon-link/src/rpc.rs';
const typedTest = 'controller/__tests__/typed.test.ts';
const legacyTest = 'controller/__tests__/legacy.test.js';

test('maps each moved tree to its path before the move and back', () => {
  expect(canonicalPath('crates/garcon-link/src/rpc.rs')).toBe('rust/garcon-link/src/rpc.rs');
  expect(canonicalPath('legacy/server-agents/claude/src/a.ts')).toBe('server-agents/claude/src/a.ts');
  expect(canonicalPath('./legacy/server/tsconfig.json')).toBe('./server/tsconfig.json');
  expect(canonicalPath('legacy/cli/__tests__/x.test.ts')).toBe('cli/__tests__/x.test.ts');
  for (const path of ['common/json.ts', 'rust/garcon-link/src/rpc.rs', 'web/src/app.ts', 'legacy-notes.md']) {
    expect(canonicalPath(path)).toBe(path);
  }
  expect(layoutPaths('server/remote/transport/rpc-protocol.ts'))
    .toEqual(['legacy/server/remote/transport/rpc-protocol.ts', 'server/remote/transport/rpc-protocol.ts']);
  expect(layoutPaths('common/json.ts')).toEqual(['common/json.ts']);
});

test('a moved file is unchanged unless its content changed', () => {
  const moved = [
    { path: 'crates/garcon-link/src/rpc.rs', before: null, after: 'aaaa' },
    { path: 'rust/garcon-link/src/rpc.rs', before: 'aaaa', after: null },
  ];
  expect(changedFiles(moved)).toEqual([]);
  expect(changedFiles([{ ...moved[0]!, after: 'bbbb' }, moved[1]!])).toEqual(['crates/garcon-link/src/rpc.rs', 'rust/garcon-link/src/rpc.rs']);
  expect(changedFiles([moved[1]!])).toEqual(['rust/garcon-link/src/rpc.rs']);
  expect(parseTreeChanges(`:000000 100644 ${'0'.repeat(40)} ${'a'.repeat(40)} A\0new file.rs\0`))
    .toEqual([{ path: 'new file.rs', before: null, after: 'a'.repeat(40) }]);
  expect(requiresProtocolReview('crates/garcon-link/src/rpc.rs')).toBe(true);
  expect(requiresProtocolReview('legacy/server/remote/transport/rpc.ts')).toBe(true);
  expect(requiresProtocolReview('crates/garcon-link/src/lib.rs')).toBe(false);
});

test('reports any change but a pure move among paths sharing one identity', () => {
  const moved = 'crates/garcon-link/src/rpc.rs';
  const original = 'rust/garcon-link/src/rpc.rs';
  // An edit after the move plus a copy of the pre-edit content at the old path.
  expect(changedFiles([{ path: moved, before: 'h1', after: 'h2' }, { path: original, before: null, after: 'h1' }]))
    .toEqual([moved, original]);
  // A deletion at one layout while editing the other.
  expect(changedFiles([{ path: moved, before: 'h3', after: 'h4' }, { path: original, before: 'h1', after: null }]))
    .toEqual([moved, original]);
  // Both layouts edited.
  expect(changedFiles([{ path: moved, before: 'h3', after: 'h4' }, { path: original, before: 'h1', after: 'h2' }]))
    .toEqual([moved, original]);
  // A move that also edits the content.
  expect(changedFiles([{ path: moved, before: null, after: 'h2' }, { path: original, before: 'h1', after: null }]))
    .toEqual([moved, original]);
  expect(changedFiles([{ path: moved, before: null, after: 'h1' }, { path: original, before: 'h1', after: null }])).toEqual([]);
  expect(changedFiles([{ path: moved, before: 'h1', after: 'h1' }])).toEqual([]);
});

test('counts a test at another layout path as added while the original remains', () => {
  const original = 'server/controller/__tests__/legacy.test.js';
  const moved = `legacy/${original}`;
  expect(addedFiles([original], [original, moved])).toEqual([moved]);
  expect(addedFiles([moved], [moved, original])).toEqual([original]);
  expect(addedFiles([original], [moved])).toEqual([]);
  expect(addedFiles([moved], [original])).toEqual([]);
  expect(addedFiles([original], [original, 'server/runtime/__tests__/legacy.test.js'])).toEqual(['server/runtime/__tests__/legacy.test.js']);
});

test('requires every configured moved tree to exist in the layout the configuration names', () => {
  const config = (prefix: string) => ({ extends: `./${prefix}server/tsconfig.json`,
    include: [`${prefix}server/**/__tests__/**/*.ts`, 'common/**/*.ts'], compilerOptions: { typeRoots: [`./${prefix}server/node_modules/@types`] } });
  const before = (path: string) => path === 'server';
  const after = (path: string) => path === 'legacy/server';
  expect(absentLayoutRoots(config(''), before)).toEqual([]);
  expect(absentLayoutRoots(config('legacy/'), after)).toEqual([]);
  expect(absentLayoutRoots(config('legacy/'), before)).toEqual(['./legacy/server/tsconfig.json', 'legacy/server/**/__tests__/**/*.ts', './legacy/server/node_modules/@types']);
  expect(absentLayoutRoots(config(''), after)).toEqual(['./server/tsconfig.json', 'server/**/__tests__/**/*.ts', './server/node_modules/@types']);
  expect(layoutRoot('server-agents/claude/x.ts')).toBe('server-agents');
  expect(layoutRoot('legacy/server-agents/claude/x.ts')).toBe('legacy/server-agents');
  expect(layoutRoot('common/x.ts')).toBeUndefined();
});

test('finds a moved tree held at both layouts', () => {
  expect(layoutConflicts(['rust', 'server', 'cli'])).toEqual([]);
  expect(layoutConflicts(['crates', 'legacy/server', 'legacy/server-agents', 'legacy/cli'])).toEqual([]);
  expect(layoutConflicts(['rust', 'crates', 'server', 'legacy/cli', 'cli'])).toEqual(['rust and crates', 'cli and legacy/cli']);
});

test('compares exclusions and configuration by their paths before the move', () => {
  const config = { extends: './server/tsconfig.json', include: ['server/**/__tests__/**/*.ts'], exclude: [`server/${typedTest}`] };
  const moved = { extends: './legacy/server/tsconfig.json', include: ['legacy/server/**/__tests__/**/*.ts'], exclude: [`legacy/server/${typedTest}`] };
  expect(testConfigurationProblems(config, moved)).toEqual([]);
  expect(testConfigurationProblems(config, { ...moved, include: ['legacy/server/**/*.ts'] })).toHaveLength(1);
  expect(testDebtProblems(config.exclude, moved.exclude, [])).toEqual([]);
  expect(testDebtProblems([], moved.exclude, [])).toEqual([`Test exclusion grew: legacy/server/${typedTest}`]);
  expect(testDebtProblems(null, [`legacy/server/${typedTest}`, `server/${typedTest}`], [])).toContain('Duplicate test exclusions');
  expect(testDebtProblems([], [], ['legacy/server/x/__tests__/new.test.js'])).toHaveLength(1);
  expect(testDebtProblems(null, ['legacy/web/__tests__/x.test.ts'], [])).toEqual(['Not an explicit test path: legacy/web/__tests__/x.test.ts']);
});

describe('gates over a history that moves the layout', () => {
  let repo: string;
  const git = (...args: string[]) => {
    const result = Bun.spawnSync(['git', ...args], { cwd: repo, env: {
      ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1',
      GIT_AUTHOR_NAME: 'Fixture', GIT_AUTHOR_EMAIL: 'fixture@example.invalid',
      GIT_COMMITTER_NAME: 'Fixture', GIT_COMMITTER_EMAIL: 'fixture@example.invalid',
    } });
    if (result.exitCode !== 0) throw new Error(`git ${args.join(' ')}: ${result.stderr.toString()}`);
    return result.stdout.toString().trim();
  };
  const write = (path: string, text: string) => {
    mkdirSync(dirname(join(repo, path)), { recursive: true });
    writeFileSync(join(repo, path), text);
  };
  const move = (from: string, to: string) => {
    mkdirSync(dirname(join(repo, to)), { recursive: true });
    renameSync(join(repo, from), join(repo, to));
  };
  const commit = (message: string) => {
    git('add', '-A');
    git('commit', '-q', '--allow-empty', '-m', message);
    return git('rev-parse', 'HEAD');
  };
  // Without a base the test-debt gate checks the uncommitted checkout of head.
  const gate = (script: string, base: string | null, head: string) => {
    git('checkout', '-q', head);
    const result = Bun.spawnSync([process.execPath, join(scriptsDir, script), ...base ? [base, head] : []], { cwd: repo });
    return { ok: result.exitCode === 0, output: `${result.stdout}${result.stderr}` };
  };
  const tsconfig = (prefix: string) => JSON.stringify({
    extends: `./${prefix}server/tsconfig.json`,
    include: [`${prefix}server/**/__tests__/**/*.ts`],
    exclude: [`${prefix}server/${typedTest}`],
  });
  const revisions = (revision: number) => ({
    'server/remote/transport/rpc-protocol.ts': `export const EXECUTOR_PROTOCOL_REVISION = ${revision};\n`,
    'rust/garcon-link/src/rpc_protocol.rs': `pub const EXECUTOR_PROTOCOL_REVISION: u32 = ${revision};\n`,
  });
  let base: string;
  let beforeMove: string;
  let moved: string;

  beforeAll(() => {
    repo = mkdtempSync(join(tmpdir(), 'path-aware-gates-'));
    git('init', '-q', '-b', 'main');
    // The protocol gate reviews Rust sources only in commits after this marker appears in its history.
    write('scripts/protocol-review-gate.ts', 'export const rustWireFiles = new Set();\n');
    for (const [path, text] of Object.entries(revisions(7))) write(path, text);
    write(`rust/${rustWire}`, 'pub struct Frame;\n');
    write('server/tsconfig.json', '{}\n');
    write(`server/${typedTest}`, 'export {};\n');
    write(`server/${legacyTest}`, 'export {};\n');
    write('tsconfig.tests.json', tsconfig(''));
    base = commit('Base');
    write(`rust/${rustWire}`, 'pub struct Frame(u8);\n');
    beforeMove = commit('Change a wire type before the move');
    git('checkout', '-q', base);
    for (const path of [...Object.keys(revisions(7)), `rust/${rustWire}`, 'server/tsconfig.json',
      `server/${typedTest}`, `server/${legacyTest}`]) {
      move(path, path.startsWith('rust/') ? `crates/${path.slice(5)}` : `legacy/${path}`);
    }
    write('tsconfig.tests.json', tsconfig('legacy/'));
    moved = commit('Move the layout');
  });

  afterAll(() => rmSync(repo, { recursive: true, force: true }));

  test('the protocol gate reviews a wire change on either side of the move, not the move', () => {
    const unreviewed = gate('protocol-review-gate.ts', base, beforeMove);
    expect(unreviewed.ok).toBe(false);
    expect(unreviewed.output).toContain(`rust/${rustWire}`);
    expect(gate('protocol-review-gate.ts', base, moved)).toMatchObject({ ok: true });

    git('checkout', '-q', moved);
    write(`crates/${rustWire}`, 'pub struct Frame(u16);\n');
    const changed = commit('Change a wire type after the move');
    const afterMove = gate('protocol-review-gate.ts', base, changed);
    expect(afterMove.ok).toBe(false);
    expect(afterMove.output).toContain(`crates/${rustWire}`);
    expect(afterMove.output).not.toContain(`rust/${rustWire}`);

    git('checkout', '-q', moved);
    write(`crates/${rustWire}`, 'pub struct Frame(u16);\n');
    const declared = commit('Change a wire type after the move\n\nProtocol-Unchanged: synthetic fixture change.');
    expect(gate('protocol-review-gate.ts', base, declared)).toMatchObject({ ok: true });

    git('checkout', '-q', moved);
    for (const [path, text] of Object.entries(revisions(8))) write(path.startsWith('rust/') ? `crates/${path.slice(5)}` : `legacy/${path}`, text);
    write(`crates/${rustWire}`, 'pub struct Frame(u32);\n');
    expect(gate('protocol-review-gate.ts', base, commit('Bump the revision with a wire change'))).toMatchObject({ ok: true });
  });

  test('the protocol gate reads a trailer without trailing whitespace on the message', () => {
    git('checkout', '-q', moved);
    write(`crates/${rustWire}`, 'pub struct Frame(i8);\n');
    git('add', '-A');
    git('commit', '-q', '--cleanup=verbatim', '-m', 'Edit\n\nProtocol-Unchanged: 12345     \n');
    const padded = gate('protocol-review-gate.ts', base, git('rev-parse', 'HEAD'));
    expect(padded.ok).toBe(false);
    expect(padded.output).toContain('without a protocol bump or a Protocol-Unchanged');
  });

  test('the protocol gate refuses a wire change hidden behind a copy at the other layout', () => {
    // An edit after the move, plus the pre-edit content restored at the old path.
    git('checkout', '-q', moved);
    write(`crates/${rustWire}`, 'pub struct Frame(u64);\n');
    write(`rust/${rustWire}`, 'pub struct Frame;\n');
    const copied = gate('protocol-review-gate.ts', base, commit('Edit the wire type and restore its old copy'));
    expect(copied.ok).toBe(false);
    expect(copied.output).toContain('a moved tree exists at both layouts: rust and crates');

    // With both layouts present, deleting one while editing the other, or editing both.
    git('checkout', '-q', moved);
    write(`rust/${rustWire}`, 'pub struct Frame;\n');
    const doubled = commit('Copy the wire type to the old layout');
    rmSync(join(repo, `rust/${rustWire}`));
    write(`crates/${rustWire}`, 'pub struct Frame(u64);\n');
    const deleted = gate('protocol-review-gate.ts', base, commit('Delete one copy and edit the other'));
    expect(deleted.ok).toBe(false);
    expect(deleted.output).toContain(`${doubled}: a moved tree exists at both layouts: rust and crates`);
    git('checkout', '-q', doubled);
    write(`rust/${rustWire}`, 'pub struct Frame(u8);\n');
    write(`crates/${rustWire}`, 'pub struct Frame(u64);\n');
    const both = gate('protocol-review-gate.ts', base, commit('Edit both copies'));
    expect(both.ok).toBe(false);
    expect(both.output).toContain('rust and crates');
  });

  test('the test-debt gate refuses a test or configuration at the other layout', () => {
    const test = `controller/__tests__/legacy.test.js`;
    for (const [from, copy, pair] of [[base, `legacy/server/${test}`, 'server and legacy/server'],
      [moved, `server/${test}`, 'server and legacy/server']] as const) {
      git('checkout', '-q', from);
      write(copy, 'export {};\n');
      const result = gate('test-debt-gate.ts', from, commit('Add a JavaScript test at the other layout'));
      expect(result.ok).toBe(false);
      expect(result.output).toContain(`New backend tests must use TypeScript: ${copy}`);
      expect(result.output).toContain(pair);
    }

    for (const [from, prefix] of [[base, 'legacy/'], [moved, '']] as const) {
      git('checkout', '-q', from);
      const config = JSON.parse(tsconfig(from === base ? '' : 'legacy/'));
      write('tsconfig.tests.json', JSON.stringify({ ...config, include: [`${prefix}server/**/__tests__/**/*.ts`] }));
      const result = gate('test-debt-gate.ts', from, commit('Point the test typecheck at the absent layout'));
      expect(result.ok).toBe(false);
      expect(result.output).toContain(`names a moved tree at its absent layout: ${prefix}server/**/__tests__/**/*.ts`);
    }
  });

  test('the test-debt gate requires a committed tree, not a symlink or a leftover directory, at the configured layout', () => {
    git('checkout', '-q', base);
    write('decoy/server/.keep', '');
    symlinkSync('decoy', join(repo, 'legacy'));
    write('tsconfig.tests.json', JSON.stringify({ ...JSON.parse(tsconfig('')), include: ['legacy/server/**/__tests__/**/*.ts'] }));
    const linked = commit('Point the test typecheck through a symlink to a decoy tree');
    for (const result of [gate('test-debt-gate.ts', base, linked), gate('test-debt-gate.ts', null, linked)]) {
      expect(result.ok).toBe(false);
      expect(result.output).toContain('names a moved tree at its absent layout: legacy/server/**/__tests__/**/*.ts');
    }

    git('checkout', '-q', moved);
    write('tsconfig.tests.json', JSON.stringify({ ...JSON.parse(tsconfig('legacy/')), include: ['server/**/__tests__/**/*.ts'] }));
    const stale = commit('Point the test typecheck at the layout the move removed');
    write('server/node_modules/.keep', '');
    try {
      const result = gate('test-debt-gate.ts', base, stale);
      expect(result.ok).toBe(false);
      expect(result.output).toContain('names a moved tree at its absent layout: server/**/__tests__/**/*.ts');
    } finally {
      rmSync(join(repo, 'server'), { recursive: true, force: true });
    }
  });

  test('the test-debt gate treats moved tests and exclusions as the same files', () => {
    expect(gate('test-debt-gate.ts', base, base)).toMatchObject({ ok: true });
    const result = gate('test-debt-gate.ts', base, moved);
    expect(result.output).toContain('Test exclusions checked: 1 (shrink-only)');
    expect(result.ok).toBe(true);

    git('checkout', '-q', moved);
    write('legacy/server/controller/__tests__/new.test.js', 'export {};\n');
    const added = gate('test-debt-gate.ts', base, commit('Add a JavaScript test after the move'));
    expect(added.ok).toBe(false);
    expect(added.output).toContain('New backend tests must use TypeScript: legacy/server/controller/__tests__/new.test.js');

    git('checkout', '-q', moved);
    move(`legacy/server/${legacyTest}`, 'legacy/server/runtime/__tests__/legacy.test.js');
    const relocated = gate('test-debt-gate.ts', base, commit('Relocate a JavaScript test within the layout'));
    expect(relocated.ok).toBe(false);
    expect(relocated.output).toContain('New backend tests must use TypeScript: legacy/server/runtime/__tests__/legacy.test.js');

    git('checkout', '-q', moved);
    write('legacy/server/controller/__tests__/grown.test.ts', 'export {};\n');
    write('tsconfig.tests.json', JSON.stringify({ ...JSON.parse(tsconfig('legacy/')),
      exclude: [`legacy/server/${typedTest}`, 'legacy/server/controller/__tests__/grown.test.ts'] }));
    const grown = gate('test-debt-gate.ts', base, commit('Grow the exclusions after the move'));
    expect(grown.ok).toBe(false);
    expect(grown.output).toContain('Test exclusion grew: legacy/server/controller/__tests__/grown.test.ts');
  });
});
