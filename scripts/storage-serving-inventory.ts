import assert from 'node:assert/strict';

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

export function verifyShutdownLease(value: unknown, required: boolean) {
  if (!required) {
    assert(value === undefined, `${shutdownCell}: unexpected lease evidence`);
    return undefined;
  }
  assert(Array.isArray(value), `${shutdownCell}: missing lease evidence`);
  const evidence = value.map(row => {
    assert(row && typeof row === 'object' && !Array.isArray(row), `${shutdownCell}: invalid lease witness`);
    const { scenario, enteredUs, deniedUs, releasedUs, retiredUs, acquiredUs, reopenedUs } = row;
    const path = `${shutdownCell}/${scenario}`;
    assert.equal(row.denial, 'in-use', `${path}: competing lease was not denied by the live holder`);
    const ordered = [enteredUs, deniedUs, releasedUs, retiredUs, acquiredUs, reopenedUs];
    assert(ordered.every(at => Number.isSafeInteger(at) && at >= 0) && enteredUs <= deniedUs && deniedUs < releasedUs &&
      releasedUs <= retiredUs && retiredUs <= acquiredUs && acquiredUs <= reopenedUs, `${path}: lease witness out of order`);
    if (scenario === 'terminal-close-failure') {
      assert(Number.isSafeInteger(row.errorDroppedUs) && enteredUs <= row.errorDroppedUs && row.errorDroppedUs <= deniedUs &&
        row.retirement === 'process-exit', `${path}: no live exclusion after dropping the shutdown error`);
    } else {
      assert(row.retirement === 'physical-close', `${path}: no physical close witness`);
    }
    return row;
  });
  assert.deepEqual(evidence.map(row => row.scenario).sort(), [...shutdownCases].sort(), `${shutdownCell}: missing or duplicate lease witness`);
  return { name: shutdownCell, evidence };
}
