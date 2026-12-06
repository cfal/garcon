import assert from 'node:assert/strict';
import { array, flag, parseJson, readBytes, record, runGateCli, type RecordValue } from './storage-gate-validation.js';
import { baselineKinds, extendedKinds, ledgerLifecycleInventory, lifecycleHoldKind, lifecycleVariants, readServingHold, verifyBoundedScan,
  verifyBoundedScanRejections, verifyOptionAWarmWriter, verifyOptionAWarmWriterReport, verifyShutdownLease, verifyStorageReportInventory,
  type LedgerLifecycleInventory } from './storage-serving-inventory.js';

const platforms = ['linux', 'windows'] as const;
const inlineKinds = extendedKinds.filter(kind => kind !== 'warm_writer');
const isStockWriterCell = (cell: { kind: string; held: boolean }) => cell.kind === 'warm_writer' && cell.held;
const stockWriterSettings = (writer: RecordValue) => writer.journalMode === 'wal' && writer.synchronous === 1 &&
  writer.busyTimeoutMs === 5000 && writer.autoCheckpointPages === 1000;
const families = ['auth', 'ping', 'append'] as const;
const sampleCount = 24;
const tickUs = 50_000;
const timeoutUs = 5_000_000;
const p99LimitUs = 25_000;

const integer = (value: unknown, path: string): number => {
  assert(typeof value === 'number' && Number.isSafeInteger(value) && value >= 0, `${path}: invalid count or timestamp`);
  return value;
};
const nullableInteger = (value: unknown, path: string) => value === null ? null : integer(value, path);

const keys = (values: unknown[], expected: string[], path: string) =>
  assert.deepEqual([...values].sort(), [...expected].sort(), `${path}: missing, extra, or duplicate entries`);

function latency(values: (number | null)[]) {
  const completed = values.filter(value => value !== null).sort((left, right) => left - right);
  const q = (permille: number) => completed[Math.ceil(values.length * permille / 1000) - 1] ?? null;
  return { samples: values.length, p50Us: q(500), p95Us: q(950), p99Us: q(990), p999Us: q(999),
    maxUs: q(1000), maxCompletedUs: completed.at(-1) ?? null };
}

function totals(samples: ReturnType<typeof scoreSamples>) {
  return { beforeRelease: samples.filter(sample => sample.before).length,
    afterRelease: samples.filter(sample => sample.progress !== null && !sample.before).length,
    refusals: samples.filter(sample => sample.refused).length,
    timeouts: samples.filter(sample => sample.timedOut).length };
}

function scoreSamples(values: unknown, family: string, entry: number, release: number, committedOrdinals: Set<number> | null, path: string) {
  const raw = array(values, path);
  assert.equal(raw.length, sampleCount, `${path}: wrong scheduled sample count`);
  return raw.map((value, index) => {
    const label = `${path}[${index}]`;
    const sample = record(value, label);
    const scheduled = integer(sample.scheduledUs, `${label}/scheduledUs`);
    const sent = integer(sample.sentUs, `${label}/sentUs`);
    const completed = nullableInteger(sample.completedUs, `${label}/completedUs`);
    let firstResponse = completed;
    assert.equal(scheduled, entry + index * tickUs, `${label}: wrong or duplicate scheduled position`);
    assert(sent >= scheduled && (completed === null || completed >= sent), `${label}: noncausal timestamps`);
    const refused = flag(sample.refused, `${label}/refused`);
    assert(!refused || (family === 'append' && completed !== null), `${label}: refusal without an append reply`);
    if (committedOrdinals) {
      if (family === 'append' && !refused && completed !== null) {
        const witness = record(sample.appendWitness, `${label}/appendWitness`);
        const ordinal = integer(witness.ordinal, `${label}/ordinal`);
        assert(ordinal > 0 && !committedOrdinals.has(ordinal), `${label}: missing or reused committed ordinal for the healthy view`);
        committedOrdinals.add(ordinal);
        const http = integer(witness.httpUs, `${label}/httpUs`);
        const socket = integer(witness.socketUs, `${label}/socketUs`);
        const durable = integer(witness.durableUs, `${label}/durableUs`);
        assert(http >= sent && socket >= sent && durable >= socket && completed === Math.max(http, durable),
          `${label}: append completion does not include the HTTP reply, socket payload and durable read`);
        firstResponse = Math.min(http, socket);
      } else {
        assert(sample.appendWitness === null, `${label}: unexpected append witness`);
      }
    }
    const onTime = completed !== null && completed - scheduled <= timeoutUs;
    const timedOut = !refused && !onTime;
    assert.equal(sample.timedOut, timedOut, `${label}: inconsistent timeout verdict`);
    const observed = nullableInteger(sample.observedLatencyUs, `${label}/observedLatencyUs`);
    // Historical captures rounded a duration and its two timestamps separately.
    assert(onTime ? observed !== null && Math.abs(observed - (completed! - scheduled)) <= Number(committedOrdinals === null) : observed === null,
      `${label}: observed latency disagrees with timestamps`);
    const progress = refused ? null : observed;
    assert.equal(sample.progressLatencyUs, progress, `${label}: inconsistent progress latency`);
    return { before: progress !== null && completed! >= entry && completed! < release, progress, observed, refused, timedOut,
      sent, firstResponse, lastUs: completed ?? sent };
  });
}

function matches(raw: unknown, computed: RecordValue, path: string) {
  const reported = record(raw, path);
  for (const [key, value] of Object.entries(computed)) {
    assert.deepEqual(reported[key], value, `${path}/${key}: reported verdict disagrees with raw observations`);
  }
}

function scoreReport(input: unknown, platform: typeof platforms[number], historical: boolean, inline: string | null,
  lifecycle: LedgerLifecycleInventory | undefined) {
  const report = record(input, platform);
  const metadata = record(report.metadata, `${platform}/metadata`);
  assert(report.schemaVersion === 1 && report.complete === true, `${platform}: incomplete or unsupported capture`);
  assert(metadata.os === platform, `${platform}: wrong platform`);
  assert(typeof metadata.commitSha === 'string' && /^[0-9a-f]{40}$/.test(metadata.commitSha), `${platform}: missing commit identity`);
  assert(typeof metadata.binarySha256 === 'string' && /^[0-9a-f]{64}$/.test(metadata.binarySha256), `${platform}: missing executable identity`);
  assert.equal(metadata.sqliteDurability, 'WAL/NORMAL', `${platform}: wrong durability for the serving gate`);
  if (!historical) {
    assert.equal(report.releaseBoundary, 'before-unlock', `${platform}: no pre-unlock release stamp`);
    assert.equal(report.inlineControl ?? null, inline, `${platform}: wrong inline control`);
    const healthy = record(report.healthyProbe, `${platform}/healthyProbe`);
    assert(typeof healthy.chatId === 'string' && healthy.chatId.length > 0 &&
      typeof healthy.viewId === 'string' && healthy.viewId.length > 0, `${platform}: missing healthy chat/view identity`);
  }
  assert.equal(report.ledgerLifecycleGate === true, lifecycle !== undefined, `${platform}: wrong serving inventory`);
  const optionA = verifyOptionAWarmWriterReport(report, lifecycle);
  const shutdown = lifecycle && verifyShutdownLease(report.shutdownLease, lifecycle.shutdown);
  const kinds = lifecycle?.kinds ?? (historical ? baselineKinds : extendedKinds);
  const boundedScanRejections = lifecycle?.kinds.includes('rows_after') ? verifyBoundedScanRejections(report.boundedScanRejections) : undefined;

  const trials = array(report.held_io, `${platform}/held_io`).map((raw, index) => {
    const path = `${platform}/held_io[${index}]`;
    const trial = record(raw, path);
    assert(kinds.some(kind => kind === trial.kind), `${path}: unknown trial kind`);
    const held = flag(trial.held, `${path}/held`);
    const id = integer(trial.trial, `${path}/trial`);
    assert(id >= 1 && id <= (held ? 10 : 3), `${path}: invalid trial id`);
    return { raw: trial, kind: trial.kind, held, id };
  });
  keys(trials.map(trial => `${trial.kind}/${trial.held}/${trial.id}`), kinds.flatMap(kind =>
    [true, false].flatMap(held => Array.from({ length: held ? 10 : 3 }, (_, i) => `${kind}/${held}/${i + 1}`))), `${platform}/trials`);
  const summaries = array(report.held_io_summary, `${platform}/held_io_summary`).map(raw => record(raw, platform));
  keys(summaries.map(cell => cell.kind), [...kinds], `${platform}/summary kinds`);
  const committedOrdinals = historical ? null : new Set<number>();
  const windows = new Map<RecordValue, { entry: number; end: number }>();

  const cells = kinds.flatMap(kind => {
    const summariesForKind = array(summaries.find(summary => summary.kind === kind)!.cells, `${platform}/${kind}/summary cells`)
      .map((value, i) => {
        const label = `${platform}/${kind}/summary cells[${i}]`;
        const cell = record(value, label);
        flag(cell.held, `${label}/held`);
        return cell;
      });
    keys(summariesForKind.map(cell => String(cell.held)), ['true', 'false'], `${platform}/${kind}/summary cells`);
    return [true, false].map(held => {
      const path = `${platform}/${kind}/${held ? 'held' : 'unlocked'}`;
      const cellSummary = summariesForKind.find(cell => cell.held === held)!;
      const cellTrials = trials.filter(trial => trial.kind === kind && trial.held === held);
      assert.equal(cellTrials.length, held ? 10 : 3, `${path}: missing scored trials`);
      assert.equal(cellSummary.trials, cellTrials.length, `${path}: wrong summary trial count`);
      const reports = record(cellSummary.probes, `${path}/reported probes`);
      keys(Object.keys(reports), [...families], path);
      const inlineBaseline = lifecycle?.expectedInline.includes(kind) === true;
      const managedWriter = lifecycle !== undefined && kind === 'warm_writer';
      const optionAWarmWriter = optionA && managedWriter;
      const stockWriterLock = !optionA && isStockWriterCell({ kind, held });
      const boundedScan = lifecycle !== undefined && kind === 'rows_after';
      const variants = lifecycleVariants(kind, lifecycle);
      if (variants) {
        const observed = cellTrials.map(({ raw, id }) => {
          assert(typeof raw.variant === 'string' && Object.hasOwn(variants.holds, raw.variant), `${path}/${id}: invalid hold variant`);
          return raw.variant;
        });
        keys([...new Set(observed)], Object.keys(variants.holds), `${path}/hold variants`);
      }
      const trialScores = cellTrials.map(({ raw: trial, id }) => {
        const label = `${path}/${id}`;
        const entry = integer(trial.enteredUs, `${label}/enteredUs`);
        const release = integer(trial.releasedUs, `${label}/releasedUs`);
        assert(release - entry >= tickUs * sampleCount, `${label}: hold window did not cover the schedule`);
        const unlocked = historical ? release : integer(trial.unlockCompletedUs, `${label}/unlockCompletedUs`);
        assert(unlocked >= release, `${label}: release stamped after unlock`);
        const hold = readServingHold(trial, kind, lifecycle, label);
        const completed = integer(hold.completedUs, `${label}/hold/completedUs`);
        const variant = variants && typeof trial.variant === 'string' ? trial.variant : undefined;
        const operation = variant && variants ? variants.holds[variant] : lifecycleHoldKind(kind, lifecycle);
        const selectedInline = held && kind === inline && (!variants || operation === variants.inverseHold);
        const writerVerified = optionAWarmWriter ? verifyOptionAWarmWriter(trial, hold, held, selectedInline, entry, release, label) : completed;
        if (!optionAWarmWriter) {
          assert(hold.success === true && hold.kind === operation && hold.enteredUs === entry &&
            completed >= (held ? release : entry), `${label}: required ${operation} operation did not settle`);
        }
        const enteredOnLoop = boundedScan ? verifyBoundedScan(hold, entry, release, held, `${label}/boundedScan`)
          : !historical && flag(hold.enteredOnLoop, `${label}/sqlite/enteredOnLoop`);
        const forcedInline = !boundedScan && !historical && flag(hold.forcedInline, `${label}/sqlite/forcedInline`);
        assert(!forcedInline || (enteredOnLoop && selectedInline), `${label}: contradictory inline dispatch receipt`);
        const wrongThread = inlineBaseline || managedWriter || boundedScan ? !enteredOnLoop : enteredOnLoop && kind !== 'warm_writer' && !forcedInline;
        const matchedWriterSettings = (!optionA && managedWriter) || stockWriterLock
          ? stockWriterSettings(record(trial.writerSettings, `${label}/writerSettings`)) : true;
        const samples = record(trial.probes, `${label}/probes`);
        const claimed = record(trial.counts, `${label}/counts`);
        keys(Object.keys(samples), [...families], label);
        keys(Object.keys(claimed), [...families], label);
        const probes = families.map(family => {
          const raw = scoreSamples(samples[family], family, entry, release, committedOrdinals, `${label}/${family}`);
          const counts = totals(raw);
          matches(claimed[family], counts, `${label}/${family}`);
          return { family, raw, counts };
        });
        const stalls = array(trial.stalls, `${label}/stalls`).map(value => {
          const stall = record(value, `${label}/stall`);
          const atUs = integer(stall.atUs, `${label}/stall/atUs`);
          const line = stall.line;
          assert(atUs >= entry && typeof line === 'string' && /^Event loop stalled, stallMs: (\d+)/.test(line),
            `${label}: invalid loop warning`);
          return { atUs, line };
        });
        let end = Math.max(unlocked, writerVerified, ...probes.flatMap(probe => probe.raw.map(sample => sample.lastUs)),
          ...stalls.map(stall => stall.atUs));
        const blockedWithRecovery = probes.every(probe =>
          probe.counts.afterRelease === sampleCount &&
          probe.raw.every(sample => sample.sent >= entry && sample.sent < release &&
            sample.firstResponse !== null && sample.firstResponse >= release));
        let stockWriterWait = false;
        if (stockWriterLock) {
          const lock = record(trial.warmWriterLock, `${label}/warmWriterLock`);
          const acquired = integer(lock.acquiredUs, `${label}/warmWriterLock/acquiredUs`);
          const verified = integer(lock.verifiedUs, `${label}/warmWriterLock/verifiedUs`);
          assert(lock.mode === 'begin_immediate' && acquired <= entry && verified >= completed && lock.committedOrdinal === 2,
            `${label}: competing writer did not acquire the lock and verify the eventual append`);
          end = Math.max(end, verified);
          stockWriterWait = enteredOnLoop && matchedWriterSettings && blockedWithRecovery;
        }
        windows.set(trial, { entry, end });
        const inlineBlock = enteredOnLoop && blockedWithRecovery;
        const healthy = stalls.length === 0 && !wrongThread && matchedWriterSettings && probes.every(probe =>
          probe.counts.beforeRelease > 0 && probe.raw.every(sample => sample.progress !== null && sample.progress < p99LimitUs));
        return { trial: id, variant, probes, stalls, enteredOnLoop, forcedInline, wrongThread, matchedWriterSettings,
          inlineBlock, selectedInline, stockWriterWait, healthy };
      });
      const probes = families.map(family => {
        const perTrial = trialScores.flatMap(trial => trial.probes.filter(probe => probe.family === family)
          .map(probe => ({ trial: trial.trial, ...probe })));
        const raw = perTrial.flatMap(trial => trial.raw);
        const totalsForFamily = totals(raw);
        const duration = latency(raw.map(sample => sample.progress));
        const observed = { ...latency(raw.map(sample => sample.observed)), timeouts: raw.filter(sample => sample.observed === null).length };
        const meets25MsP99 = totalsForFamily.refusals === 0 && totalsForFamily.timeouts === 0 &&
          duration.p99Us !== null && duration.p99Us < p99LimitUs;
        const reported = record(reports[family], `${path}/${family}/summary`);
        matches(reported, { ...duration, ...totalsForFamily, meets25MsP99 }, `${path}/${family}`);
        matches(reported.observedIncludingRefusals, observed, `${path}/${family}/observedIncludingRefusals`);
        const missingBeforeRelease = perTrial.filter(trial => trial.counts.beforeRelease === 0).map(trial => trial.trial);
        const trials = perTrial.map(({ trial, counts, raw }) => {
          const duration = latency(raw.map(sample => sample.progress));
          return { trial, ...counts, ...duration, meets25MsP99: duration.p99Us !== null && duration.p99Us < p99LimitUs };
        });
        const slowTrials = trials.filter(trial => !trial.meets25MsP99).map(trial => trial.trial);
        return { family, ...duration, ...totalsForFamily, missingBeforeRelease,
          trials, slowTrials, pass: meets25MsP99 && missingBeforeRelease.length === 0 && slowTrials.length === 0 };
      });
      const stalls = trialScores.flatMap(trial => trial.stalls.map(stall => ({ trial: trial.trial, ...stall })));
      const inlineTrials = trialScores.filter(trial => trial.enteredOnLoop).map(trial => trial.trial);
      const forcedInlineTrials = trialScores.filter(trial => trial.forcedInline).map(trial => trial.trial);
      const wrongThreadTrials = trialScores.filter(trial => trial.wrongThread).map(trial => trial.trial);
      const inlineBlockTrials = trialScores.filter(trial => trial.forcedInline && trial.inlineBlock).map(trial => trial.trial);
      const stockWriterWaitTrials = trialScores.filter(trial => trial.stockWriterWait).map(trial => trial.trial);
      const wrongWriterSettingsTrials = trialScores.filter(trial => !trial.matchedWriterSettings).map(trial => trial.trial);
      const pass = stalls.length === 0 && wrongThreadTrials.length === 0 && wrongWriterSettingsTrials.length === 0 && probes.every(probe => probe.pass);
      const expectedRed = stockWriterLock ? 'stock-writer-lock'
        : held && inlineBaseline ? 'inline-baseline' : null;
      const accepted = expectedRed === 'stock-writer-lock' ? !pass && stockWriterWaitTrials.length === 10
        : expectedRed === 'inline-baseline' ? !pass && trialScores.every(trial => trial.inlineBlock && !trial.forcedInline)
        : pass;
      const inlineControlVerified = !pass && inlineBlockTrials.length > 0 && trialScores.every(trial =>
        trial.selectedInline ? trial.forcedInline && trial.inlineBlock && trial.matchedWriterSettings : trial.healthy);
      return { kind, held, probes, stalls, inlineTrials, forcedInlineTrials, wrongThreadTrials, inlineBlockTrials, stockWriterWaitTrials,
        wrongWriterSettingsTrials, pass, accepted, expectedRed, inlineControlVerified,
        ...(variants && { variantTrials: Object.fromEntries(Object.keys(variants.holds).map(variant =>
          [variant, trialScores.filter(trial => trial.variant === variant).map(trial => trial.trial)])) }) };
    });
  });
  let previousEnd = 0;
  for (const trial of trials) {
    const { entry, end } = windows.get(trial.raw)!;
    assert(entry >= previousEnd, `${platform}/${trial.kind}/${trial.held}/${trial.id}: overlapping or recycled trial window`);
    previousEnd = end;
  }
  return { platform, commitSha: metadata.commitSha, binarySha256: metadata.binarySha256, cells, ...(shutdown && { shutdown }),
    ...(boundedScanRejections && { boundedScanRejections }),
    pass: !historical && cells.every(cell => cell.pass),
    lifecyclePass: !historical && cells.every(cell => cell.accepted) };
}

export function scoreLedgerLifecycleReport(report: unknown, platform: typeof platforms[number], inventory: LedgerLifecycleInventory) {
  return scoreReport(report, platform, false, null, inventory);
}

export function scoreServingPair(linux: unknown, windows: unknown, historical = false, inline: string | null = null,
  lifecycle?: LedgerLifecycleInventory, requireOptionA = false) {
  assert(!historical || (!lifecycle && inline === null), 'historical scoring cannot enable lifecycle or inline trials');
  const optionA = record(linux, 'linux').optionAWarmWriter === true;
  assert.equal(record(windows, 'windows').optionAWarmWriter === true, optionA, 'Linux and Windows captures use different warm writer policies');
  assert(!requireOptionA || optionA, 'Option A requires optionAWarmWriter: true on both reports');
  if (inline !== null) assert(lifecycle
    ? lifecycle.kinds.includes(inline) && (inline !== 'warm_writer' || optionA) && inline !== 'rows_after' && !lifecycle.expectedInline.includes(inline)
    : inlineKinds.some(kind => kind === inline), 'expected an integrated inline control kind');
  const results = platforms.map((platform, index) => scoreReport([linux, windows][index], platform, historical, inline, lifecycle));
  assert.equal(results[0]!.commitSha, results[1]!.commitSha, 'Linux and Windows captures are from different commits');
  const inlineControl = inline === null ? null : { kind: inline, verified: results.every(result =>
    result.cells.every(cell => cell.held && cell.kind === inline
      ? cell.inlineControlVerified
      : cell.accepted)) };
  return { schemaVersion: 1, historical, inlineControl, ...(lifecycle && { integratedStoragePaths: lifecycle.integrated }),
    results, pass: results.every(result => result.pass),
    lifecyclePass: results.every(result => result.lifecyclePass) };
}

if (import.meta.main) await runGateCli('storage serving gate', async () => {
  const rest = Bun.argv.slice(2);
  let inventory: LedgerLifecycleInventory | undefined;
  if (rest[0] === '--ledger-lifecycle') {
    rest.shift();
    inventory = ledgerLifecycleInventory();
  } else if (rest[0] === '--ledger-lifecycle-stops') {
    rest.shift();
    const stops = rest.shift();
    assert(stops, 'expected a comma-separated list of integrated storage paths');
    inventory = ledgerLifecycleInventory(stops.split(','));
  }
  const optionA = rest[0] === '--option-a';
  if (optionA) {
    rest.shift();
    inventory ??= ledgerLifecycleInventory();
  }
  const first = rest[0];
  const historical = first === '--historical';
  const lifecycle = first === '--lifecycle';
  if (historical || lifecycle || first === '--inline-control') rest.shift();
  const control = first === '--inline-control' ? rest.shift() : null;
  assert(control !== undefined, 'expected an individual inline control kind');
  const unknown = [control, ...rest].find(arg => arg?.startsWith('--'));
  assert(!unknown, `unknown or misplaced option ${unknown}`);
  const paths = rest;
  assert(paths.length === 2 && paths.every(Boolean),
    'usage: bun scripts/storage-serving-gate.ts [--ledger-lifecycle | --ledger-lifecycle-stops STOPS] [--option-a] [--historical | --lifecycle | --inline-control KIND] LINUX.json WINDOWS.json');
  const files = await Promise.all(paths.map(readBytes));
  if (historical) {
    const index = await Bun.file(new URL('./runtime-gate-milestones.json', import.meta.url)).json();
    const pinned = index.milestones['pre-owner-cutover'];
    for (const [i, platform] of platforms.entries()) {
      assert.equal(new Bun.CryptoHasher('sha256').update(files[i]!).digest('hex'), pinned.hosted[platform][0].reportSha256,
        `${platform}: historical capture does not match its report pin`);
    }
  }
  const pair = files.map((bytes, i) => {
    const report = parseJson(bytes, paths[i]!);
    verifyStorageReportInventory(report, inventory);
    return report;
  });
  const score = scoreServingPair(pair[0], pair[1], historical, control, inventory, optionA);
  console.log(JSON.stringify(score, null, 2));
  if (!(score.inlineControl?.verified ?? (!optionA && (lifecycle || inventory) ? score.lifecyclePass : score.pass))) process.exitCode = 1;
});
