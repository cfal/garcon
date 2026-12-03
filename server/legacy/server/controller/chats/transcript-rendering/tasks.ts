import { readFileSync } from 'fs';
import { parseStoredJson } from '../../../common/stored-json.js';
import { decodeClonedStoredRows } from '../../ledger/codec.js';
import { ledgerRowToMessage } from '../../ledger/presentation.js';
import type { ChatMessage } from '../../../../../../common/chat-types.js';
import { renderSharedChatText } from '../shares/transcript.ts';
import { withholdExecutionContext } from '../shares/public-messages.ts';
import {
  decodeLegacyShareSnapshot,
  decodeShareSnapshot,
  encodeShareSnapshot,
  type ShareSnapshotHeader,
} from '../shares/snapshot-format.js';
import {
  buildTranscriptExportResponse,
  type TranscriptExportDocumentRequest,
} from '../transcript-export/document.js';

export interface RenderedShareSnapshot {
  readonly header: ShareSnapshotHeader;
  readonly snapshot: Uint8Array;
  readonly text: Uint8Array;
}

// A share's stored snapshot: one JSON document from before messages moved one per line,
// or the line-delimited form.
export type ShareSnapshotFormat = 'document' | 'lines';

export interface ShareSnapshotRenderRequest {
  readonly header: Omit<ShareSnapshotHeader, 'messageCount'>;
  readonly contentStartOrdinal?: number;
}

// Task parameters exclude the transcript items, which cross to the Worker separately in
// bounded batches as stored ledger rows. A share upgrade carries no items: the Worker reads
// the stored snapshot file itself, so the controller neither decodes nor clones it.
export type TranscriptRenderingTask =
  | ({ readonly kind: 'render-transcript-export' } & TranscriptExportDocumentRequest)
  | ({ readonly kind: 'render-share-snapshot' } & ShareSnapshotRenderRequest)
  | {
    readonly kind: 'upgrade-share-snapshot';
    readonly shareToken: string;
    readonly format: ShareSnapshotFormat;
    readonly snapshotPath: string;
  };

export type TranscriptRenderingTaskKind = TranscriptRenderingTask['kind'];

export interface TranscriptRenderingResults {
  // The complete JSON response body.
  readonly 'render-transcript-export': Uint8Array<ArrayBuffer>;
  readonly 'render-share-snapshot': RenderedShareSnapshot;
  readonly 'upgrade-share-snapshot': RenderedShareSnapshot | null;
}

type TaskHandlers = {
  readonly [K in TranscriptRenderingTaskKind]: (
    task: Extract<TranscriptRenderingTask, { readonly kind: K }>,
    items: readonly unknown[],
  ) => TranscriptRenderingResults[K];
};

const encoder = new TextEncoder();

const TASK_HANDLERS: TaskHandlers = {
  'render-transcript-export': ({ kind: _kind, ...request }, items) => encoder.encode(
    JSON.stringify(buildTranscriptExportResponse(request, decodeClonedStoredRows(items))),
  ),
  'render-share-snapshot': ({ header, contentStartOrdinal = 1 }, items) => {
    const messages: ChatMessage[] = [];
    let frozen = 0;
    for (const row of decodeClonedStoredRows(items)) {
      const message = ledgerRowToMessage(row);
      if (!message) continue;
      messages.push(message);
      if (row.ordinal < contentStartOrdinal) frozen++;
    }
    return renderShareSnapshot({ ...header, messageCount: messages.length,
      ...(frozen && frozen < messages.length ? { frozenMessageCount: frozen } : {}) }, messages);
  },
  'upgrade-share-snapshot': ({ shareToken, format, snapshotPath }, items) => {
    if (items.length !== 0) throw new Error('Transcript rendering received unexpected share snapshot items');
    const stored = decodeStoredShareSnapshot(shareToken, format, readFileSync(snapshotPath, 'utf8'));
    if (!stored) return null;
    const { messages, ...header } = stored;
    return renderShareSnapshot({ ...header, messageCount: messages.length }, messages);
  },
};

export const TRANSCRIPT_RENDERING_TASK_KINDS = Object.keys(TASK_HANDLERS) as readonly TranscriptRenderingTaskKind[];

export function runTranscriptRenderingTask<K extends TranscriptRenderingTaskKind>(
  task: Extract<TranscriptRenderingTask, { readonly kind: K }>,
  items: readonly unknown[],
): TranscriptRenderingResults[K] {
  const handler = TASK_HANDLERS[task.kind] as TaskHandlers[K];
  return handler(task, items);
}

function decodeStoredShareSnapshot(
  shareToken: string,
  format: ShareSnapshotFormat,
  text: string,
): (Omit<ShareSnapshotHeader, 'messageCount'> & { readonly messages: readonly unknown[] }) | null {
  if (format === 'document') {
    return decodeLegacyShareSnapshot(shareToken, parseStoredJson(text, 'Share snapshot'));
  }
  const stored = decodeShareSnapshot(shareToken, text);
  if (!stored) return null;
  const { messageCount: _messageCount, ...header } = stored.header;
  return { ...header, messages: stored.messages.map(line => parseStoredJson(line, 'Share message')) };
}

// Every artifact a share writes, the public snapshot and its plain text, holds the
// projected messages.
function renderShareSnapshot(header: ShareSnapshotHeader, storedMessages: readonly unknown[]): RenderedShareSnapshot {
  const messages = storedMessages.map(withholdExecutionContext);
  return {
    header,
    snapshot: encoder.encode(encodeShareSnapshot(header, messages)),
    text: encoder.encode(renderSharedChatText({ ...header, messages: [...messages] })),
  };
}
