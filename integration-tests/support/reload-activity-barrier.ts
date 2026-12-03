import type { ChatActivityUpdatedMessage, ChatTranscriptReplacedMessage } from '../../contract/ws-events.js';
import type { GarconTestClient } from './garcon-client.js';

export async function waitForReloadIdleActivity(client: GarconTestClient, chatId: string, reloadCursor: number): Promise<void> {
  const replacement = await client.waitForEvent(
    (event): event is ChatTranscriptReplacedMessage => event.type === 'chat-transcript-replaced' && event.chatId === chatId,
    'reloaded transcript replacement', { afterIndex: reloadCursor },
  );
  // The reload reply can precede the outcome repair's activity publication.
  await client.waitForEventCount(
    (event): event is ChatActivityUpdatedMessage =>
      event.type === 'chat-activity-updated' && event.chatId === chatId && event.activityStatus === null,
    2, 'replacement activity and outcome repair', { afterIndex: client.events().lastIndexOf(replacement) + 1 },
  );
}
