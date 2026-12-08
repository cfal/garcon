import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { canonicalPath, layoutConflicts, layoutPaths, layoutRoot } from '../layout-paths.ts';
import { changedFiles, parseTreeChanges, requiresProtocolReview } from '../protocol-review-gate.ts';

const scriptsDir = join(import.meta.dir, '..');
const rustWire = 'garcon-link/src/rpc.rs';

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
  expect(requiresProtocolReview('crates/garcon-contract/src/git/review.rs')).toBe(true);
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

test('finds a moved tree held at both layouts', () => {
  expect(layoutConflicts(['rust', 'server', 'cli'])).toEqual([]);
  expect(layoutConflicts(['crates', 'legacy/server', 'legacy/server-agents', 'legacy/cli'])).toEqual([]);
  expect(layoutConflicts(['rust', 'crates', 'server', 'legacy/cli', 'cli'])).toEqual(['rust and crates', 'cli and legacy/cli']);
  expect(layoutConflicts(['rust', 'crates', 'server/crates', 'parity', 'server/parity']))
    .toEqual(['rust and crates and server/crates', 'parity and server/parity']);
});

describe('protocol review over a history that moves the layout', () => {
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
  const gate = (base: string, head: string) => {
    git('checkout', '-q', head);
    const result = Bun.spawnSync([process.execPath, join(scriptsDir, 'protocol-review-gate.ts'), base, head], { cwd: repo });
    return { ok: result.exitCode === 0, output: `${result.stdout}${result.stderr}` };
  };
  const revisions = (revision: number) => ({
    'server/remote/transport/rpc-protocol.ts': `export const EXECUTOR_PROTOCOL_REVISION = ${revision};\n`,
    'rust/garcon-link/src/rpc_protocol.rs': `pub const EXECUTOR_PROTOCOL_REVISION: u32 = ${revision};\n`,
  });
  let original: string;
  let preRust: string;
  let base: string;
  let beforeMove: string;
  let moved: string;
  let nested: string;

  beforeAll(() => {
    repo = mkdtempSync(join(tmpdir(), 'path-aware-gates-'));
    git('init', '-q', '-b', 'main');
    // The protocol gate reviews Rust sources only in commits after this marker appears in its history.
    const typescript = 'server/remote/transport/rpc-protocol.ts';
    write(typescript, revisions(6)[typescript]);
    original = commit('TypeScript-only baseline');
    write(typescript, revisions(7)[typescript]);
    preRust = commit('Bump the TypeScript revision before Rust adoption');
    write('scripts/protocol-review-gate.ts', 'export const rustWireFiles = new Set();\n');
    for (const [path, text] of Object.entries(revisions(7))) write(path, text);
    write(`rust/${rustWire}`, 'pub struct Frame;\n');
    base = commit('Base');
    write(`rust/${rustWire}`, 'pub struct Frame(u8);\n');
    beforeMove = commit('Change a wire type before the move');
    git('checkout', '-q', base);
    for (const path of [...Object.keys(revisions(7)), `rust/${rustWire}`]) {
      move(path, path.startsWith('rust/') ? `crates/${path.slice(5)}` : `legacy/${path}`);
    }
    moved = commit('Move the layout');
    move('legacy', 'server/legacy');
    move('crates', 'server/crates');
    write('server/Cargo.toml', '[workspace]\n');
    nested = commit('Nest the workspace under server');
  });

  afterAll(() => rmSync(repo, { recursive: true, force: true }));

  test('accepts the workspace container and rejects an alternate layout within it', () => {
    for (const start of [base, moved]) expect(gate(start, nested)).toMatchObject({ ok: true });

    git('checkout', '-q', nested);
    write(`server/crates/${rustWire}`, 'pub struct Frame(u64);\n');
    write(`crates/${rustWire}`, 'pub struct Frame;\n');
    write('server/controller/alternate.ts', 'export {};\n');
    write('server/parity/cli.ts', 'export {};\n');
    write('rust/parity/cli.ts', 'export {};\n');
    const mixed = commit('Restore files at earlier layout paths');
    const result = gate(nested, mixed);
    expect(result.ok).toBe(false);
    expect(result.output).toContain('crates and server/crates');
    expect(result.output).toContain('server and server/legacy/server');
    expect(result.output).toContain('rust/parity and server/parity');
  });

  test('accepts the return to the root layout and still inspects it', () => {
    git('checkout', '-q', nested);
    move('server/Cargo.toml', 'Cargo.toml');
    move('server/crates', 'crates');
    move('server/legacy', 'legacy');
    const returned = commit('Return the workspace to the root');
    expect(gate(nested, returned)).toMatchObject({ ok: true });
    write(`crates/${rustWire}`, 'pub struct Frame(u64);\n');
    const changed = commit('Change the returned workspace');
    expect(gate(nested, changed).ok).toBe(false);
  });

  test('the shared package move preserves wire identity and still rejects duplicate paths', () => {
    git('checkout', '-q', moved);
    write('common/json.ts', 'export type WireValue = string;\n');
    const before = commit('Add shared contract fixture');

    write('common/json.ts', 'export type WireValue = number;\n');
    const changedBefore = commit('Change the shared wire file before the move');
    expect(gate(before, changedBefore).output).toContain('common/json.ts');
    git('checkout', '-q', before);
    move('common', 'contract');
    const renamed = commit('Rename the shared contract package');
    expect(gate(before, renamed)).toMatchObject({ ok: true });

    write('contract/json.ts', 'export type WireValue = number;\n');
    const changedAfter = commit('Change the shared wire file after the move');
    expect(gate(before, changedAfter).output).toContain('contract/json.ts');
    git('checkout', '-q', renamed);
    write('common/json.ts', 'export type WireValue = string;\n');
    const duplicate = commit('Restore the old copy of the shared wire file');
    expect(gate(before, duplicate).output).toContain('common and contract');
  });

  test('reads the nested protocol revision and rejects an unreviewed nested wire change', () => {
    git('checkout', '-q', nested);
    write(`server/crates/${rustWire}`, 'pub struct Frame(u32);\n');
    const result = gate(nested, commit('Edit the nested wire type'));
    expect(result.ok).toBe(false);
    expect(result.output).toContain(`server/crates/${rustWire}`);
  });

  test('the protocol gate reviews a wire change on either side of the move, not the move', () => {
    const unreviewed = gate(base, beforeMove);
    expect(unreviewed.ok).toBe(false);
    expect(unreviewed.output).toContain(`rust/${rustWire}`);
    expect(gate(base, moved)).toMatchObject({ ok: true });

    git('checkout', '-q', moved);
    write(`crates/${rustWire}`, 'pub struct Frame(u16);\n');
    const changed = commit('Change a wire type after the move');
    const afterMove = gate(base, changed);
    expect(afterMove.ok).toBe(false);
    expect(afterMove.output).toContain(`crates/${rustWire}`);
    expect(afterMove.output).not.toContain(`rust/${rustWire}`);

    git('checkout', '-q', moved);
    write(`crates/${rustWire}`, 'pub struct Frame(u16);\n');
    const declared = commit('Change a wire type after the move\n\nProtocol-Unchanged: synthetic fixture change.');
    expect(gate(base, declared)).toMatchObject({ ok: true });

    git('checkout', '-q', moved);
    for (const [path, text] of Object.entries(revisions(8))) write(path.startsWith('rust/') ? `crates/${path.slice(5)}` : `legacy/${path}`, text);
    write(`crates/${rustWire}`, 'pub struct Frame(u32);\n');
    expect(gate(base, commit('Bump the revision with a wire change'))).toMatchObject({ ok: true });
  });

  test('the protocol gate reads a trailer without trailing whitespace on the message', () => {
    git('checkout', '-q', moved);
    write(`crates/${rustWire}`, 'pub struct Frame(i8);\n');
    git('add', '-A');
    git('commit', '-q', '--cleanup=verbatim', '-m', 'Edit\n\nProtocol-Unchanged: 12345     \n');
    const padded = gate(base, git('rev-parse', 'HEAD'));
    expect(padded.ok).toBe(false);
    expect(padded.output).toContain('without a protocol bump or a Protocol-Unchanged');
  });

  test('the protocol gate refuses a wire change hidden behind a copy at the other layout', () => {
    // An edit after the move, plus the pre-edit content restored at the old path.
    git('checkout', '-q', moved);
    write(`crates/${rustWire}`, 'pub struct Frame(u64);\n');
    write(`rust/${rustWire}`, 'pub struct Frame;\n');
    const copied = gate(base, commit('Edit the wire type and restore its old copy'));
    expect(copied.ok).toBe(false);
    expect(copied.output).toContain('a moved tree exists at both layouts: rust and crates');

    // With both layouts present, deleting one while editing the other, or editing both.
    git('checkout', '-q', moved);
    write(`rust/${rustWire}`, 'pub struct Frame;\n');
    const doubled = commit('Copy the wire type to the old layout');
    rmSync(join(repo, `rust/${rustWire}`));
    write(`crates/${rustWire}`, 'pub struct Frame(u64);\n');
    const deleted = gate(base, commit('Delete one copy and edit the other'));
    expect(deleted.ok).toBe(false);
    expect(deleted.output).toContain(`${doubled}: a moved tree exists at both layouts: rust and crates`);
    git('checkout', '-q', doubled);
    write(`rust/${rustWire}`, 'pub struct Frame(u8);\n');
    write(`crates/${rustWire}`, 'pub struct Frame(u64);\n');
    const both = gate(base, commit('Edit both copies'));
    expect(both.ok).toBe(false);
    expect(both.output).toContain('rust and crates');
  });

  test('still reads TypeScript-only history', () => {
    expect(gate(original, preRust)).toMatchObject({ ok: true });
  });

  test('deleting the TypeScript peer requires a trailer; later Rust changes still require review', () => {
    git('checkout', '-q', moved);
    const retired = 'legacy/server/remote/transport/rpc-protocol.ts';
    git('rm', retired);
    const unreviewed = gate(base, commit('Remove the original peer'));
    expect(unreviewed.ok).toBe(false);
    expect(unreviewed.output).toContain(retired);

    git('checkout', '-q', moved);
    git('rm', retired);
    const deleted = commit('Remove the original peer\n\nProtocol-Unchanged: retire the frozen reference implementation');
    expect(gate(base, deleted)).toMatchObject({ ok: true });
    write(`crates/${rustWire}`, 'pub struct Frame(u16);\n');
    const changed = gate(deleted, commit('Change a native wire type'));
    expect(changed.ok).toBe(false);
    expect(changed.output).toContain(`crates/${rustWire}`);
  });
});
