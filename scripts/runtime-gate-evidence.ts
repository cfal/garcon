import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { array, parseJson, readBytes, record, runGateCli } from './storage-gate-validation.js';
import { scoreLedgerLifecycleReport } from './storage-serving-gate.js';
import { ledgerLifecycleInventory, verifyStorageReportInventory,
  type LedgerLifecycleInventory } from './storage-serving-inventory.js';

export { verifyStorageReportInventory } from './storage-serving-inventory.js';

const platforms = ['linux', 'windows'] as const;
type Platform = typeof platforms[number];
type ReportPin = { reportSha256: string; binarySha256: string };
type Attempt = { runId: number; artifactId: number; archiveSha256: string; retryOf?: number } &
  ({ result: 'complete' } & ReportPin | { result: 'failed' });
type Milestone = { commitSha: string | null; hosted: Record<Platform, Attempt[]>; buildHostLinux?: ReportPin; integratedStoragePaths?: string[] };
export type MilestoneIndex = { schemaVersion: 1; milestones: Record<string, Milestone> };

function readMilestoneIndex(input: unknown): MilestoneIndex {
  const index = record(input, 'milestone index');
  assert(index.schemaVersion === 1, 'unsupported milestone index');
  const rows = record(index.milestones, 'milestones');
  const pin = (value: unknown, path: string): ReportPin => {
    const { reportSha256, binarySha256 } = record(value, path);
    assert(typeof reportSha256 === 'string' && typeof binarySha256 === 'string', `${path}: missing report or executable digest`);
    return { reportSha256, binarySha256 };
  };
  const milestones = Object.fromEntries(Object.entries(rows).map(([name, value]) => {
    const row = record(value, name);
    const { commitSha, integratedStoragePaths, buildHostLinux } = row;
    assert(commitSha === null || typeof commitSha === 'string', `${name}: missing commit pin`);
    const hosted = record(row.hosted, `${name}/hosted`);
    exact(Object.keys(hosted), [...platforms], `${name}: missing or unknown hosted platform`);
    const attempts = (platform: Platform): Attempt[] => array(hosted[platform], `${name}/${platform}`).map((raw, i) => {
      const path = `${name}/${platform}[${i}]`;
      const entry = record(raw, path);
      const { runId, artifactId, archiveSha256, retryOf, result } = entry;
      assert(typeof runId === 'number' && typeof artifactId === 'number' && typeof archiveSha256 === 'string' &&
        (retryOf === undefined || typeof retryOf === 'number'), `${path}: malformed attempt pin`);
      assert(result === 'complete' || result === 'failed', `${path}: unknown result`);
      const base = { ...entry, runId, artifactId, archiveSha256, retryOf };
      return result === 'complete' ? { ...base, result, ...pin(entry, path) } : { ...base, result };
    });
    const paths = integratedStoragePaths === undefined ? undefined : ledgerLifecycleInventory(integratedStoragePaths).integrated;
    return [name, { ...row, commitSha, hosted: { linux: attempts('linux'), windows: attempts('windows') },
      integratedStoragePaths: paths, buildHostLinux: buildHostLinux === undefined ? undefined : pin(buildHostLinux, `${name}/buildHostLinux`) }] as const;
  }));
  return { schemaVersion: 1, milestones };
}

const sha256 = (bytes: Uint8Array) => createHash('sha256').update(bytes).digest('hex');
const digest = /^[a-f0-9]{64}$/;
const positiveInteger = (value: number) => Number.isSafeInteger(value) && value > 0;
const exact = (actual: unknown[], expected: string[], what: string) =>
  assert.deepEqual(actual.sort(), expected.sort(), what);

function verifyReport(bytes: Uint8Array, pin: ReportPin, commit: string, platform: Platform, inventory?: LedgerLifecycleInventory) {
  assert(digest.test(pin.reportSha256) && digest.test(pin.binarySha256), 'invalid storage report pin');
  assert.equal(sha256(bytes), pin.reportSha256, 'storage report digest mismatch');
  const report = record(parseJson(bytes, `${platform} storage report`), 'storage report');
  const metadata = record(report.metadata, 'metadata');
  assert.equal(metadata.commitSha, commit, 'storage report commit mismatch');
  assert.equal(metadata.os, platform, 'storage report platform mismatch');
  assert.equal(metadata.binarySha256, pin.binarySha256, 'executable digest mismatch');
  const measurements = verifyStorageReportInventory(report, inventory);
  const lifecycleScore = inventory && scoreLedgerLifecycleReport(report, platform, inventory);
  return { ...measurements, ...(lifecycleScore && { lifecycleScore }) };
}

export function preserveHistory(previous: MilestoneIndex, next: MilestoneIndex) {
  for (const [name, before] of Object.entries(previous.milestones)) {
    const after = next.milestones[name];
    assert(after && (!before.commitSha || before.commitSha === after.commitSha), `${name}: milestone pin rewritten`);
    assert.deepEqual(after.integratedStoragePaths, before.integratedStoragePaths, `${name}: serving inventory rewritten`);
    if (before.buildHostLinux) assert.deepEqual(after.buildHostLinux, before.buildHostLinux, `${name}: build-host pin rewritten`);
    for (const platform of platforms) assert.deepEqual(after.hosted[platform].slice(0, before.hosted[platform].length),
      before.hosted[platform], `${name}/${platform}: prior attempts rewritten or deleted`);
  }
}

export function collect(index: MilestoneIndex, readArtifact: (attempt: Attempt) => Uint8Array, buildHostReport?: Uint8Array) {
  assert(index.schemaVersion === 1 && Object.keys(index.milestones).length > 0, 'missing or unsupported milestone index');
  const artifactIds = new Set<number>();
  let usedBuildHostReport = false;
  const milestones = Object.entries(index.milestones).map(([name, { commitSha, hosted, buildHostLinux, integratedStoragePaths }]) => {
    assert(commitSha === null || /^[a-f0-9]{40}$/.test(commitSha), `${name}: expected a full commit SHA`);
    exact(Object.keys(hosted), [...platforms], `${name}: missing or unknown hosted platform`);
    const inventory = integratedStoragePaths === undefined ? undefined : ledgerLifecycleInventory(integratedStoragePaths);
    const witnesses = platforms.map(platform => {
      const attempts = hosted[platform].map((attempt, i, history) => {
        const { runId, artifactId, archiveSha256, retryOf, result } = attempt;
        assert(commitSha && positiveInteger(runId) && positiveInteger(artifactId) && digest.test(archiveSha256) &&
          !artifactIds.has(artifactId), `${name}/${platform}: invalid artifact pin`);
        assert.equal(retryOf, history[i - 1]?.artifactId, `${name}/${platform}: retry must link to the preceding attempt`);
        artifactIds.add(artifactId);
        assert(result === 'complete' || result === 'failed', `${name}/${platform}: unknown result`);
        const bytes = readArtifact(attempt);
        return { ...attempt, ...(result === 'complete' && { measurements: verifyReport(bytes, attempt, commitSha, platform, inventory) }) };
      });
      const failed = attempts.some(a => a.result === 'failed' || a.measurements?.lifecycleScore?.lifecyclePass === false);
      return { platform, status: !attempts.length ? 'pending' : failed ? 'failed' : 'verified', attempts };
    });
    let supplemental;
    if (buildHostLinux) {
      assert(commitSha && digest.test(buildHostLinux.reportSha256) && digest.test(buildHostLinux.binarySha256), 'invalid build-host pin');
      if (buildHostReport) assert(!usedBuildHostReport, 'ambiguous build-host report');
      usedBuildHostReport ||= Boolean(buildHostReport);
      supplemental = { ...buildHostLinux, status: buildHostReport ? 'verified' : 'indexed',
        ...(buildHostReport && { measurements: verifyReport(buildHostReport, buildHostLinux, commitSha, 'linux', inventory) }) };
    }
    return { name, commitSha, witnesses, buildHostLinux: supplemental, ...(inventory && { integratedStoragePaths: inventory.integrated }) };
  });
  assert(!buildHostReport || usedBuildHostReport, 'unregistered build-host report');
  return { schemaVersion: 1, complete: milestones.every(m => m.witnesses.every(w => w.status === 'verified')), milestones };
}

function command(args: string[]) {
  const result = Bun.spawnSync(args, { timeout: 60_000, stdout: 'pipe', stderr: 'pipe' });
  if (!result.success) throw new Error(`${args[0]} failed: ${result.stderr.toString().trim()}`);
  return result.stdout;
}

function download(attempt: Attempt, repository: string) {
  const endpoint = `repos/${repository}/actions/artifacts/${attempt.artifactId}`;
  const receipt = JSON.parse(command(['gh', 'api', endpoint]).toString());
  assert(receipt.id === attempt.artifactId && receipt.workflow_run.id === attempt.runId && receipt.expired === false,
    `unexpected or expired hosted artifact ${attempt.artifactId}`);
  const zip = command(['gh', 'api', `${endpoint}/zip`]);
  assert.equal(sha256(zip), attempt.archiveSha256, `archive digest mismatch for artifact ${attempt.artifactId}`);
  if (attempt.result === 'failed') return new Uint8Array();
  const dir = mkdtempSync(join(tmpdir(), 'runtime-gate-'));
  try {
    const path = join(dir, 'evidence.zip');
    writeFileSync(path, zip);
    const sevenZip = join(process.env.ProgramFiles ?? 'C:\\Program Files', '7-Zip', '7z.exe');
    return command(process.platform === 'win32' ? [sevenZip, 'x', '-so', path, 'storage-gate.json'] :
      ['unzip', '-p', path, 'storage-gate.json']);
  } finally { rmSync(dir, { recursive: true, force: true }); }
}

if (import.meta.main) await runGateCli('runtime gate evidence', async () => {
  const args = Bun.argv.slice(2);
  const [indexPath, previousPath, buildHostPath] = args;
  const flag = args.find(arg => arg.startsWith('--'));
  assert(!flag, `unknown option ${flag}`);
  const repository = process.env.GITHUB_REPOSITORY;
  assert(indexPath && repository && args.length <= 3, 'usage: GITHUB_REPOSITORY=owner/repo bun scripts/runtime-gate-evidence.ts INDEX [PREVIOUS|-] [BUILD_HOST_REPORT]');
  const load = async (path: string) => readMilestoneIndex(parseJson(await readBytes(path), path));
  const index = await load(indexPath);
  if (previousPath && previousPath !== '-') preserveHistory(await load(previousPath), index);
  const scorecard = collect(index, attempt => download(attempt, repository), buildHostPath ? await readBytes(buildHostPath) : undefined);
  console.log(JSON.stringify(scorecard, null, 2));
  if (scorecard.milestones.some(m => m.witnesses.some(w => w.status === 'failed'))) process.exitCode = 1;
});
