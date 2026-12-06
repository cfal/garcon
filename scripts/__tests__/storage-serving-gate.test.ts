import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { expect, test } from 'bun:test';
import { scoreServingPair } from '../storage-serving-gate.js';
import { ledgerLifecycleInventory, lifecycleHoldKind, lifecycleVariants, verifyStorageReportInventory } from '../storage-serving-inventory.js';

const kinds = ['cold_open', 'full_checkpoint', 'eviction_close', 'explicit_close', 'bulk_stage', 'warm_writer'];
const families = ['auth', 'ping', 'append'] as const;
type Family = typeof families[number];
const byFamily = <T>(fn: (family: Family) => T) =>
  Object.fromEntries(families.map(family => [family, fn(family)])) as Record<Family, T>;

type Plant = (context: { kind: string; held: boolean; trial: number; family: Family; index: number;
  scheduledUs: number; release: number }) => { completedUs: number | null; refused?: boolean } | undefined;

function fixture(os: string, plant?: Plant, stockWarm = false, trialKinds = kinds) {
  let serial = 0;
  let ordinal = 1;
  const held_io = trialKinds.flatMap(kind => [true, false].flatMap(held => Array.from({ length: held ? 10 : 3 }, (_, i) => {
    const trial = i + 1;
    const warm = kind === 'warm_writer';
    const enteredUs = ++serial * 10_000_000;
    const releasedUs = enteredUs + 1_200_000;
    const probes = byFamily(family => Array.from({ length: 24 }, (_, index) => {
      const scheduledUs = enteredUs + index * 50_000;
      const planted = plant?.({ kind, held, trial, family, index, scheduledUs, release: releasedUs }) ??
        (stockWarm && warm && held ? { completedUs: releasedUs + 1000 } : undefined);
      const completedUs = planted ? planted.completedUs : scheduledUs + 1000;
      const refused = planted?.refused ?? false;
      const timedOut = completedUs === null;
      const observedLatencyUs = completedUs === null ? null : completedUs - scheduledUs;
      const progressLatencyUs = refused ? null : observedLatencyUs;
      const appendWitness = family === 'append' && !refused && completedUs !== null
        ? { ordinal: ++ordinal, httpUs: completedUs - 2, socketUs: completedUs - 1, durableUs: completedUs } : null;
      return { scheduledUs, sentUs: scheduledUs + 10, completedUs, observedLatencyUs, progressLatencyUs, refused, timedOut, appendWitness };
    }));
    const counts = byFamily(family => {
      const samples = probes[family];
      return { beforeRelease: samples.filter(x => x.progressLatencyUs !== null && x.completedUs! < releasedUs).length,
        afterRelease: samples.filter(x => x.progressLatencyUs !== null && x.completedUs! >= releasedUs).length,
        refusals: samples.filter(x => x.refused).length, timeouts: samples.filter(x => x.timedOut).length };
    });
    return { kind, held, trial, enteredUs, releasedUs, unlockCompletedUs: releasedUs + 10,
      writerSettings: warm ? { journalMode: 'wal', synchronous: 1, busyTimeoutMs: 5000, autoCheckpointPages: 1000 } : null,
      warmWriterLock: warm && held ? { mode: 'begin_immediate', acquiredUs: enteredUs - 1000, verifiedUs: releasedUs + 100, committedOrdinal: 2 } : null,
      sqlite: { kind, success: true, enteredUs, completedUs: releasedUs + 20, enteredOnLoop: stockWarm && warm,
        forcedInline: false }, probes, counts, stalls: [] };
  })));
  const distributions = (values: (number | null)[]) => {
    const observed = values.flatMap(value => value === null ? [] : [value]).sort((a, b) => a - b);
    const nth = (percent: number) => observed[Math.ceil(percent / 100 * values.length) - 1] ?? null;
    return { samples: values.length, timeouts: values.length - observed.length, p50Us: nth(50), p95Us: nth(95),
      p99Us: nth(99), p999Us: nth(99.9), maxUs: nth(100), maxCompletedUs: observed.at(-1) ?? null };
  };
  const held_io_summary = trialKinds.map(kind => ({ kind, cells: [true, false].map(held => {
    const trials = held_io.filter(trial => trial.kind === kind && trial.held === held);
    return { held, trials: trials.length, probes: byFamily(family => {
      const raw = trials.flatMap(trial => trial.probes[family]);
      const sum = (name: keyof typeof trials[0]['counts'][Family]) => trials.reduce((n, trial) => n + trial.counts[family][name], 0);
      const stats = distributions(raw.map(x => x.progressLatencyUs));
      const counts = Object.fromEntries(['beforeRelease', 'afterRelease', 'refusals', 'timeouts'].map(name =>
        [name, sum(name as Parameters<typeof sum>[0])]));
      return { ...stats, ...counts, observedIncludingRefusals: distributions(raw.map(x => x.observedLatencyUs)),
        meets25MsP99: counts.timeouts === 0 && counts.refusals === 0 && stats.p99Us !== null && stats.p99Us < 25_000 };
    }) };
  }) }));
  return { schemaVersion: 1, complete: true, releaseBoundary: 'before-unlock', inlineControl: null as string | null,
    healthyProbe: { chatId: '1111111111111112', viewId: 'synthetic-view' },
    metadata: { os, commitSha: 'a'.repeat(40), binarySha256: 'b'.repeat(64), sqliteDurability: 'WAL/NORMAL' }, held_io, held_io_summary };
}

function score(plant?: Plant, stockWarm = false) {
  return scoreServingPair(fixture('linux', plant, stockWarm), fixture('windows', undefined, stockWarm));
}

const cold = ({ kind, held }: Pick<Parameters<Plant>[0], 'kind' | 'held'>) => kind === 'cold_open' && held;

test('requires complete passing witnesses on Linux and Windows', () => {
  expect(score().pass).toBe(true);
  expect(() => scoreServingPair(fixture('linux'), null)).toThrow('windows: missing object');
  const linux = fixture('linux');
  linux.held_io.pop();
  expect(() => scoreServingPair(linux, fixture('windows'))).toThrow('linux/trials: missing');
});

test.each(['true', 'false'])('a summary held flag must be a boolean, not the string %s', value => {
  const linux = fixture('linux');
  const cell = linux.held_io_summary[0]!.cells.find(cell => String(cell.held) === value)!;
  Reflect.set(cell, 'held', value);
  assert.throws(() => scoreServingPair(linux, fixture('windows')), {
    name: 'AssertionError', message: /^linux\/cold_open\/summary cells\[\d+\]\/held: invalid flag$/,
  });
});

test('one held trial with no pre-release pong fails despite other trials making progress', () => {
  const results = score(sample => cold(sample) && sample.trial === 4 && sample.family === 'ping'
    ? { completedUs: sample.release } : undefined);
  const ping = results.results[0]!.cells[0]!.probes.find(probe => probe.family === 'ping')!;
  expect(ping.beforeRelease).toBe(216);
  expect(ping.missingBeforeRelease).toEqual([4]);
  expect(ping.pass).toBe(false);
  expect(results.pass).toBe(false);
});

test.each(['refusal', 'timeout'] as const)('one %s fails even though p99 is below the limit', problem => {
  const results = score(sample => cold(sample) && sample.trial === 1 && sample.family === 'append' && sample.index === 0
    ? { completedUs: problem === 'timeout' ? null : sample.scheduledUs + 1000, refused: problem === 'refusal' } : undefined);
  const append = results.results[0]!.cells[0]!.probes.find(probe => probe.family === 'append')!;
  expect(append.p99Us).toBe(1000);
  expect(append[problem === 'timeout' ? 'timeouts' : 'refusals']).toBe(1);
  expect(results.pass).toBe(false);
});

test('a p99 exactly at 25 ms fails', () => {
  const results = score(sample => cold(sample) && sample.trial === 1 && sample.family === 'auth' && sample.index < 3
    ? { completedUs: sample.scheduledUs + 25_000 } : undefined);
  expect(results.results[0]!.cells[0]!.probes[0]!.p99Us).toBe(25_000);
  expect(results.pass).toBe(false);
});

test('one 25 ms sample fails its held trial even when the pooled p99 passes', () => {
  const results = score(sample => cold(sample) && sample.trial === 4 && sample.family === 'auth' && sample.index === 0
    ? { completedUs: sample.scheduledUs + 25_000 } : undefined);
  const auth = results.results[0]!.cells[0]!.probes[0]!;
  expect(auth.p99Us).toBe(1000);
  expect(auth.trials[3]!.p99Us).toBe(25_000);
  expect(auth.slowTrials).toEqual([4]);
  expect(results.pass).toBe(false);
});

test('a claimed passing verdict cannot replace absent or inconsistent evidence', () => {
  const linux = fixture('linux');
  const first = linux.held_io[0]!;
  first.probes.append[0]!.appendWitness = null;
  expect(() => scoreServingPair(linux, fixture('windows'))).toThrow('appendWitness: missing object');
  const revised = fixture('linux');
  revised.held_io_summary[0]!.cells[0]!.probes.auth.meets25MsP99 = false;
  expect(() => scoreServingPair(revised, fixture('windows'))).toThrow('reported verdict disagrees');
});

test('a repeated scheduled position cannot replace a missing sample', () => {
  const linux = fixture('linux');
  linux.held_io[0]!.probes.auth[1] = linux.held_io[0]!.probes.auth[0]!;
  expect(() => scoreServingPair(linux, fixture('windows'))).toThrow('wrong or duplicate scheduled position');
});

test('string-typed hold flags cannot discard nine required trials', () => {
  const linux = fixture('linux');
  for (const trial of linux.held_io.filter(trial => cold(trial) && trial.trial > 1)) {
    Object.assign(trial, { held: 'true', probes: {}, counts: {} });
  }
  const summary = linux.held_io_summary[0]!.cells[0]!;
  summary.trials = 1;
  for (const probe of Object.values(summary.probes)) {
    Object.assign(probe, { beforeRelease: 24, samples: 24 });
    probe.observedIncludingRefusals.samples = 24;
  }
  expect(() => scoreServingPair(linux, fixture('windows'))).toThrow('/held: invalid flag');
});

test('a cloned trial cannot reuse the window or the committed rows', () => {
  const linux = fixture('linux');
  const first = linux.held_io[0]!;
  linux.held_io[1] = { ...structuredClone(first), trial: 2 };
  expect(() => scoreServingPair(linux, fixture('windows'))).toThrow('reused committed ordinal');
  for (const sample of linux.held_io[1]!.probes.append) sample.appendWitness!.ordinal += 10_000;
  expect(() => scoreServingPair(linux, fixture('windows'))).toThrow('overlapping or recycled trial window');
});

test('a normal capture cannot pass without coherent off-loop entry evidence', () => {
  const linux = fixture('linux');
  const windows = fixture('windows');
  const first = linux.held_io[0]!.sqlite;
  Reflect.deleteProperty(first, 'enteredOnLoop');
  first.forcedInline = true;
  expect(() => scoreServingPair(linux, windows)).toThrow('/enteredOnLoop: invalid flag');
  first.enteredOnLoop = false;
  expect(() => scoreServingPair(linux, windows)).toThrow('contradictory inline dispatch receipt');
  first.forcedInline = false;
  first.enteredOnLoop = true;
  const result = scoreServingPair(linux, windows);
  expect(result.results[0]!.cells[0]!.wrongThreadTrials).toEqual([1]);
  expect(result.pass).toBe(false);
});

test('one failed family in one trial is not an inline-block witness', () => {
  const partial = (platform: string) => {
    const value = fixture(platform, sample => cold(sample) && sample.trial === 1 && sample.family === 'ping'
      ? { completedUs: sample.release + 1000 } : undefined, true);
    value.inlineControl = 'cold_open';
    for (const trial of value.held_io.filter(cold)) trial.sqlite.enteredOnLoop = trial.sqlite.forcedInline = true;
    return value;
  };
  const result = scoreServingPair(partial('linux'), partial('windows'), false, 'cold_open');
  expect(result.results[0]!.cells[0]!.inlineBlockTrials).toEqual([]);
  expect(result.inlineControl?.verified).toBe(false);
});

test('the lifecycle gate reports rather than hides the deferred competing-writer failure', () => {
  const result = score(undefined, true);
  expect(result.lifecyclePass).toBe(true);
  expect(result.pass).toBe(false);
  expect(result.results[0]!.cells.find(cell => cell.kind === 'warm_writer' && cell.held)?.pass).toBe(false);
  expect(result.results[0]!.cells.find(cell => cell.kind === 'warm_writer' && cell.held)?.stockWriterWaitTrials).toHaveLength(10);
});

function inverse(platform: string, kind: 'cold_open' | 'full_checkpoint', plant?: Plant) {
  const report = fixture(platform, sample => plant?.(sample) ?? (sample.kind === kind && sample.held
    ? { completedUs: sample.release + 1000 } : undefined), true);
  report.inlineControl = kind;
  for (const trial of report.held_io.filter(trial => trial.kind === kind && trial.held)) {
    trial.sqlite.enteredOnLoop = trial.sqlite.forcedInline = true;
  }
  return report;
}

test.each(['cold_open', 'full_checkpoint'] as const)('requires the %s inline control to fail only its own cell', kind => {
  const linux = inverse('linux', kind);
  const windows = inverse('windows', kind);
  const score = scoreServingPair(linux, windows, false, kind);
  expect(score.pass).toBe(false);
  expect(score.inlineControl?.verified).toBe(true);
  expect(score.results[0]!.cells.find(cell => cell.kind === 'warm_writer' && !cell.held)?.pass).toBe(true);
  const other = windows.held_io.find(trial => trial.kind !== kind && trial.held)!;
  other.sqlite.enteredOnLoop = true;
  expect(scoreServingPair(linux, windows, false, kind).inlineControl?.verified).toBe(false);
  other.sqlite.enteredOnLoop = false;
  windows.held_io.find(trial => trial.kind === kind && trial.held)!.sqlite.forcedInline = false;
  expect(scoreServingPair(linux, windows, false, kind).inlineControl?.verified).toBe(false);
});

test('an inline control does not verify when the probes were sent only after unlock', () => {
  const linux = inverse('linux', 'cold_open');
  for (const trial of linux.held_io.filter(cold)) {
    for (const family of families) for (const sample of trial.probes[family]) sample.sentUs = trial.unlockCompletedUs + 1;
  }
  expect(scoreServingPair(linux, inverse('windows', 'cold_open'), false, 'cold_open').inlineControl?.verified).toBe(false);
});

test('a pre-unlock refusal is an early reply, not evidence of inline blockage', () => {
  const linux = inverse('linux', 'cold_open', sample => cold(sample) && sample.trial === 1 && sample.family === 'append' && sample.index === 0
    ? { completedUs: sample.scheduledUs + 1000, refused: true } : undefined);
  expect(scoreServingPair(linux, inverse('windows', 'cold_open'), false, 'cold_open').inlineControl?.verified).toBe(false);
});

test('a lost ping is not the known stock warm-writer failure', () => {
  const result = score(sample => sample.kind === 'warm_writer' && sample.held && sample.trial === 1 && sample.family === 'ping' && sample.index === 0
    ? { completedUs: null } : undefined, true);
  expect(result.pass).toBe(false);
  expect(result.lifecyclePass).toBe(false);
});

test.each(['cold_open', 'warm_writer'] as const)('a durable socket row before unlock contradicts %s blockage', kind => {
  const make = (os: string) => kind === 'cold_open' ? inverse(os, kind) : fixture(os, undefined, true);
  const linux = make('linux');
  const trial = linux.held_io.find(value => value.kind === kind && value.held)!;
  const sample = trial.probes.append[0]!;
  Object.assign(sample.appendWitness!, { socketUs: sample.sentUs + 500, durableUs: sample.sentUs + 600, httpUs: sample.completedUs });
  const result = scoreServingPair(linux, make('windows'), false, kind === 'cold_open' ? kind : null);
  expect(kind === 'cold_open' ? result.inlineControl?.verified : result.lifecyclePass).toBe(false);
});

test('an HTTP acknowledgement before unlock cannot hide behind a later durable read', () => {
  const linux = inverse('linux', 'cold_open');
  const sample = linux.held_io.find(cold)!.probes.append[0]!;
  sample.appendWitness!.httpUs = sample.sentUs + 500;
  expect(scoreServingPair(linux, inverse('windows', 'cold_open'), false, 'cold_open').inlineControl?.verified).toBe(false);
});

const decisionInventory = ledgerLifecycleInventory();

function lifecycleFixture(os: string, inventory = decisionInventory, plant?: Plant, stockWarm = true) {
  const report = fixture(os, sample => plant?.(sample) ?? (sample.held && inventory.expectedInline.includes(sample.kind)
    ? { completedUs: sample.release + 1000 } : undefined), stockWarm, inventory.kinds);
  const held_io = report.held_io.map(trial => {
    const scenarios = lifecycleVariants(trial.kind, inventory);
    const variants = Object.keys(scenarios?.holds ?? {});
    const variant = variants.length ? variants[(trial.trial - 1) % variants.length] : undefined;
    if (inventory.expectedInline.includes(trial.kind)) trial.sqlite.enteredOnLoop = true;
    trial.sqlite.kind = scenarios && variant ? scenarios.holds[variant]! : lifecycleHoldKind(trial.kind, inventory);
    let boundedScan;
    if (trial.kind === 'rows_after') {
      const { enteredUs, releasedUs } = trial;
      const resumedUs = (trial.held ? releasedUs : enteredUs) + 15;
      boundedScan = { kind: 'between-pages', success: true, enteredUs, resumedUs, completedUs: resumedUs + 20,
        page: { startedUs: enteredUs - 10, completedUs: enteredUs - 1, enteredOnLoop: true, rows: 1000,
          afterOrdinal: 1, lastOrdinal: 1001, throughOrdinal: 1005 }, nextPageEnteredUs: resumedUs + 1, nextPageAfterOrdinal: 1001 };
      Reflect.deleteProperty(trial, 'sqlite');
    }
    return { ...trial, boundedScan, variant };
  });
  const shutdownLease = inventory.shutdown ? ['normal', 'dropped-waiter', 'startup-unwind', 'terminal-close-failure'].map(scenario => ({
    scenario, enteredUs: 1, deniedUs: 3, releasedUs: 4, retiredUs: 5, acquiredUs: 6, reopenedUs: 7, denial: 'in-use',
    ...(scenario === 'terminal-close-failure' ? { retirement: 'process-exit', errorDroppedUs: 2 } : { retirement: 'physical-close' }),
  })) : undefined;
  const boundary = { viewId: 'active', ordinal: 1 };
  const boundedScanRejections = inventory.kinds.includes('rows_after') ? [
    { scenario: 'stale-view', outcome: 'stale-view', scannedViewId: 'retired', lastPageOrdinal: 1001,
      boundaryBefore: { ...boundary }, boundaryAfter: { ...boundary } },
    { scenario: 'corrupt-row', outcome: 'undecodable-row', scannedViewId: 'active', lastPageOrdinal: 1001,
      rejectedOrdinal: 1002, rowKind: 'notice', boundaryBefore: { ...boundary }, boundaryAfter: { ...boundary } },
  ] : undefined;
  return { ...report, held_io, ledgerLifecycleGate: true, shutdownLease, boundedScanRejections };
}

test('the decision inventory includes all named holds and the stock writer on each platform', () => {
  const linux = lifecycleFixture('linux');
  const windows = lifecycleFixture('windows');
  const score = scoreServingPair(linux, windows, false, null, decisionInventory);
  expect(score.results[0]!.cells.filter(cell => cell.held).map(cell => cell.kind)).toEqual([
    'warm_writer', 'Cold open / probe', 'last_run_outcome', 'rows_after', 'Checkout, pins and view mirror',
    'Lease and synchronous callback admission', 'Existing-only readers, delayed work and bootstrap', 'Idle eviction',
    'Explicit last close', 'Delete and recreate', 'Handoff FULL', 'Bulk staging',
  ]);
  expect(score.results[0]!.shutdown?.name).toBe('Shutdown and exceptional exit');
  expect(score.pass).toBe(false);
  expect(score.lifecyclePass).toBe(true);
  expect(() => scoreServingPair(fixture('linux'), windows, false, null, decisionInventory)).toThrow('wrong serving inventory');
});

test('a lifecycle cell missing from both samples and summary cannot disappear from the Windows inventory', () => {
  const windows = lifecycleFixture('windows');
  windows.held_io = windows.held_io.filter(trial => trial.kind !== 'Delete and recreate');
  windows.held_io_summary = windows.held_io_summary.filter(summary => summary.kind !== 'Delete and recreate');
  expect(() => scoreServingPair(lifecycleFixture('linux'), windows, false, null, decisionInventory)).toThrow('windows/trials: missing');
});

test('a one-shot lifecycle witness is not a complete serving trial', () => {
  const windows = lifecycleFixture('windows');
  windows.held_io.find(trial => trial.kind === 'last_run_outcome' && trial.held)!.probes.append.splice(1);
  expect(() => scoreServingPair(lifecycleFixture('linux'), windows, false, null, decisionInventory)).toThrow('wrong scheduled sample count');
});

test('shutdown needs both exceptional evidence and a lease acquired after physical retirement', () => {
  const windows = lifecycleFixture('windows');
  const terminal = windows.shutdownLease!.pop()!;
  const run = () => scoreServingPair(lifecycleFixture('linux'), windows, false, null, decisionInventory);
  expect(run).toThrow('missing or duplicate lease witness');
  windows.shutdownLease!.push(terminal);
  windows.shutdownLease![0]!.acquiredUs = 4;
  expect(run).toThrow('lease witness out of order');
});

test('an integrated operation cannot retain its inline baseline classification', () => {
  const before = ledgerLifecycleInventory(['open-probe']);
  const integrated = ledgerLifecycleInventory(['open-probe', 'physical-close']);
  const linux = lifecycleFixture('linux', before);
  const windows = lifecycleFixture('windows', before);
  const baseline = scoreServingPair(linux, windows, false, null, before);
  expect(baseline.lifecyclePass).toBe(true);
  expect(baseline.results[0]!.cells.find(cell => cell.held && cell.kind === 'Idle eviction')).toMatchObject({
    pass: false, expectedRed: 'inline-baseline', accepted: true,
  });
  const unlocked = baseline.results[0]!.cells.find(cell => !cell.held && cell.kind === 'Idle eviction');
  expect(unlocked).toMatchObject({ pass: true, expectedRed: null, inlineTrials: [1, 2, 3] });
  expect(() => scoreServingPair(linux, windows, false, null, integrated)).toThrow('required physical_close operation did not settle');
  const healthy = lifecycleFixture('linux', integrated);
  const lostProbe = lifecycleFixture('windows', before, sample => sample.held && sample.kind === 'Idle eviction' &&
    sample.family === 'ping' && sample.trial === 1 && sample.index === 1 ? { completedUs: null } : undefined);
  expect(scoreServingPair(linux, lostProbe, false, null, before).lifecyclePass).toBe(false);
  expect(scoreServingPair(healthy, lifecycleFixture('windows', integrated), false, null, integrated).lifecyclePass).toBe(true);
});

test.each([false, true])('one recovered append cannot excuse 23 post-release refusals (inverse: %s)', inverse => {
  const kind = 'Idle eviction';
  const inventory = ledgerLifecycleInventory(inverse ? ['open-probe', 'physical-close'] : ['open-probe']);
  const make = (os: string) => {
    const report = lifecycleFixture(os, inventory, sample => sample.held && sample.kind === kind && (inverse ||
      (os === 'linux' && sample.family === 'append' && sample.trial === 3 && sample.index !== 0))
      ? { completedUs: sample.release + 999, refused: os === 'linux' && sample.family === 'append' &&
        sample.trial === 3 && sample.index !== 0 } : undefined);
    if (inverse) {
      report.inlineControl = kind;
      for (const trial of report.held_io.filter(trial => trial.held && trial.kind === kind)) {
        trial.sqlite.enteredOnLoop = true;
        trial.sqlite.forcedInline = true;
      }
    }
    return report;
  };
  const verdict = scoreServingPair(make('linux'), make('windows'), false, inverse ? kind : null, inventory);
  const cell = verdict.results[0]!.cells.find(cell => cell.held && cell.kind === kind)!;
  expect(cell.probes.find(probe => probe.family === 'append')!.refusals).toBe(23);
  expect(inverse ? verdict.inlineControl?.verified : verdict.lifecyclePass).toBe(false);
});

test.each(['thread', 'pragma'])('an unlocked stock writer with a mismatched %s cannot qualify', changed => {
  const linux = lifecycleFixture('linux');
  const unlocked = linux.held_io.find(trial => !trial.held && trial.kind === 'warm_writer')!;
  if (changed === 'thread') unlocked.sqlite.enteredOnLoop = false;
  else unlocked.writerSettings!.busyTimeoutMs = 0;
  const verdict = scoreServingPair(linux, lifecycleFixture('windows'), false, null, decisionInventory);
  expect(verdict.lifecyclePass).toBe(false);
});

test('bounded SQL may run on the loop while the tail scan yields between pages', () => {
  const linux = lifecycleFixture('linux');
  const windows = lifecycleFixture('windows');
  const run = () => scoreServingPair(linux, windows, false, null, decisionInventory);
  expect(run().results[0]!.cells.find(cell => cell.kind === 'rows_after' && cell.held)).toMatchObject({
    pass: true, inlineTrials: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
  });
  const activity = linux.held_io.find(trial => trial.kind === 'last_run_outcome' && trial.held)!;
  activity.sqlite.enteredOnLoop = true;
  expect(run().lifecyclePass).toBe(false);
});

test.each(['bound', 'yield', 'cursor', 'stale-view', 'corrupt-row'])('rows_after requires its %s evidence', control => {
  const linux = lifecycleFixture('linux');
  const trial = linux.held_io.find(trial => trial.kind === 'rows_after' && trial.held)!;
  if (control === 'bound') trial.boundedScan!.page.rows = 1001;
  else if (control === 'yield') trial.boundedScan!.resumedUs = trial.releasedUs - 1;
  else if (control === 'cursor') trial.boundedScan!.nextPageAfterOrdinal++;
  else linux.boundedScanRejections!.find(receipt => receipt.scenario === control)!.boundaryAfter.ordinal++;
  expect(() => scoreServingPair(linux, lifecycleFixture('windows'), false, null, decisionInventory)).toThrow(/rows_after/);
});

test.each(['Idle eviction', 'Explicit last close'])('%s requires the physical close receipt after migration', kind => {
  const linux = lifecycleFixture('linux');
  const trial = linux.held_io.find(trial => trial.held && trial.kind === kind)!;
  trial.sqlite.kind = kind;
  expect(() => scoreServingPair(linux, lifecycleFixture('windows'), false, null, decisionInventory)).toThrow('required physical_close operation did not settle');
});

test.each([
  ['Cold open / probe', 'create', 'existing-only'],
  ['Lease and synchronous callback admission', 'remote', 'local'],
  ['Delete and recreate', 'trash-rename', 'live-reader'],
  ['Handoff FULL', 'live-reader', 'full'],
])('a named %s cell does not substitute for its %s hold variant', (kind, missing, replacement) => {
  const windows = lifecycleFixture('windows');
  for (const trial of windows.held_io.filter(trial => trial.held && trial.kind === kind && trial.variant === missing)) {
    trial.variant = replacement;
    trial.sqlite.kind = lifecycleVariants(kind, decisionInventory)!.holds[replacement]!;
  }
  expect(() => scoreServingPair(lifecycleFixture('linux'), windows, false, null, decisionInventory)).toThrow('hold variants: missing');
});

test('a Handoff FULL inverse moves only FULL, leaving its live reader variant healthy', () => {
  const kind = 'Handoff FULL';
  const make = (os: string) => {
    const report = lifecycleFixture(os, decisionInventory, sample => sample.kind === kind && sample.held && sample.trial % 2 === 0
      ? { completedUs: sample.release + 1000 } : undefined);
    report.inlineControl = kind;
    for (const trial of report.held_io.filter(trial => trial.kind === kind && trial.held && trial.variant === 'full')) {
      trial.sqlite.enteredOnLoop = true;
      trial.sqlite.forcedInline = true;
    }
    return report;
  };
  const linux = make('linux');
  const windows = make('windows');
  const run = () => scoreServingPair(linux, windows, false, kind, decisionInventory);
  expect(run().inlineControl?.verified).toBe(true);
  const liveReader = linux.held_io.find(trial => trial.kind === kind && trial.variant === 'live-reader' && trial.held)!;
  liveReader.sqlite.enteredOnLoop = true;
  expect(run().inlineControl?.verified).toBe(false);
});

test.each(['Delete and recreate', 'Handoff FULL', 'last_run_outcome'])('%s requires an off-loop activity between-pages receipt', kind => {
  const linux = lifecycleFixture('linux');
  const windows = lifecycleFixture('windows');
  const trial = linux.held_io.find(trial => trial.held && trial.kind === kind &&
    (trial.variant === 'live-reader' || kind === 'last_run_outcome'))!;
  const score = () => scoreServingPair(linux, windows, false, null, decisionInventory);
  expect(trial.sqlite.kind).toBe('activity_between_pages');
  expect(score().lifecyclePass).toBe(true);

  const receipt = trial.sqlite;
  Reflect.deleteProperty(trial, 'sqlite');
  expect(score).toThrow('/sqlite: missing object');
  trial.sqlite = receipt;
  receipt.kind = kind === 'Handoff FULL' ? 'full_checkpoint' : 'trash_rename';
  expect(score).toThrow('required activity_between_pages operation did not settle');
  receipt.kind = 'activity_between_pages';
  receipt.completedUs = trial.releasedUs - 1;
  expect(score).toThrow('required activity_between_pages operation did not settle');
  receipt.completedUs = trial.releasedUs;
  receipt.enteredOnLoop = true;
  expect(score().lifecyclePass).toBe(false);
});

test('a late activity reader join does not extend the pre-release serving window', () => {
  const inventory = decisionInventory;
  const linux = lifecycleFixture('linux', inventory, sample => sample.kind === 'Handoff FULL' && sample.held &&
    sample.trial === 1 ? { completedUs: sample.release + 1000 } : undefined);
  const trial = linux.held_io.find(trial => trial.kind === 'Handoff FULL' && trial.held && trial.trial === 1)!;
  expect(trial.variant).toBe('live-reader');
  trial.sqlite.completedUs = trial.releasedUs + 2000;
  const score = scoreServingPair(linux, lifecycleFixture('windows'), false, null, inventory);
  const cell = score.results[0]!.cells.find(cell => cell.kind === 'Handoff FULL' && cell.held)!;
  expect(cell.probes.every(probe => probe.missingBeforeRelease.includes(1))).toBe(true);
  expect(score.lifecyclePass).toBe(false);
});

const warmHeld = ({ kind, held }: { kind: string; held: boolean }) => kind === 'warm_writer' && held;

function optionAFixture(os: string, inverse = false, plant?: Plant) {
  const report = lifecycleFixture(os, decisionInventory, sample =>
    plant?.(sample) ?? (inverse && warmHeld(sample) ? { completedUs: sample.release + 1000 } : undefined), false);
  const held_io = report.held_io.map(trial => {
    const lock = trial.warmWriterLock;
    const forced = trial.held && inverse;
    if (trial.kind === 'warm_writer') {
      trial.writerSettings!.busyTimeoutMs = forced ? 5000 : 0;
      trial.writerSettings!.autoCheckpointPages = 0;
      Object.assign(trial.sqlite, {
        enteredOnLoop: true, forcedInline: forced, success: !trial.held || forced,
        completedUs: forced ? trial.releasedUs + 20 : trial.enteredUs + 1000,
      });
    }
    return { ...trial, warmWriterLock: lock && { ...lock, committedOrdinal: forced ? 2 : 1, status: forced ? 200 : 422,
      errorCode: forced ? undefined : 'TRANSCRIPT_UNAVAILABLE', priorRowsReadable: forced ? undefined : true } };
  });
  return { ...report, held_io, optionAWarmWriter: true, inlineControl: inverse ? 'warm_writer' : null };
}

function withWarmInventory<T>(report: T) {
  return { ...report, warm_latency: [1, 8, 64].flatMap(sockets => [1, 2, 3].map(round => {
    const rows = sockets === 64 ? 1000 : 2000;
    return { sockets, round, rows, socketDeliveries: sockets * rows, samplesUs: Array(rows).fill([1, 2, 3, 4]) };
  })), warm_read: { samplesUs: Array(1000).fill(1) },
  memory: { unit: 'bytes', idleAfterWarmup: { rssBytes: 1 }, loadedPeakRssBytes: 2 } };
}

test('Option A credits every cell only with fast contention refusal and healthy serving', () => {
  const linux = optionAFixture('linux');
  const windows = optionAFixture('windows');
  for (const report of [linux, windows]) verifyStorageReportInventory(withWarmInventory(report), decisionInventory);
  const score = scoreServingPair(linux, windows, false, null, decisionInventory, true);
  expect(score).toMatchObject({ pass: true, lifecyclePass: true });
  for (const result of score.results) {
    expect(result.cells).toHaveLength(24);
    expect(result.cells.every(cell => cell.pass && cell.expectedRed === null)).toBe(true);
    expect(result.cells.reduce((total, cell) => total + cell.probes[0]!.trials.length, 0)).toBe(156);
  }
});

test.each([
  ['blocked SQLite', 'completion', trial => { trial.sqlite.completedUs = trial.releasedUs; }],
  ['successful SQLite', 'completion', trial => { trial.sqlite.success = true; }],
  ['wrong thread', 'completion', trial => { trial.sqlite.enteredOnLoop = false; }],
  ['HTTP 200', 'outcome', trial => { trial.warmWriterLock!.status = 200; }],
  ['committed ordinal 2', 'outcome', trial => { trial.warmWriterLock!.committedOrdinal = 2; }],
  ['wrong error code', 'outcome', trial => { trial.warmWriterLock!.errorCode = 'OTHER'; }],
  ['unreadable prior rows', 'outcome', trial => { trial.warmWriterLock!.priorRowsReadable = false; }],
  ['early durable read', 'durable verification', trial => { trial.warmWriterLock!.verifiedUs = trial.unlockCompletedUs - 1; }],
  ['nonzero busy timeout', 'settings', trial => { trial.writerSettings!.busyTimeoutMs = 1; }],
  ['autocheckpoint enabled', 'settings', trial => { trial.writerSettings!.autoCheckpointPages = 1000; }],
] satisfies [string, string, (trial: ReturnType<typeof optionAFixture>['held_io'][number]) => void][])(
  'Option A rejects %s in inventory and scoring', (_label, message, plant) => {
    const windows = optionAFixture('windows');
    plant(windows.held_io.find(warmHeld)!);
    expect(() => verifyStorageReportInventory(withWarmInventory(windows), decisionInventory)).toThrow(message);
    expect(() => scoreServingPair(optionAFixture('linux'), windows, false, null, decisionInventory, true)).toThrow(message);
  },
);

test('Option A does not excuse probes blocked by a fast-failing writer', () => {
  const windows = optionAFixture('windows', false, sample => warmHeld(sample) && sample.trial === 1
    ? { completedUs: sample.release + 1000 } : undefined);
  const score = scoreServingPair(optionAFixture('linux'), windows, false, null, decisionInventory, true);
  expect(score).toMatchObject({ pass: false, lifecyclePass: false });
  expect(score.results[1]!.cells.find(warmHeld)).toMatchObject({ pass: false, accepted: false, expectedRed: null });
});

test('only a fully recovering warm writer inverse verifies, and it does not credit the raw red', () => {
  const run = (windows = optionAFixture('windows', true)) =>
    scoreServingPair(optionAFixture('linux', true), windows, false, 'warm_writer', decisionInventory, true);
  verifyStorageReportInventory(withWarmInventory(optionAFixture('linux', true)), decisionInventory);
  expect(run()).toMatchObject({ pass: false, lifecyclePass: false, inlineControl: { kind: 'warm_writer', verified: true } });
  const lost = optionAFixture('windows', true, sample => warmHeld(sample) && sample.trial === 1 && sample.index === 0 &&
    sample.family === 'ping' ? { completedUs: null } : undefined);
  expect(run(lost).inlineControl?.verified).toBe(false);
  const otherSlow = optionAFixture('windows', true, sample => sample.kind === 'Handoff FULL' && !sample.held &&
    sample.trial === 1 && sample.index === 0 && sample.family === 'auth'
    ? { completedUs: sample.scheduledUs + 25_000 } : undefined);
  expect(run(otherSlow).inlineControl?.verified).toBe(false);
  const windows = optionAFixture('windows', true);
  const held = windows.held_io.find(warmHeld)!;
  held.sqlite.forcedInline = false;
  expect(() => run(windows)).toThrow('completion');
  held.sqlite.forcedInline = true;
  held.writerSettings!.busyTimeoutMs = 0;
  expect(() => run(windows)).toThrow('settings');
});

test('warm writer controls require matched Option A policies and the full inventory', () => {
  const phase2 = lifecycleFixture('windows');
  expect(() => scoreServingPair(optionAFixture('linux', true), phase2, false, 'warm_writer', decisionInventory))
    .toThrow('different warm writer policies');
  expect(() => scoreServingPair(lifecycleFixture('linux'), phase2, false, 'warm_writer', decisionInventory))
    .toThrow('expected an integrated inline control kind');
  expect(() => scoreServingPair(optionAFixture('linux'), optionAFixture('windows'), false, null, ledgerLifecycleInventory(['open-probe'])))
    .toThrow('complete ledger lifecycle inventory');
});

test('the Option A CLI requires the new policy while the Phase 2 CLI keeps its stock red', async () => {
  const scratch = mkdtempSync(join(tmpdir(), 'option-a-serving-'));
  const paths = ['linux', 'windows'].map(os => join(scratch, `${os}.json`));
  const run = (...flags: string[]) => Bun.spawnSync([process.execPath,
    fileURLToPath(new URL('../storage-serving-gate.ts', import.meta.url)), '--ledger-lifecycle', ...flags, ...paths]);
  const writePair = async (make: (os: string) => unknown) => {
    for (const [index, os] of ['linux', 'windows'].entries()) {
      await Bun.write(paths[index]!, JSON.stringify(make(os)));
    }
  };
  try {
    await writePair(os => withWarmInventory(lifecycleFixture(os)));
    const old = run('--lifecycle');
    expect(old.exitCode).toBe(0);
    expect(JSON.parse(old.stdout.toString())).toMatchObject({ pass: false, lifecyclePass: true });
    const strict = run('--option-a');
    expect(strict.exitCode).toBe(1);
    expect(strict.stderr.toString()).toContain('Option A requires optionAWarmWriter: true on both reports');

    await writePair(os => withWarmInventory(optionAFixture(os)));
    const positive = run('--option-a');
    expect(positive.exitCode).toBe(0);
    expect(JSON.parse(positive.stdout.toString())).toMatchObject({ pass: true, lifecyclePass: true });

    await writePair(os => withWarmInventory(optionAFixture(os, true)));
    const inverse = run('--option-a', '--inline-control', 'warm_writer');
    expect(inverse.exitCode).toBe(0);
    expect(JSON.parse(inverse.stdout.toString())).toMatchObject({ pass: false, inlineControl: { verified: true } });

    await writePair(os => withWarmInventory(optionAFixture(os, true, sample =>
      os === 'windows' && warmHeld(sample) && sample.family === 'ping' && sample.trial === 1 && sample.index === 0
        ? { completedUs: null } : undefined)));
    const incomplete = run('--option-a', '--inline-control', 'warm_writer');
    expect(incomplete.exitCode).toBe(1);
    expect(JSON.parse(incomplete.stdout.toString())).toMatchObject({ pass: false, inlineControl: { verified: false } });
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});
