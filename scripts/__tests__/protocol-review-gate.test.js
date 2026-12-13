import { expect, test } from 'bun:test';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { layoutPaths } from '../layout-paths.ts';
import { protocolReviewProblem, protocolRevision, recordedDeclaration, requiresProtocolReview, reviewedAfterPublication, rustWireFiles, sharedWireFiles } from '../protocol-review-gate.ts';

const rustProtocol = 'rust/garcon-link/src/rpc_protocol.rs';
const present = file => layoutPaths(file).find(path => existsSync(new URL(`../../${path}`, import.meta.url)));

test('every curated wire source names an existing module', () => {
  for (const file of [...sharedWireFiles, ...rustWireFiles]) expect(present(file), file).toBeDefined();
  expect(requiresProtocolReview('contract/transcript-seed.ts')).toBe(true);
  expect(requiresProtocolReview('rust/garcon-contract/src/js_safe_u64.rs')).toBe(true);
});

test('guards Rust integration contracts without guarding crate glue or test support', () => {
  for (const module of ['cli_updates', 'errors', 'execution', 'execution_runtime', 'execution_v5',
    'files', 'git', 'host', 'integration', 'native_fork', 'native_history', 'producer', 'resources',
    'services', 'terminals', 'transcript', 'usage_history']) {
    const file = `rust/garcon-interface/src/${module}.rs`;
    expect(requiresProtocolReview(file), file).toBe(true);
    expect(requiresProtocolReview(file, false), file).toBe(false);
  }
  expect(requiresProtocolReview('rust/garcon-interface/src/lib.rs')).toBe(false);
  expect(requiresProtocolReview('rust/garcon-interface/src/testing/mod.rs')).toBe(false);
});

test('reviews Rust wire changes after adoption, including when Rust is the only peer source', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'garcon-wire-gate-'));
  const originalProtocol = 'server/remote/transport/rpc-protocol.ts';
  const gateFile = 'scripts/protocol-review-gate.ts';
  const cliProtocol = 'rust/garcon-link/src/cli_protocol.rs';
  function write(relative, source) {
    const file = join(directory, relative);
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, source);
  }
  function git(...args) {
    const result = Bun.spawnSync(['git', ...args], { cwd: directory });
    expect(result.exitCode, result.stderr.toString()).toBe(0);
    return result.stdout.toString().trim();
  }
  function commit(message) {
    git('add', '-A');
    git('-c', 'commit.gpgsign=false', '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid',
      '-c', 'core.hooksPath=/dev/null', 'commit', '-m', message);
    return git('rev-parse', 'HEAD');
  }
  function review(base) {
    return Bun.spawnSync([process.execPath, gateFile, base], { cwd: directory });
  }
  try {
    git('init', '-q');
    write(originalProtocol, 'export const EXECUTOR_PROTOCOL_REVISION = 71;\n');
    write(rustProtocol, 'pub const EXECUTOR_PROTOCOL_REVISION: u32 = 71;\n');
    const base = commit('Original protocol');
    write(cliProtocol, 'const OLD_FIELD: &str = "old";\n');
    const beforeActivation = commit('Port wire source before Rust review');
    write(gateFile, await Bun.file(new URL('../protocol-review-gate.ts', import.meta.url)).text());
    write('scripts/layout-paths.ts', await Bun.file(new URL('../layout-paths.ts', import.meta.url)).text());
    const activation = commit('Enable Rust protocol review');
    git('switch', '-c', 'parallel', beforeActivation);
    write('rust/garcon-link/src/rpc.rs', 'const PARALLEL_FIELD: &str = "parallel";\n');
    commit('Change the wire on a branch predating Rust review');
    git('switch', '--detach', activation);
    git('-c', 'commit.gpgsign=false', '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid',
      '-c', 'core.hooksPath=/dev/null', 'merge', '--no-ff', '-m', 'Merge the parallel port', 'parallel');
    const mergedReview = review(base);
    expect(mergedReview.exitCode, mergedReview.stderr.toString()).toBe(0);
    write(cliProtocol, 'const NEW_FIELD: &str = "new";\n');
    commit('Change the Rust wire shape');
    expect(review(base).stderr.toString()).toContain('Wire-defining files changed');
    write(rustProtocol, 'pub const EXECUTOR_PROTOCOL_REVISION: u32 = 72;\n');
    commit('Change Rust revision only');
    expect(review('HEAD^').stderr.toString()).toContain('Rust protocol revision 72 differs from TypeScript revision 71');
    git('reset', '--soft', activation);
    rmSync(join(directory, originalProtocol));
    commit('Lift and bump the protocol');
    expect(review(base).exitCode).toBe(0);
    write(cliProtocol, 'const NEW_FIELD: &str = "new"; // comment\n');
    commit('Comment only\n\nProtocol-Unchanged: The wire representation is unchanged.');
    expect(review(base).exitCode).toBe(0);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
}, 20_000);

test('wire review covers both historical missed protocol bumps', () => {
  for (const [before, files] of [
    [2, ['contract/chat-types.ts', 'contract/transcript-seed.ts']],
    [26, ['contract/agents.ts', 'server-agents/interface/src/contracts/services.ts']],
  ]) expect(protocolReviewProblem({ files, before, after: before, message: 'New capability' })).not.toBeNull();
});

test('split link modules require a revision bump or a trailer but test modules do not', () => {
  for (const path of ['rpc/codec.rs', 'websocket_link/handshake.rs']) {
    for (const root of ['crates', 'rust']) {
      const file = `${root}/garcon-link/src/${path}`;
      const input = { files: [file], before: 73, after: 73, message: 'Split link internals' };
      expect(protocolReviewProblem(input), file).toContain(file);
      expect(protocolReviewProblem({ ...input, after: 74 }), file).toBeNull();
      expect(protocolReviewProblem({ ...input, message: 'Protocol-Unchanged: Only relocates the existing wire codec.' }), file).toBeNull();
    }
  }
  for (const path of ['rpc/tests.rs', 'websocket_link/tests/session_setup.rs']) {
    expect(requiresProtocolReview(`crates/garcon-link/src/${path}`)).toBe(false);
  }
});

test('guards the executor disconnect wire source without guarding its siblings', () => {
  const file = 'crates/garcon-interface/src/errors/executor_disconnect.rs';
  const input = { files: [file], before: 80, after: 80, message: 'Move executor disconnect errors' };
  expect(protocolReviewProblem(input)).toContain(file);
  expect(protocolReviewProblem({ ...input, after: 81 })).toBeNull();
  expect(protocolReviewProblem({
    ...input,
    message: 'Move executor disconnect errors\n\nProtocol-Unchanged: Only moves the existing disconnect error helpers.',
  })).toBeNull();
  expect(requiresProtocolReview(file, false)).toBe(false);
  for (const other of [
    'crates/garcon-interface/src/errors/unrelated.rs',
    'crates/garcon-interface/src/lib.rs',
    'crates/garcon-interface/src/testing/conformance.rs',
    'crates/garcon-link/src/rpc/tests.rs',
  ]) {
    expect(protocolReviewProblem({ ...input, files: [other] }), other).toBeNull();
  }
});

test('a bump or a substantive unchanged declaration records the review', () => {
  const input = { files: ['contract/chat-types.ts'], before: 44, after: 44, message: 'Refactor' };
  expect(protocolReviewProblem({ ...input, after: 45 })).toBeNull();
  expect(protocolReviewProblem({ ...input, message: 'Refactor\n\nProtocol-Unchanged: Moves helpers without changing payloads.' })).toBeNull();
  expect(protocolReviewProblem({ ...input, message: 'Protocol-Unchanged:' })).not.toBeNull();
  expect(protocolReviewProblem({ ...input, after: 43 })).not.toBeNull();
  expect(protocolReviewProblem({ ...input, files: ['web/src/lib/components/Example.svelte'] })).toBeNull();
});

test('recognizes protocol, routing, framing and derived interface contracts without all common sources', () => {
  for (const file of ['server/remote/transport/cli-protocol.ts', 'server/remote/transport/rpc-routing.ts',
    'server/remote/transport/websocket-link.ts', 'server-agents/interface/src/contracts/services.ts',
    'server/remote/transport/link-handshake.ts', 'server/remote/transport/rpc-lane.ts',
    'server/remote/transport/rpc.ts', 'server-agents/interface/src/errors.ts',
    'contract/user-message-presentation.ts', 'contract/transcript-notice-details.ts', 'contract/chat-stop.ts']) {
    expect(requiresProtocolReview(file)).toBe(true);
  }
  expect(requiresProtocolReview('contract/local-calendar.ts')).toBe(false);
  expect(protocolRevision('export const EXECUTOR_PROTOCOL_REVISION = 44;')).toBe(44);
  expect(() => protocolRevision('const revision = 44')).toThrow();
});


test('a declaration recorded after publication names one full commit and gives a substantive reason', () => {
  for (const [commit, reason] of Object.entries(reviewedAfterPublication)) {
    expect(commit).toMatch(/^[0-9a-f]{40}$/);
    expect(reason.length).toBeGreaterThanOrEqual(40);
  }
});

test('a recorded declaration replaces only the missing trailer', () => {
  const [commit] = Object.keys(reviewedAfterPublication);
  const files = ['rust/garcon-contract/src/git.rs'];
  const message = ['Add a test', recordedDeclaration(commit)].join('\n');
  expect(protocolReviewProblem({ files, before: 44, after: 44, message: 'Add a test' })).toContain('Wire-defining files changed');
  expect(protocolReviewProblem({ files, before: 44, after: 44, message })).toBeNull();
  expect(protocolReviewProblem({ files, before: 44, after: 43, message })).toBe('Executor protocol revision must not decrease');
  expect(recordedDeclaration('0'.repeat(40))).toBe('');
});
