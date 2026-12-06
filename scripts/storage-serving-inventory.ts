import assert from 'node:assert/strict';
import { array, flag, record } from './storage-gate-validation.js';

export const baselineKinds = ['cold_open', 'full_checkpoint'] as const;
export const extendedKinds = [...baselineKinds, 'eviction_close', 'explicit_close', 'warm_writer', 'bulk_stage'] as const;

const ledgerCells = [
  { name: 'Cold open / probe', integratedAt: 'open-probe', inlineBaseline: true },
  { name: 'last_run_outcome', integratedAt: 'bounded-readers' },
  { name: 'rows_after', integratedAt: 'bounded-readers' },
  { name: 'Checkout, pins and view mirror', integratedAt: 'cache-transfer' },
  { name: 'Lease and synchronous callback admission', integratedAt: 'callback-admission' },
  { name: 'Existing-only readers, delayed work and bootstrap', integratedAt: 'existing-only-readers' },
  { name: 'Idle eviction', integratedAt: 'physical-close', inlineBaseline: true },
  { name: 'Explicit last close', integratedAt: 'physical-close', inlineBaseline: true },
  { name: 'Delete and recreate', integratedAt: 'delete-shutdown' },
  { name: 'Handoff FULL', integratedAt: 'handoff-checkpoint', inlineBaseline: true },
  { name: 'Bulk staging', integratedAt: 'bulk-staging', inlineBaseline: true },
] as const;

export const shutdownCell = 'Shutdown and exceptional exit';
export const shutdownCases = ['normal', 'dropped-waiter', 'startup-unwind', 'terminal-close-failure'] as const;
const lifecycleStops = new Set<string>(ledgerCells.map(cell => cell.integratedAt));
const activityHoldKind = 'activity_between_pages';

const requiredVariants: Readonly<Record<string, { holds: Readonly<Record<string, string>>; inverseHold: string }>> = {
  'Cold open / probe': { holds: { 'existing-only': 'cold_open', create: 'cold_open' }, inverseHold: 'cold_open' },
  'Lease and synchronous callback admission': { holds: { local: 'cold_open', remote: 'cold_open' }, inverseHold: 'cold_open' },
  'Delete and recreate': { holds: { 'live-reader': activityHoldKind, 'pending-open': 'cold_open', 'trash-rename': 'trash_rename' },
    inverseHold: 'trash_rename' },
  'Handoff FULL': { holds: { 'live-reader': activityHoldKind, full: 'full_checkpoint' }, inverseHold: 'full_checkpoint' },
};

export function ledgerLifecycleInventory(integrated: unknown = [...lifecycleStops]) {
  assert(Array.isArray(integrated) && integrated.every(stop => typeof stop === 'string' && lifecycleStops.has(stop)),
    'unknown ledger lifecycle integration stop');
  const completed = new Set<string>(integrated);
  assert(completed.size === integrated.length, 'duplicate ledger lifecycle integration stop');
  const kinds: string[] = ['warm_writer'];
  const expectedInline: string[] = [];
  for (const cell of ledgerCells) {
    if (completed.has(cell.integratedAt)) kinds.push(cell.name);
    else if ('inlineBaseline' in cell) {
      kinds.push(cell.name);
      expectedInline.push(cell.name);
    }
  }
  return { integrated: [...completed].sort(), kinds, expectedInline, shutdown: completed.has('delete-shutdown') };
}

export type LedgerLifecycleInventory = ReturnType<typeof ledgerLifecycleInventory>;

export function verifyOptionAWarmWriterReport(report: Record<string, unknown>, inventory?: LedgerLifecycleInventory) {
  const optionA = report.optionAWarmWriter === true;
  assert(!optionA || (inventory && inventory.integrated.length === lifecycleStops.size && inventory.expectedInline.length === 0),
    'Option A requires the complete ledger lifecycle inventory');
  return optionA;
}

export function lifecycleVariants(kind: string, inventory?: LedgerLifecycleInventory) {
  return inventory && !inventory.expectedInline.includes(kind) && Object.hasOwn(requiredVariants, kind) ? requiredVariants[kind] : undefined;
}

export function lifecycleHoldKind(kind: string, inventory?: LedgerLifecycleInventory) {
  if (!inventory) return kind;
  switch (kind) {
    case 'Cold open / probe':
    case 'Checkout, pins and view mirror':
    case 'Existing-only readers, delayed work and bootstrap': return 'cold_open';
    case 'Handoff FULL': return 'full_checkpoint';
    case 'Idle eviction': return inventory.expectedInline.includes(kind) ? 'eviction_close' : 'physical_close';
    case 'Explicit last close': return inventory.expectedInline.includes(kind) ? 'explicit_close' : 'physical_close';
    case 'Bulk staging': return 'bulk_stage';
    case 'last_run_outcome': return activityHoldKind;
    case 'rows_after': return 'between-pages';
    default: return kind;
  }
}

const numeric = (value: unknown): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
const size = (value: unknown, length: number): value is unknown[] => Array.isArray(value) && value.length === length;
const exact = (actual: string[], expected: string[], what: string) =>
  assert.deepEqual(actual.sort(), expected.sort(), what);
const families = ['auth', 'ping', 'append'];
const rounds = [1, 8, 64].flatMap(sockets => [1, 2, 3].map(round => `${sockets}/${round}`));

export function readServingHold(trial: Record<string, unknown>, kind: string, inventory: LedgerLifecycleInventory | undefined, path: string) {
  if (inventory && kind === 'rows_after') {
    assert(trial.sqlite == null, `${path}: rows_after holds between pages, not inside a SQL call`);
    return record(trial.boundedScan, `${path}/boundedScan`);
  }
  return record(trial.sqlite, `${path}/sqlite`);
}

export function verifyOptionAWarmWriter(trial: Record<string, unknown>, hold: Record<string, unknown>, held: boolean,
  selectedInline: boolean, entry: number, release: number, path: string) {
  const writer = record(trial.writerSettings, `${path}/writerSettings`);
  assert(writer.journalMode === 'wal' && writer.synchronous === 1 && writer.autoCheckpointPages === 0 &&
    writer.busyTimeoutMs === (selectedInline ? 5000 : 0), `${path}: wrong Option A writer settings`);
  const completed = hold.completedUs;
  const refused = held && !selectedInline;
  assert(hold.kind === 'warm_writer' && hold.enteredUs === entry && hold.enteredOnLoop === true &&
    hold.forcedInline === selectedInline && hold.success === !refused && numeric(completed) && completed >= entry &&
    (selectedInline ? completed >= release : completed < release), `${path}: wrong Option A warm writer completion`);
  if (!held) {
    assert.equal(trial.warmWriterLock, null, `${path}: unexpected competing writer in unlocked trial`);
    return completed;
  }
  const lock = record(trial.warmWriterLock, `${path}/warmWriterLock`);
  const unlocked = trial.unlockCompletedUs;
  assert(lock.mode === 'begin_immediate' && numeric(lock.acquiredUs) && lock.acquiredUs <= entry &&
    numeric(unlocked) && unlocked >= release && numeric(lock.verifiedUs) && lock.verifiedUs >= Math.max(unlocked, completed),
    `${path}: competing writer did not acquire and release the lock before durable verification`);
  assert(refused
    ? lock.committedOrdinal === 1 && lock.status === 422 && lock.errorCode === 'TRANSCRIPT_UNAVAILABLE' && lock.priorRowsReadable === true
    : lock.committedOrdinal === 2 && lock.status === 200, `${path}: wrong Option A competing writer outcome`);
  return lock.verifiedUs;
}

export function verifyBoundedScan(raw: Record<string, unknown>, entry: number, release: number, held: boolean, path: string) {
  const page = record(raw.page, `${path}/page`);
  const { startedUs, completedUs, rows, afterOrdinal, lastOrdinal, throughOrdinal } = page;
  // Mirrors the row bound of the actual scanner; a shorter page can hit its payload limit.
  assert(numeric(rows) && rows > 0 && rows <= 1000 && numeric(afterOrdinal) && numeric(lastOrdinal) &&
    numeric(throughOrdinal) && lastOrdinal - afterOrdinal >= rows && lastOrdinal < throughOrdinal &&
    numeric(startedUs) && numeric(completedUs) && startedUs <= completedUs && completedUs <= entry,
  `${path}: did not witness a bounded nonterminal page and cursor advance`);
  const { resumedUs, nextPageEnteredUs, nextPageAfterOrdinal } = raw;
  assert(numeric(resumedUs) && resumedUs >= (held ? release : entry) && numeric(nextPageEnteredUs) &&
    nextPageEnteredUs >= resumedUs && numeric(raw.completedUs) && nextPageEnteredUs <= raw.completedUs &&
    nextPageAfterOrdinal === lastOrdinal, `${path}: did not resume at the captured cursor after the between-page hold`);
  return flag(page.enteredOnLoop, `${path}/page/enteredOnLoop`);
}

export function verifyBoundedScanRejections(value: unknown) {
  const cases = array(value, 'rows_after rejections').map((raw, i) => record(raw, `rows_after rejections[${i}]`));
  exact(cases.map((receipt, i) => {
    assert(typeof receipt.scenario === 'string', `rows_after rejections[${i}]: missing scenario`);
    return receipt.scenario;
  }), ['corrupt-row', 'stale-view'], 'rows_after: missing or duplicate invalidation witness');
  for (const receipt of cases) {
    const path = `rows_after/${receipt.scenario}`;
    const before = record(receipt.boundaryBefore, `${path}/boundaryBefore`);
    const after = record(receipt.boundaryAfter, `${path}/boundaryAfter`);
    const { scannedViewId, lastPageOrdinal, rejectedOrdinal, outcome } = receipt;
    assert(typeof before.viewId === 'string' && before.viewId.length > 0 && numeric(before.ordinal) &&
      after.viewId === before.viewId && after.ordinal === before.ordinal, `${path}: rejected scan changed the durable boundary`);
    assert(typeof scannedViewId === 'string' && scannedViewId.length > 0 && numeric(lastPageOrdinal) && lastPageOrdinal > 0,
      `${path}: no page reached before invalidation`);
    if (receipt.scenario === 'stale-view') {
      assert(scannedViewId !== before.viewId && outcome === 'stale-view', `${path}: no fenced successor view`);
    } else {
      assert(scannedViewId === before.viewId && numeric(rejectedOrdinal) && rejectedOrdinal > lastPageOrdinal &&
        receipt.rowKind === 'notice' &&
        outcome === 'undecodable-row', `${path}: no later corrupt non-marker row rejection`);
    }
  }
  return cases;
}

export function verifyStorageReportInventory(input: unknown, inventory?: LedgerLifecycleInventory) {
  const report = record(input, 'storage report');
  assert(report.schemaVersion === 1 && report.complete === true, 'incomplete or unsupported storage report');
  assert.equal(report.ledgerLifecycleGate === true, inventory !== undefined, 'wrong serving inventory for the measurement pin');
  const optionA = verifyOptionAWarmWriterReport(report, inventory);
  const shutdown = inventory && verifyShutdownLease(report.shutdownLease, inventory.shutdown);
  const kinds = inventory?.kinds ?? (report.extendedServingGate === true ? extendedKinds : baselineKinds);
  const metadata = record(report.metadata, 'metadata');
  const trials = array(report.held_io, 'held_io').map((value, i) => record(value, `held_io[${i}]`));
  exact(trials.map((trial, i) => {
    const held = flag(trial.held, `held_io[${i}]/held`);
    assert(typeof trial.kind === 'string' && numeric(trial.trial), `held_io[${i}]: invalid kind or trial`);
    return `${trial.kind}/${held}/${trial.trial}`;
  }), kinds.flatMap(kind => [true, false].flatMap(held => Array.from({ length: held ? 10 : 3 }, (_, i) => `${kind}/${held}/${i + 1}`))),
  'required held I/O witness missing, duplicated, or filtered');
  for (const trial of trials) {
    const label = `${trial.kind}/${trial.held}/${trial.trial}`;
    const { enteredUs, releasedUs } = trial;
    const hold = readServingHold(trial, String(trial.kind), inventory, label);
    assert(numeric(enteredUs) && numeric(releasedUs) && enteredUs < releasedUs,
      `${label}: required storage barrier not witnessed`);
    if (optionA && trial.kind === 'warm_writer') {
      const held = trial.held === true;
      verifyOptionAWarmWriter(trial, hold, held, held && report.inlineControl === 'warm_writer', enteredUs, releasedUs, label);
    } else {
      assert(hold.success === true, `${label}: required storage barrier not witnessed`);
    }
    const probes = record(trial.probes, `${label}/probes`);
    for (const family of families) {
      const samples = probes[family];
      assert(size(samples, 24), `missing or malformed ${trial.kind}/${family} sample set`);
      for (const [i, value] of samples.entries()) {
        const sample = record(value, `${label}/${family}[${i}]`);
        assert(numeric(sample.scheduledUs) && typeof sample.timedOut === 'boolean' && typeof sample.refused === 'boolean' &&
          (sample.timedOut ? sample.observedLatencyUs === null : numeric(sample.observedLatencyUs)),
        `missing or malformed ${trial.kind}/${family} sample set`);
      }
    }
  }
  const summaries = array(report.held_io_summary, 'held_io_summary').map((value, i) => record(value, `held_io_summary[${i}]`));
  exact(summaries.flatMap((summary, i) => {
    const path = `held_io_summary[${i}]`;
    assert(typeof summary.kind === 'string', `${path}: missing kind`);
    return array(summary.cells, `${path}/cells`).map((value, j) => {
      const cell = record(value, `${path}/cells[${j}]`);
      const held = flag(cell.held, `${path}/cells[${j}]/held`);
      assert(numeric(cell.trials), `${path}/cells[${j}]: invalid trial count`);
      return `${summary.kind}/${held}/${cell.trials}`;
    });
  }), kinds.flatMap(kind => [`${kind}/true/10`, `${kind}/false/3`]), 'held I/O summary inventory mismatch');
  const warm = array(report.warm_latency, 'warm_latency').map((value, i) => {
    const { sockets, round, ...data } = record(value, `warm_latency[${i}]`);
    assert(numeric(sockets) && numeric(round), `warm_latency[${i}]: invalid sockets or round`);
    return { sockets, round, data };
  });
  exact(warm.map(({ sockets, round }) => `${sockets}/${round}`), rounds.slice(), 'warm latency rounds missing');
  for (const round of warm) {
    const rows = round.sockets === 64 ? 1000 : 2000;
    assert(round.data.rows === rows && round.data.socketDeliveries === rows * round.sockets &&
      size(round.data.samplesUs, rows) && round.data.samplesUs.every(sample => size(sample, 4) && sample.every(numeric)),
    'missing warm latency sample set');
  }
  const read = record(report.warm_read, 'warm_read');
  assert(size(read.samplesUs, 1000) && read.samplesUs.every(numeric), 'missing warm read sample set');
  const memory = record(report.memory, 'memory');
  const { rssBytes } = record(memory.idleAfterWarmup, 'memory/idleAfterWarmup');
  assert(memory.unit === 'bytes' && numeric(rssBytes) && rssBytes > 0 && numeric(memory.loadedPeakRssBytes) &&
    memory.loadedPeakRssBytes > 0, 'missing storage memory samples');
  return { metadata, heldIo: summaries, ...(shutdown && { shutdown }),
    warmLatency: warm.map(({ sockets, round, data: { samplesUs: _, ...summary } }) => ({ sockets, round, ...summary })),
    warmRead: read.summary, memory };
}

export function verifyShutdownLease(value: unknown, required: boolean) {
  if (!required) {
    assert(value === undefined, `${shutdownCell}: unexpected lease evidence`);
    return undefined;
  }
  assert(Array.isArray(value), `${shutdownCell}: missing lease evidence`);
  const evidence = (value as unknown[]).map((raw, i) => {
    const row = record(raw, `${shutdownCell}[${i}]`);
    const { scenario, enteredUs, deniedUs, releasedUs, retiredUs, acquiredUs, reopenedUs } = row;
    assert(typeof scenario === 'string', `${shutdownCell}[${i}]: missing scenario`);
    const path = `${shutdownCell}/${scenario}`;
    assert.equal(row.denial, 'in-use', `${path}: competing lease was not denied by the live holder`);
    assert(numeric(enteredUs) && numeric(deniedUs) && numeric(releasedUs) && numeric(retiredUs) &&
      numeric(acquiredUs) && numeric(reopenedUs) && enteredUs <= deniedUs && deniedUs < releasedUs &&
      releasedUs <= retiredUs && retiredUs <= acquiredUs && acquiredUs <= reopenedUs, `${path}: lease witness out of order`);
    if (scenario === 'terminal-close-failure') {
      assert(numeric(row.errorDroppedUs) && enteredUs <= row.errorDroppedUs && row.errorDroppedUs <= deniedUs &&
        row.retirement === 'process-exit', `${path}: no live exclusion after dropping the shutdown error`);
    } else {
      assert(row.retirement === 'physical-close', `${path}: no physical close witness`);
    }
    return { ...row, scenario };
  });
  assert.deepEqual(evidence.map(row => row.scenario).sort(), [...shutdownCases].sort(), `${shutdownCell}: missing or duplicate lease witness`);
  return { name: shutdownCell, evidence };
}
