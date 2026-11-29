import { expect, test } from 'bun:test';
import { fileURLToPath } from 'node:url';
import type { UpdateChatTitleResponse } from '../../../common/chat-title-contracts.js';
import type { ChatTitleUpdatedMessage } from '../../../common/ws-events.js';
import workspace from '../../../rust/parity/scenarios/workspace-seeded.json';
import { startServer } from '../../../rust/parity/src/environment.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import { controllerLaunch } from '../../support/garcon-process.js';
import { recordSuiteLaunch } from '../../support/suite-launch-evidence.js';

test('a committed session name is broadcast to connected clients', async () => {
  const chatId = '1000000000000001';
  const title = 'Synthetic session name';
  const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
  const launch = controllerLaunch(repoRoot);
  const server = await startServer(repoRoot, { label: launch.controller, command: launch.command }, {
    files: workspace.server.files,
    environment: launch.environment,
  });
  let client: GarconTestClient | undefined;
  try {
    await recordSuiteLaunch('controller', launch.controller);
    client = await GarconTestClient.connect(server.baseUrl, { authToken: server.token });
    const cursor = client.markEvents();
    expect(await client.put<UpdateChatTitleResponse>('/api/v1/app/session-name', { chatId, title }))
      .toEqual({ success: true, chatId, title, changed: true });
    const event = await client.waitForEvent(
      (message): message is ChatTitleUpdatedMessage =>
        message.type === 'chat-title-updated' && message.chatId === chatId,
      'session name broadcast',
      { afterIndex: cursor, timeoutMs: 3_000 },
    );
    expect(event.title).toBe(title);
  } finally {
    try { await client?.close(); }
    finally { await server.stop(); }
  }
});
