import { mock } from 'bun:test';
import { Database } from 'bun:sqlite';
import assert from 'node:assert/strict';
import * as fs from 'node:fs/promises';
import { join } from 'node:path';
import { transcriptViewId, type LedgerRowDraft } from '../../../../legacy/server/controller/ledger/contracts.js';

const root = process.argv[2]!;
const row = 'synthetic-private-transcript-row';
const stageCause = 'synthetic-private-staging-error';
const originalFs = { ...fs };
const removal = Promise.withResolvers<void>();
const warn = console.warn;
console.warn = (...args: unknown[]) => {
  warn(...args);
  if (args[1] === 'Deleted transcript ledger removal failed; it is retried on the next start') {
    assert.equal((args[2] as NodeJS.ErrnoException).code, 'ENAMETOOLONG');
    removal.resolve();
  }
};
mock.module('node:fs/promises', () => ({
  ...originalFs,
  rm(target: Parameters<typeof fs.rm>[0], options?: Parameters<typeof fs.rm>[1]) {
    if (String(target).startsWith(join(root, '.trash', 'deleted-'))) {
      return originalFs.rm(join(root, `synthetic-private-target-${'x'.repeat(512)}`), options);
    }
    return originalFs.rm(target, options);
  },
}));

const { TranscriptLedgerStore } = await import('../../../../legacy/server/controller/ledger/store.js');
const draft: LedgerRowDraft = {
  at: '2026-01-01T00:00:00.000Z', kind: 'notice', message: row, detail: { type: 'diagnostic' },
};
const initialize = (store: InstanceType<typeof TranscriptLedgerStore>, chatId: string) => store.initializeCurrentView(chatId, {
  viewId: transcriptViewId(`${chatId}-view`), contentStartOrdinal: 1, rows: [draft],
});

const store = new TranscriptLedgerStore(root, { connectionCacheSize: 1 });
try {
  initialize(store, 'deleted');
  store.deleteChat('deleted');
  await removal.promise;

  initialize(store, 'evicted');
  const close = Database.prototype.close;
  let closeRefused = false;
  Database.prototype.close = function (...args: Parameters<typeof close>) {
    if (!closeRefused) {
      closeRefused = true;
      throw new Error('synthetic connection close failure');
    }
    return close.apply(this, args);
  };
  try {
    initialize(store, 'healthy');
    assert.equal(closeRefused, true);
    assert.throws(() => store.currentView('evicted'), { name: 'LedgerFencedError' });
  } finally {
    Database.prototype.close = close;
  }

  initialize(store, 'checkpointed');
  const exec = Database.prototype.exec;
  let checkpointRefused = false;
  Database.prototype.exec = function (sql: string) {
    if (sql === 'PRAGMA wal_checkpoint(PASSIVE)') {
      checkpointRefused = true;
      throw new Error('synthetic passive checkpoint failure');
    }
    return exec.call(this, sql);
  };
  try {
    store.closeChat('checkpointed');
    assert.equal(checkpointRefused, true);
  } finally {
    Database.prototype.exec = exec;
  }

  initialize(store, 'discard');
  const staging = transcriptViewId('discard-staging');
  await store.stageView('discard', { viewId: staging, contentStartOrdinal: 1, rows: [draft] });
  const db = new Database(join(root, 'discard', 'ledger.sqlite'));
  try {
    db.exec(`CREATE TRIGGER refuse_discard BEFORE DELETE ON transcript_rows BEGIN SELECT RAISE(ABORT, '${stageCause}'); END;`);
    await store.discardStagingView('discard', staging);
    assert.deepEqual(db.query("SELECT count(*) AS count FROM transcript_rows WHERE view_id = 'discard-staging'").get(), { count: 1 });
  } finally {
    db.close();
  }
} finally {
  store.close();
  console.warn = warn;
}

const { transcriptHistoryError } = await import('../../../../legacy/server/controller/routes/transcript-history-error.js');
const historyCause = 'synthetic-private-generic-history-error';
const response = transcriptHistoryError(new Error(historyCause), 'diagnostic-chat', new AbortController().signal);
assert.equal(response.status, 500);
const body = await response.json() as { errorCode?: unknown };
assert.equal(body.errorCode, 'INTERNAL_ERROR');
assert.ok(!JSON.stringify(body).includes(historyCause));
