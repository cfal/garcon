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
    .toEqual(['server/legacy/server/remote/transport/rpc-protocol.ts', 'legacy/server/remote/transport/rpc-protocol.ts', 'server/remote/transport/rpc-protocol.ts']);
  expect(layoutPaths(`rust/${rustWire}`)).toEqual([`server/crates/${rustWire}`, `crates/${rustWire}`, `rust/${rustWire}`]);
  expect(layoutPaths('rust/parity/cli.ts')).toEqual(['server/parity/cli.ts', 'parity/cli.ts', 'rust/parity/cli.ts']);
  expect(canonicalPath('server/parity/cli.ts')).toBe('rust/parity/cli.ts');
  expect(layoutRoot('server/Cargo.toml')).toBeUndefined();
  expect(layoutPaths('common/json.ts')).toEqual(['contract/json.ts', 'common/json.ts']);
  expect(canonicalPath('contract/json.ts')).toBe('common/json.ts');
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
  const before = (path: string) => path === 'server' || path === 'common';
  const after = (path: string) => path === 'legacy/server' || path === 'common';
  expect(absentLayoutRoots(config(''), before)).toEqual([]);
  expect(absentLayoutRoots(config('legacy/'), after)).toEqual([]);
  expect(absentLayoutRoots(config('legacy/'), before)).toEqual(['./legacy/server/tsconfig.json', 'legacy/server/**/__tests__/**/*.ts', './legacy/server/node_modules/@types']);
  expect(absentLayoutRoots(config(''), after)).toEqual(['./server/tsconfig.json', 'server/**/__tests__/**/*.ts', './server/node_modules/@types']);
  expect(layoutRoot('server-agents/claude/x.ts')).toBe('server-agents');
  expect(layoutRoot('legacy/server-agents/claude/x.ts')).toBe('legacy/server-agents');
  expect(layoutRoot('common/x.ts')).toBe('common');
  expect(layoutRoot('contract/x.ts')).toBe('contract');
});

test('finds a moved tree held at both layouts', () => {
  expect(layoutConflicts(['rust', 'server', 'cli'])).toEqual([]);
  expect(layoutConflicts(['crates', 'legacy/server', 'legacy/server-agents', 'legacy/cli'])).toEqual([]);
  expect(layoutConflicts(['rust', 'crates', 'server', 'legacy/cli', 'cli'])).toEqual(['rust and crates', 'cli and legacy/cli']);
  expect(layoutConflicts(['rust', 'crates', 'server/crates', 'parity', 'server/parity']))
    .toEqual(['rust and crates and server/crates', 'parity and server/parity']);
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
  let nested: string;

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
    move('legacy', 'server/legacy');
    move('crates', 'server/crates');
    write('server/Cargo.toml', '[workspace]\n');
    write('tsconfig.tests.json', tsconfig('server/legacy/'));
    nested = commit('Nest the workspace under server');
  });

  afterAll(() => rmSync(repo, { recursive: true, force: true }));

  test('both gates accept the container and reject an alternate layout within it', () => {
    for (const script of ['protocol-review-gate.ts', 'test-debt-gate.ts']) {
      for (const start of [base, moved]) {
        expect(gate(script, start, nested)).toMatchObject({ ok: true });
      }
    }

    git('checkout', '-q', nested);
    write(`server/crates/${rustWire}`, 'pub struct Frame(u64);\n');
    write(`crates/${rustWire}`, 'pub struct Frame;\n');
    write(`server/${legacyTest}`, 'export {};\n');
    write('server/parity/cli.ts', 'export {};\n');
    write('rust/parity/cli.ts', 'export {};\n');
    const mixed = commit('Restore files at earlier layout paths');
    for (const script of ['protocol-review-gate.ts', 'test-debt-gate.ts']) {
      const result = gate(script, nested, mixed);
      expect(result.ok).toBe(false);
      expect(result.output).toContain('crates and server/crates');
      expect(result.output).toContain('server and server/legacy/server');
      expect(result.output).toContain('rust/parity and server/parity');
    }
    expect(gate('test-debt-gate.ts', nested, mixed).output).toContain(`New backend tests must use TypeScript: server/${legacyTest}`);
  });

  test('both gates accept the return to the root layout and still inspect it', () => {
    git('checkout', '-q', nested);
    move('server/Cargo.toml', 'Cargo.toml');
    move('server/crates', 'crates');
    move('server/legacy', 'legacy');
    write('tsconfig.tests.json', tsconfig('legacy/'));
    const returned = commit('Return the workspace to the root');
    for (const script of ['protocol-review-gate.ts', 'test-debt-gate.ts']) {
      expect(gate(script, nested, returned)).toMatchObject({ ok: true });
    }
    write(`crates/${rustWire}`, 'pub struct Frame(u64);\n');
    write('legacy/server/__tests__/extra.test.js', 'export {};\n');
    const changed = commit('Change the returned workspace');
    expect(gate('protocol-review-gate.ts', nested, changed).ok).toBe(false);
    expect(gate('test-debt-gate.ts', nested, changed).ok).toBe(false);
  });

  test('the workspace container does not satisfy a stale TypeScript configuration', () => {
    git('checkout', '-q', nested);
    write('tsconfig.tests.json', JSON.stringify({ ...JSON.parse(tsconfig('server/legacy/')), include: ['server/**/__tests__/**/*.ts'] }));
    const stale = commit('Point the test typecheck at the workspace container');
    for (const result of [gate('test-debt-gate.ts', nested, stale), gate('test-debt-gate.ts', null, stale)]) {
      expect(result.output).toContain('names a moved tree at its absent layout: server/**/__tests__/**/*.ts');
      expect(result.ok).toBe(false);
    }
  });

  test('the shared package move preserves wire identity and still rejects stale or duplicate paths', () => {
    git('checkout', '-q', moved);
    const config = (shared: string) => JSON.stringify({
      ...JSON.parse(tsconfig('legacy/')),
      include: ['legacy/server/**/__tests__/**/*.ts', `${shared}/**/*.ts`],
    });
    write('common/json.ts', 'export type WireValue = string;\n');
    write('tsconfig.tests.json', config('common'));
    const before = commit('Add shared contract fixture');

    write('common/json.ts', 'export type WireValue = number;\n');
    const changedBefore = commit('Change the shared wire file before the move');
    expect(gate('protocol-review-gate.ts', before, changedBefore).output).toContain('common/json.ts');
    git('checkout', '-q', before);
    move('common', 'contract');
    write('tsconfig.tests.json', config('contract'));
    const renamed = commit('Rename the shared contract package');
    for (const script of ['protocol-review-gate.ts', 'test-debt-gate.ts']) {
      expect(gate(script, before, renamed)).toMatchObject({ ok: true });
    }

    write('contract/json.ts', 'export type WireValue = number;\n');
    const changedAfter = commit('Change the shared wire file after the move');
    expect(gate('protocol-review-gate.ts', before, changedAfter).output).toContain('contract/json.ts');
    git('checkout', '-q', renamed);
    write('tsconfig.tests.json', config('common'));
    const stale = commit('Retain the former shared configuration path');
    expect(gate('test-debt-gate.ts', before, stale).output).toContain('absent layout: common/**/*.ts');
    git('checkout', '-q', renamed);
    write('common/json.ts', 'export type WireValue = string;\n');
    const duplicate = commit('Restore the old copy of the shared wire file');
    for (const script of ['protocol-review-gate.ts', 'test-debt-gate.ts']) {
      expect(gate(script, before, duplicate).output).toContain('common and contract');
    }
  });

  test('reads the nested protocol revision and rejects an unreviewed nested wire change', () => {
    git('checkout', '-q', nested);
    write(`server/crates/${rustWire}`, 'pub struct Frame(u32);\n');
    const result = gate('protocol-review-gate.ts', nested, commit('Edit the nested wire type'));
    expect(result.ok).toBe(false);
    expect(result.output).toContain(`server/crates/${rustWire}`);
  });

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

    git('checkout', '-q', nested);
    move('server/legacy/server', 'decoy/server');
    symlinkSync('../../decoy/server', join(repo, 'server/legacy/server'));
    const nestedLink = commit('Replace the nested reference with a symlink');
    for (const result of [gate('test-debt-gate.ts', nested, nestedLink), gate('test-debt-gate.ts', null, nestedLink)]) {
      expect(result.ok).toBe(false);
      expect(result.output).toContain('names a moved tree at its absent layout: server/legacy/server/**/__tests__/**/*.ts');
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
