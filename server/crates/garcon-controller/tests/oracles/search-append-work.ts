// Runs the original search controller, service and workers over an indexed transcript
// prefix and reports the work of a series of fixed appends: the rows read from the
// ledger, the frames sent to the indexer, and the rows the derived index gains.
//
//   bun server/crates/garcon-controller/tests/oracles/search-append-work.ts <small prefix> <large prefix> <appended rows> <appends>
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Database } from 'bun:sqlite';
import { AssistantMessage } from '../../../../../common/chat-types.ts';
import { TranscriptSearchService } from '../../../../legacy/server-agents/common/src/search/transcript-search-service.ts';
import { TranscriptSearchController } from '../../../../legacy/server/controller/chats/search/controller.ts';
import {
  transcriptViewId,
  type LedgerRowDraft,
  type TranscriptCommitEvent,
} from '../../../../legacy/server/controller/ledger/contracts.ts';
import { TranscriptLedgerStore } from '../../../../legacy/server/controller/ledger/store.ts';

type Deps = ConstructorParameters<typeof TranscriptSearchController>[0];

const CHAT = 'chat-0001';
const VIEW = transcriptViewId('view-chat-0001');
const AT = '2030-01-01T12:00:00.000Z';
const logger = { debug() {}, info() {}, warn() {}, error() {} };

function providerRow(ordinal: number, content: string): LedgerRowDraft {
  return { kind: 'provider-row', at: AT, providerMeta: null, message: new AssistantMessage(AT, content) };
}

function suffix(firstOrdinal: number, label: string, count: number): LedgerRowDraft[] {
  return Array.from({ length: count }, (_, index) => providerRow(firstOrdinal + index, `Synthetic suffix ${label} ${index}`));
}

// The indexer worker is real; the proxy counts the sync frames the service posts to it.
function countingWorkerFactory(count: (message: { type?: string; rows?: unknown[] }) => void) {
  return (role: 'indexer' | 'reader', moduleUrl: string): Worker => {
    const worker = new Worker(moduleUrl);
    if (role !== 'indexer') return worker;
    return new Proxy(worker, {
      set(target, property, value) {
        return Reflect.set(target, property, value);
      },
      get(target, property) {
        const value = Reflect.get(target, property);
        if (property === 'postMessage' && typeof value === 'function') {
          return (message: unknown) => {
            count(message as { type?: string; rows?: unknown[] });
            return value.call(target, message);
          };
        }
        return typeof value === 'function' ? value.bind(target) : value;
      },
    });
  };
}

async function waitFor(done: () => boolean | Promise<boolean>): Promise<void> {
  const deadline = performance.now() + 120_000;
  while (!(await done())) {
    if (performance.now() >= deadline) throw new Error('condition not reached');
    await Bun.sleep(2);
  }
}

async function measure(prefixRows: number, appendedRows: number, appends: number) {
  const workspace = mkdtempSync(join(tmpdir(), 'search-append-work-'));
  const store = new TranscriptLedgerStore(join(workspace, 'transcript-ledgers'));
  const work = { rowsRead: 0, frames: 0, frameRows: 0 };
  const replayRows = store.replayRows.bind(store);
  store.replayRows = (...args) => {
    const rows = replayRows(...args);
    work.rowsRead += rows.length;
    return rows;
  };
  let committed: (event: TranscriptCommitEvent) => void = () => {};
  const ledger: Deps['ledger'] = {
    existingCurrentView: (chatId) => store.existingCurrentView(chatId),
    highWatermark: (chatId) => store.highWatermark(chatId),
    replayRows: (...args) => store.replayRows(...args),
    subscribe: (listener) => {
      committed = listener;
      return () => {};
    },
  };
  const service = new TranscriptSearchService({
    workspaceDirectory: workspace,
    logger,
    workerFactory: countingWorkerFactory((message) => {
      if (message.type === 'sync-rows') {
        work.frames += 1;
        work.frameRows += message.rows?.length ?? 0;
      }
    }),
  });
  const controller = new TranscriptSearchController({
    service,
    ledger,
    logger,
    listChatIds: () => [CHAT],
    hasChat: (id) => id === CHAT,
    adoption: { async ensure() { throw new Error('unexpected adoption'); } },
  });
  let index: Database | null = null;
  const count = (table: string): number => (
    index!.query(`SELECT count(*) AS count FROM ${table}`).get() as { count: number }
  ).count;
  const settled = async () => {
    const status = controller.status();
    return status.activeChat === null && status.queuedJobs === 0
      && (await service.chatStates())[0]?.status === 'indexed';
  };
  try {
    store.initializeCurrentView(CHAT, {
      viewId: VIEW,
      contentStartOrdinal: 1,
      rows: Array.from({ length: prefixRows }, (_, index) => providerRow(index + 1, `Synthetic prefix ${index}`)),
    });
    await controller.start();
    index = new Database(join(workspace, 'transcript-search', 'index.sqlite'), { readonly: true });
    await waitFor(() => count('search_chunks') === prefixRows && settled());
    const series = [];
    for (let round = 1; round <= appends; round += 1) {
      work.rowsRead = 0;
      work.frames = 0;
      work.frameRows = 0;
      const before = { chunks: count('search_chunks'), fts: count('search_chunks_fts') };
      const rows = store.append(CHAT, VIEW, suffix(prefixRows + (round - 1) * appendedRows + 1, String(round), appendedRows));
      committed({ type: 'rows', chatId: CHAT, viewId: VIEW, rows, queuedInput: false });
      await waitFor(() => count('search_chunks') === before.chunks + appendedRows && settled());
      const state = (await service.chatStates())[0]!;
      series.push({
        rowsRead: work.rowsRead,
        frames: work.frames,
        frameRows: work.frameRows,
        chunks: count('search_chunks') - before.chunks,
        fts: count('search_chunks_fts') - before.fts,
        indexedThrough: state.indexedThrough,
        status: state.status,
      });
    }
    return {
      prefixRows,
      prefix: { chunks: count('search_chunks') - appends * appendedRows, fts: count('search_chunks_fts') - appends * appendedRows },
      series,
    };
  } finally {
    index?.close();
    await controller.close();
    store.close();
    rmSync(workspace, { recursive: true, force: true });
  }
}

export async function appendWork(options: { prefixes: [number, number]; appendedRows: number; appends: number }) {
  const runs = [];
  for (const prefixRows of options.prefixes) {
    runs.push(await measure(prefixRows, options.appendedRows, options.appends));
  }
  return { appendedRows: options.appendedRows, appends: options.appends, runs };
}

if (import.meta.main) {
  const [small, large, appendedRows, appends] = process.argv.slice(2).map(Number);
  console.log(JSON.stringify(await appendWork({
    prefixes: [small!, large!], appendedRows: appendedRows!, appends: appends!,
  })));
}
