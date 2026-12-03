import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import ts from 'typescript';
import { rejectionOf, throwingRejectionOf } from '../../integration-tests/support/promise-assertions.ts';

const root = resolve(import.meta.dir, '../..');

test('integration assertions await IO outside Bun promise matchers', () => {
  const violations = [];
  const patterns = ['integration-tests/{tests,support}/**/*.ts', 'server/legacy/server-agents/shell/src/__tests__/*.test.ts'];
  const files = patterns.flatMap(pattern => [...new Bun.Glob(pattern).scanSync(root)]);
  for (const file of files) {
    const tree = ts.createSourceFile(file, readFileSync(resolve(root, file), 'utf8'), ts.ScriptTarget.Latest, true);
    const visit = (node) => {
      if (ts.isPropertyAccessExpression(node) && ['resolves', 'rejects'].includes(node.name.text)) {
        const { line } = tree.getLineAndCharacterOfPosition(node.getStart(tree));
        violations.push(`${file}:${line + 1}: await IO before asserting; use rejectionOf for failures`);
      }
      ts.forEachChild(node, visit);
    };
    visit(tree);
  }
  expect(violations).toEqual([]);
});

function equalPageWaitReferences(file, contents) {
  const violations = [];
  const tree = ts.createSourceFile(file, contents, ts.ScriptTarget.Latest, true);
  const visit = (node) => {
    if ((ts.isIdentifier(node) || ts.isStringLiteralLike(node)) && node.text === 'reloadUntilNativeStableAfterPrompt') {
      const { line } = tree.getLineAndCharacterOfPosition(node.getStart(tree));
      violations.push(`${file}:${line + 1}: wait for the exact required native rows or provider state`);
    }
    ts.forEachChild(node, visit);
  };
  visit(tree);
  return violations;
}

function expectNoEqualPageWaits(patterns) {
  const violations = patterns.flatMap(pattern => {
    const files = [...new Bun.Glob(pattern).scanSync(root)];
    expect(files.length).toBeGreaterThan(0);
    return files.flatMap(file => equalPageWaitReferences(file, readFileSync(resolve(root, file), 'utf8')));
  });
  expect(violations).toEqual([]);
}

test('[TLV5-OBS.04-CLAUDE-STATIC-01] Pinned Claude suites do not infer native history quiescence from equal pages', () => {
  expectNoEqualPageWaits([
    'integration-tests/tests/server/claude-scripted-*.test.ts',
    'integration-tests/tests/server/{claude-codex-handoff,executor-cli,executor-scripted-*-reconnect,garcon-cli-export,preambles-scripted-boundaries,scripted-*}.test.ts',
    'integration-tests/tests/chromium/{fork-consent,queued-composer-steer,transcript-virtualization}.test.ts',
    'integration-tests/support/{scripted-claude,fake-claude-model,claude-session-start-gate,reused-permission-claude-proxy}.ts',
  ]);
});

test('[TLV5-OBS.04-CODEX-STATIC-01] Codex suites do not infer native history quiescence from equal pages', () => {
  expectNoEqualPageWaits([
    'integration-tests/tests/server/codex-*.test.ts',
    'integration-tests/tests/live/codex/**/*.test.ts',
    'integration-tests/tests/chromium/codex-*.test.ts',
    'integration-tests/tests/server/preambles-scripted-boundaries.test.ts',
    'integration-tests/support/{live,scripted}-codex*.ts',
  ]);
});

test('[TLV5-OBS.04-CORE-STATIC-01] ledger release suites wait for explicit transcript evidence', () => {
  expectNoEqualPageWaits([
    'integration-tests/tests/server/chat-activity-recovery.test.ts',
    'integration-tests/tests/server/handoff-predecision-recovery.test.ts',
    'integration-tests/tests/server/native-transcript-reload.test.ts',
    'integration-tests/tests/server/reconnect-transcript.test.ts',
    'integration-tests/tests/server/repeated-agent-handoff.test.ts',
    'integration-tests/tests/server/transcript-corruption-isolation.test.ts',
    'integration-tests/tests/server/transcript-depth-boundary.test.ts',
    'integration-tests/tests/server/transcript-write-fence-isolation.test.ts',
  ]);
});

test('[TLV5-OBS.04-OPENCODE-STATIC-01] OpenCode release suites do not infer native history quiescence from equal pages', () => {
  expectNoEqualPageWaits([
    'integration-tests/tests/server/opencode-*.test.ts',
    'integration-tests/tests/live/opencode/**/*.test.ts',
    'integration-tests/tests/server/preambles-scripted-boundaries.test.ts',
    'integration-tests/support/scripted-opencode.ts',
  ]);
});

test('readiness guard rejects an aliased import of the equal-page helper', () => {
  expect(equalPageWaitReferences('synthetic.ts',
    'import { reloadUntilNativeStableAfterPrompt as ready } from "./live-agent.js";',
  )).toEqual(['synthetic.ts:1: wait for the exact required native rows or provider state']);
});

test('rejection helpers preserve exact values and fail on fulfillment', async () => {
  const error = new Error('synthetic rejection');
  expect(await rejectionOf(Promise.reject(error))).toBe(error);
  expect(await rejectionOf(Promise.reject(undefined))).toBeUndefined();
  expect(await throwingRejectionOf(Promise.reject(error))).toThrow(error);
  for (const helper of [rejectionOf, throwingRejectionOf]) {
    const failure = await rejectionOf(helper(Promise.resolve('unexpected success')));
    expect(failure).toBeInstanceOf(Error);
    expect(failure.message).toBe('Expected the promise to reject, but it resolved.');
  }
});

test('pending rejection assertions leave concurrent pipe readers responsive', async () => {
  // Reproduces oven-sh/bun#32233 when rejectionOf is replaced with a pending .rejects matcher.
  let asserted = false;
  const expected = Array.from({ length: 34 }, (_, index) => `synthetic-${index}`);
  const commands = expected.map((output) => Bun.$`printf %s ${output}`.quiet());
  const assertions = commands.map(async (command) => {
    await command;
    if (asserted) return;
    asserted = true;
    const error = new Error('synthetic rejection');
    const pending = new Promise((_, reject) => setImmediate(() => reject(error)));
    expect(await rejectionOf(pending)).toBe(error);
  });
  const results = await Promise.all(commands);
  await Promise.all(assertions);
  expect(asserted).toBe(true);
  expect(results.map(result => result.stdout.toString())).toEqual(expected);
});
