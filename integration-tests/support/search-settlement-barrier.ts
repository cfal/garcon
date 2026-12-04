import type { TranscriptSearchStatusV1 } from '../../contract/chat-search.js';
import type { TranscriptSearchStatusMessage } from '../../contract/ws-events.js';
import type { GarconTestClient } from './garcon-client.js';

function isSettled(status: TranscriptSearchStatusV1, indexed: number): boolean {
  const { phase, chats, queuedJobs, resync, backlogRows } = status;
  return phase === 'ready' && queuedJobs === 0 && backlogRows === 0 && resync === null
    && chats.total === indexed && chats.indexed === indexed
    && chats.pending === 0 && chats.failed === 0 && chats.unindexed === 0;
}

export function waitForIndexedAppend(
  client: GarconTestClient,
  afterIndex: number,
  operation: string,
) {
  let rebuilding = false;
  return client.waitForEvent((event): event is TranscriptSearchStatusMessage => {
    if (event.type !== 'transcript-search-status') return false;
    const { phase, queuedJobs, resync } = event.status;
    if (phase === 'rebuilding' && queuedJobs > 0 && resync === null) rebuilding = true;
    return rebuilding && isSettled(event.status, 1);
  }, `${operation} search status (rebuilding then ready, 1 indexed, no jobs or resync)`, { afterIndex });
}
