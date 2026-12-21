import { expect, test } from 'bun:test';
import type {
  ChatPreambleSelectionTargetResponse,
  UpdateChatPreambleSelectionResponse,
} from '../../../contract/chat-preamble-selection-contracts.js';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { userContents } from '../../support/chat-assertions.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

test('[TLV5-PREAMBLE.10-SERVER-01] Save preserves an active turn and applies to its queued successor', async () => {
  await withIntegrationFixture('preamble-save-active-work', async fixture => {
    const { client } = fixture;
    const agent = fixture.directAgents.openAi;
    const model = fixture.fakeProviders.openAi;
    const title = 'Synthetic selection for the next input';
    const prefix = 'Synthetic preamble body for the next input';
    const catalog = await client.get<PreamblesSnapshot>('/api/v1/preambles');
    const { snapshot } = await client.post<{ snapshot: PreamblesSnapshot }>('/api/v1/preambles', {
      expectedRevision: catalog.revision,
      preamble: { title, content: prefix, enabled: false, scope: { type: 'global' } },
    });
    const id = snapshot.preambles.find(preamble => preamble.title === title)?.id;
    if (!id) throw new Error('Missing synthetic preamble');

    const chatId = fixture.newChatId();
    const opening = 'Synthetic active input';
    const successor = 'Synthetic queued input';
    const held = model.holdNext({ model: agent.provider.model });
    const started = await client.startDirectChat({
      chatId, content: opening, projectPath: fixture.executionDirs.project, agent, orderedPreambleIds: [],
    });
    expect((await held.received).lastUserText).toBe(opening);
    const queued = model.holdNext({ model: agent.provider.model });
    await client.enqueueNew(chatId, successor);

    const target = await client.get<ChatPreambleSelectionTargetResponse>(`/api/v1/chats/preambles?chatId=${chatId}`);
    const saved = await client.put<UpdateChatPreambleSelectionResponse>('/api/v1/chats/preambles', {
      chatId,
      transcriptViewId: target.transcriptViewId,
      clientRequestId: crypto.randomUUID(),
      clientMessageId: crypto.randomUUID(),
      expectedRevision: target.selection.revision,
      orderedPreambleIds: [id],
    });
    expect(saved).toMatchObject({ status: 'updated', selection: { revision: 1, orderedPreambleIds: [id] } });
    expect(model.requests()).toHaveLength(1);
    expect(userContents((await client.getMessages(chatId)).messages)).toEqual([opening]);

    expect(held.releaseText('Synthetic active answer')).toBeTrue();
    expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
    const next = await queued.received;
    expect(next.lastUserText).toBe(
      `<garcon-preambles version="1">\n${prefix}\n</garcon-preambles>\n\n<!-- garcon-preamble-input --> ${successor}`,
    );
    const cursor = client.markEvents();
    expect(queued.releaseText('Synthetic queued answer')).toBeTrue();
    expect((await client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');

    const history = await client.getMessages(chatId);
    expect(userContents(history.messages)).toEqual([opening, successor]);
    const queuedInput = history.messages.find(({ message }) => message.type === 'user-message' && message.content === successor);
    if (!queuedInput) throw new Error('Missing committed queued input');
    const applications = history.messages.filter(({ message }) => (
      message.type === 'transcript-notice' && message.detail?.type === 'preamble-application'
    ));
    expect(applications.map(({ ordinal }) => ordinal)).toEqual([queuedInput.ordinal - 1]);
  });
}, 60_000);
