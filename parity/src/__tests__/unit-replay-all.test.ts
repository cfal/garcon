import { afterEach, expect, test } from 'bun:test';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, rename, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { writeCases } from '../unit/cases.js';
import { unitCli } from '../unit/cli.js';
import { replayAllUnits } from '../unit/replay-all.js';

const first = 'crates/example/tests/cases/first';
const second = 'crates/example/tests/cases/nested/second';
const source = 'contract/reference.ts';
const directories: string[] = [];

afterEach(async () => {
  await Promise.all(directories.splice(0).map(directory => rm(directory, { recursive: true, force: true })));
});

function git(root: string, ...args: string[]): string {
  return execFileSync('git', ['-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', ...args], {
    cwd: root, encoding: 'utf8',
  }).trim();
}

function commit(root: string): string {
  git(root, 'add', '-A');
  git(root, 'commit', '--no-gpg-sign', '-qm', 'fixture');
  return git(root, 'rev-parse', 'HEAD');
}

const manifest = {
  module: source, tests: [], inputs: null, guards: [], jsonArguments: [], bunVersion: Bun.version, notCaptured: [],
};
const answer = { id: 'answer#0', fn: 'answer', args: [], result: 7, origin: 'test' };

async function fixture(): Promise<{ root: string; base: string }> {
  const root = await mkdtemp(join(tmpdir(), 'garcon-original-replay-'));
  directories.push(root);
  git(root, 'init', '-q');
  await mkdir(join(root, 'contract'));
  await writeFile(join(root, source), 'export function answer() { return 7; }\n');
  await writeCases(join(root, first), [answer], manifest);
  return { root, base: commit(root) };
}

test('replays both the base corpus and a newly added corpus', async () => {
  const { root, base } = await fixture();
  await writeCases(join(root, second), [answer], manifest);
  commit(root);
  expect(await replayAllUnits(root, base)).toEqual({
    summary: 'Original unit replay: 2/2 corpora, 2/2 cases matched', failures: [],
  });
});

test('the baseline corpus is the same recording after the layout move', async () => {
  const { root } = await fixture();
  await mkdir(join(root, 'server'));
  await rename(join(root, 'crates'), join(root, 'server/crates'));
  const base = commit(root);
  await rename(join(root, 'server/crates'), join(root, 'crates'));
  await writeCases(join(root, second), [answer], manifest);
  commit(root);
  expect(await replayAllUnits(root, base)).toEqual({
    summary: 'Original unit replay: 2/2 corpora, 2/2 cases matched', failures: [],
  });
});

test('a deleted nested corpus still fails after the layout move', async () => {
  const { root } = await fixture();
  await writeCases(join(root, second), [answer], manifest);
  await mkdir(join(root, 'server'));
  await rename(join(root, 'crates'), join(root, 'server/crates'));
  const base = commit(root);
  await rename(join(root, 'server/crates'), join(root, 'crates'));
  await rm(join(root, first), { recursive: true });
  commit(root);
  expect(await replayAllUnits(root, base)).toEqual({
    summary: 'Original unit replay: 1/2 corpora, 1/1 cases matched',
    failures: [`server/${first}: missing from HEAD: cases.jsonl, manifest.json`],
  });
});

test('the gate exits nonzero for a planted mismatch in common code', async () => {
  const { root, base } = await fixture();
  await mkdir(join(root, '.github/workflows'), { recursive: true });
  await writeFile(join(root, '.github/workflows/rust-parity.yml'), `bun-version: ${Bun.version}\n`);
  expect(await unitCli(['replay-all', base], root)).toBe(0);
  await writeFile(join(root, source), 'export function answer() { return 8; }\n');
  commit(root);
  expect(await unitCli(['replay-all', base], root)).toBe(1);
});

test('a vanished directory fails whether it is missing on disk or deleted in HEAD', async () => {
  const { root } = await fixture();
  await writeCases(join(root, second), [answer], manifest);
  const base = commit(root);
  await rm(join(root, first), { recursive: true });
  const absent = await replayAllUnits(root, base);
  expect(absent.summary).toBe('Original unit replay: 1/2 corpora, 1/1 cases matched');
  expect(absent.failures).toEqual([expect.stringContaining(`${first}/cases.jsonl not found`)]);
  commit(root);
  expect(await replayAllUnits(root, base)).toEqual({
    summary: absent.summary, failures: [`${first}: missing from HEAD: cases.jsonl, manifest.json`],
  });
});

test('empty and incomplete recordings cannot pass as skipped corpora', async () => {
  const { root, base } = await fixture();
  await writeCases(join(root, first), [], manifest);
  await writeCases(join(root, second), [answer], manifest);
  await rm(join(root, second, 'cases.jsonl'));
  commit(root);
  expect(await replayAllUnits(root, base)).toEqual({
    summary: 'Original unit replay: 0/2 corpora, 0/0 cases matched',
    failures: [`${first}: no cases replayed`, `${second}: missing from HEAD: cases.jsonl`],
  });
});
