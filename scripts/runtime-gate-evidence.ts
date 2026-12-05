import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { scoreLedgerLifecycleReport } from './storage-serving-gate.js';
import { baselineKinds, extendedKinds, ledgerLifecycleInventory, verifyShutdownLease,
  type LedgerLifecycleInventory } from './storage-serving-inventory.js';

const platforms = ['linux', 'windows'] as const;
type Platform = typeof platforms[number];
type ReportPin = { reportSha256: string; binarySha256: string };
type Attempt = { runId: number; artifactId: number; archiveSha256: string; retryOf?: number } &
  ({ result: 'complete' } & ReportPin | { result: 'failed' });
type Milestone = { commitSha: string | null; hosted: Record<Platform, Attempt[]>; buildHostLinux?: ReportPin; integratedStoragePaths?: string[] };
export type MilestoneIndex = { schemaVersion: 1; milestones: Record<string, Milestone> };

const sha256 = (bytes: Uint8Array) => createHash('sha256').update(bytes).digest('hex');
const digest = /^[a-f0-9]{64}$/;
const positiveInteger = (value: number) => Number.isSafeInteger(value) && value > 0;
const count = (value: unknown) => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
const size = (value: unknown, length: number): value is unknown[] => Array.isArray(value) && value.length === length;
const exact = (actual: unknown[], expected: string[], what: string) =>
  assert.deepEqual(actual.sort(), expected.sort(), what);
const probes = ['auth', 'ping', 'append'];
const rounds = [1, 8, 64].flatMap(sockets => [1, 2, 3].map(round => `${sockets}/${round}`));

function verifyReport(bytes: Uint8Array, pin: ReportPin, commit: string, platform: Platform, inventory?: LedgerLifecycleInventory) {
  assert(digest.test(pin.reportSha256) && digest.test(pin.binarySha256), 'invalid storage report pin');
  assert.equal(sha256(bytes), pin.reportSha256, 'storage report digest mismatch');
  const report = JSON.parse(new TextDecoder().decode(bytes));
  const { metadata } = report;
  assert.equal(metadata.commitSha, commit, 'storage report commit mismatch');
  assert.equal(metadata.os, platform, 'storage report platform mismatch');
  assert.equal(metadata.binarySha256, pin.binarySha256, 'executable digest mismatch');
  const measurements = verifyStorageReportInventory(report, inventory);
  const lifecycleScore = inventory && scoreLedgerLifecycleReport(report, platform, inventory);
  return { ...measurements, ...(lifecycleScore && { lifecycleScore }) };
}

export function verifyStorageReportInventory(report: ReturnType<typeof JSON.parse>, inventory?: LedgerLifecycleInventory) {
  const { metadata, complete, held_io, held_io_summary, warm_latency, warm_read, memory } = report;
  assert(report.schemaVersion === 1 && complete === true, 'incomplete or unsupported storage report');
  assert.equal(report.ledgerLifecycleGate === true, inventory !== undefined, 'wrong serving inventory for the measurement pin');
  const shutdown = inventory && verifyShutdownLease(report.shutdownLease, inventory.shutdown);
  const kinds = inventory?.kinds ?? (report.extendedServingGate === true ? extendedKinds : baselineKinds);

  exact(held_io.map((trial: { kind: string; held: boolean; trial: number }) => `${trial.kind}/${trial.held}/${trial.trial}`),
    kinds.flatMap(kind => [true, false].flatMap(held => Array.from({ length: held ? 10 : 3 }, (_, i) => `${kind}/${held}/${i + 1}`))),
    'required held I/O witness missing, duplicated, or filtered');
  for (const trial of held_io) {
    assert(count(trial.enteredUs) && count(trial.releasedUs) && trial.enteredUs < trial.releasedUs && trial.sqlite?.success === true,
      'required storage barrier not witnessed');
    for (const probe of probes) {
      const samples = trial.probes?.[probe];
      assert(Array.isArray(samples) && samples.length === 24 && samples.every(sample =>
        count(sample?.scheduledUs) && typeof sample.timedOut === 'boolean' && typeof sample.refused === 'boolean' &&
        (sample.timedOut ? sample.observedLatencyUs === null : count(sample.observedLatencyUs))),
      `missing or malformed ${trial.kind}/${probe} sample set`);
    }
  }
  exact(held_io_summary.flatMap((summary: { kind: string; cells: { held: boolean; trials: number }[] }) =>
    summary.cells.map(cell => `${summary.kind}/${cell.held}/${cell.trials}`)),
  kinds.flatMap(kind => [`${kind}/true/10`, `${kind}/false/3`]), 'held I/O summary inventory mismatch');
  exact(warm_latency.map((round: { sockets: number; round: number }) => `${round.sockets}/${round.round}`), rounds, 'warm latency rounds missing');
  for (const round of warm_latency) {
    const rows = round.sockets === 64 ? 1000 : 2000;
    assert(round.rows === rows && round.socketDeliveries === rows * round.sockets &&
      size(round.samplesUs, rows) && round.samplesUs.every(sample => size(sample, 4) && sample.every(count)),
    'missing warm latency sample set');
  }
  assert(size(warm_read?.samplesUs, 1000) && warm_read.samplesUs.every(count), 'missing warm read sample set');
  assert(memory?.unit === 'bytes' && positiveInteger(memory.idleAfterWarmup?.rssBytes) &&
    positiveInteger(memory.loadedPeakRssBytes), 'missing storage memory samples');
  return { metadata, heldIo: held_io_summary, ...(shutdown && { shutdown }),
    warmLatency: warm_latency.map(({ samplesUs: _, ...round }: Record<string, unknown>) => round),
    warmRead: warm_read.summary, memory };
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

if (import.meta.main) {
  const [indexPath, previousPath, buildHostPath] = Bun.argv.slice(2);
  const repository = process.env.GITHUB_REPOSITORY;
  assert(indexPath && repository, 'usage: GITHUB_REPOSITORY=owner/repo bun scripts/runtime-gate-evidence.ts INDEX [PREVIOUS|-] [BUILD_HOST_REPORT]');
  const index: MilestoneIndex = await Bun.file(indexPath).json();
  if (previousPath && previousPath !== '-') preserveHistory(await Bun.file(previousPath).json(), index);
  const scorecard = collect(index, attempt => download(attempt, repository), buildHostPath ? await Bun.file(buildHostPath).bytes() : undefined);
  console.log(JSON.stringify(scorecard, null, 2));
  if (scorecard.milestones.some(m => m.witnesses.some(w => w.status === 'failed'))) process.exitCode = 1;
}
