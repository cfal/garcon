import { describe, expect, test } from 'bun:test';
import type {
  ChatPreambleSelectionTargetResponse,
  PreambleSelectionPreviewResponse,
  UpdateChatPreambleSelectionResponse,
} from '../../../contract/chat-preamble-selection-contracts.js';
import type { PreambleDefinitionInput, PreamblesSnapshot } from '../../../contract/preambles.js';
import type { ChatPreamblesInvalidatedMessage } from '../../../contract/ws-events.js';
import { messagesOfType, userContents } from '../../support/chat-assertions.js';
import type { ChatMessagesPage } from '../../support/garcon-client.js';
import { GarconApiError } from '../../support/garcon-client.js';
import {
  type IntegrationFixture,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';

const MISSING_ID = '936903ad-8b98-43eb-a7d4-c17ce0dc18d8';

async function createPreamble(
  fixture: IntegrationFixture,
  preamble: PreambleDefinitionInput,
): Promise<PreamblesSnapshot> {
  const catalog = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
  return (await fixture.client.post<{ snapshot: PreamblesSnapshot }>('/api/v1/preambles', {
    expectedRevision: catalog.revision,
    preamble,
  })).snapshot;
}

function preambleId(catalog: PreamblesSnapshot, title: string): string {
  const id = catalog.preambles.find((preamble) => preamble.title === title)?.id;
  if (!id) throw new Error(`Preamble was not created: ${title}`);
  return id;
}

function globalDefinition(
  title: string,
  content: string,
  filters: Pick<PreambleDefinitionInput, 'agentIds' | 'tagFilter'> = {},
): PreambleDefinitionInput {
  return { enabled: true, title, content, scope: { type: 'global' }, ...filters };
}

function selectionTarget(fixture: IntegrationFixture, chatId: string) {
  return fixture.client.get<ChatPreambleSelectionTargetResponse>(
    `/api/v1/chats/preambles?chatId=${chatId}`,
  );
}

function saveSelection(
  fixture: IntegrationFixture,
  request: Parameters<typeof fixture.client.put>[1] & Record<string, unknown>,
) {
  return fixture.client.put<UpdateChatPreambleSelectionResponse>('/api/v1/chats/preambles', request);
}

function updateNotices(page: ChatMessagesPage) {
  return messagesOfType(page.messages, 'transcript-notice').filter(
    (message) => message.detail?.type === 'preamble-selection-changed',
  );
}

function applicationNotices(page: ChatMessagesPage) {
  return messagesOfType(page.messages, 'transcript-notice').filter(
    (message) => message.detail?.type === 'preamble-application',
  );
}

describe('per-chat preambles', () => {
  test('send and queue add preambles in order and only queue writes an update notice', async () => {
    await withIntegrationFixture('add-preambles', async fixture => {
      const { client, fakeProviders: { openAi }, directAgents: { openAi: agent } } = fixture;
      const chatId = fixture.newChatId();
      const first = preambleId(await createPreamble(fixture, globalDefinition('First', 'FIRST_BODY')), 'First');
      const second = preambleId(await createPreamble(fixture, globalDefinition('Second', 'SECOND_BODY')), 'Second');
      const opening = openAi.holdNext({ lastUserText: 'Start' });
      const start = await client.startDirectChat({
        chatId, content: 'Start', agent, projectPath: fixture.dirs.project, orderedPreambleIds: [],
      });
      await opening.received;
      expect(opening.releaseText('Ready')).toBeTrue();
      await client.waitForTurnTerminal(chatId, start.turnId);

      const direct = openAi.holdNext({ matchesLastUserText: text => text.endsWith('Direct') });
      const turn = await client.runChat({
        ...client.directRunRequest({ chatId, content: 'Direct', agent }), addPreambleIds: [first],
      });
      expect((await direct.received).lastUserText).toContain('FIRST_BODY');
      expect(updateNotices(await client.getMessages(chatId))).toHaveLength(0);
      const queued = openAi.holdNext({ matchesLastUserText: text => text.endsWith('Queued') });
      await client.enqueue({ chatId, content: 'Queued', clientRequestId: crypto.randomUUID(), addPreambleIds: [second, first] });
      expect((await selectionTarget(fixture, chatId)).selection).toEqual({ revision: 2, orderedPreambleIds: [first, second] });
      expect(updateNotices(await client.getMessages(chatId))).toHaveLength(1);
      expect(direct.releaseText('Done')).toBeTrue();
      await client.waitForTurnTerminal(chatId, turn.turnId);
      expect((await queued.received).lastUserText).toContain('FIRST_BODY\n\nSECOND_BODY');
      const cursor = client.markEvents();
      expect(queued.releaseText('Done')).toBeTrue();
      await client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor });
    });
  }, 60_000);

  test('[PREAMBLE-SELECTION.02-SERVER-01] saves a changed selection, notices it, and applies it in chat order on the next ordinary input', async () => {
    await withIntegrationFixture('preambles', async (fixture) => {
      let catalog = await createPreamble(fixture, globalDefinition('First', 'SYNTHETIC_FIRST_BODY'));
      catalog = await createPreamble(fixture, {
        ...globalDefinition('Second', 'SYNTHETIC_SECOND_BODY'),
        enabled: false,
      });
      const idFirst = preambleId(catalog, 'First');
      const idSecond = preambleId(catalog, 'Second');
      expect(idFirst).not.toEqual(idSecond);

      const chatId = fixture.newChatId();
      const held = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const started = await fixture.client.startDirectChat({
        chatId,
        content: 'initial prompt without preambles',
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
        orderedPreambleIds: [],
      });
      const firstRequest = await held.received;
      expect(firstRequest.lastUserText).not.toContain('<garcon-preambles');
      expect(held.releaseText('initial synthetic response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(chatId, started.turnId);

      const target = await selectionTarget(fixture, chatId);
      expect(target.selection).toEqual({ revision: 0, orderedPreambleIds: [] });

      const eventsCursor = fixture.client.markEvents();
      const saved = await saveSelection(fixture, {
        chatId,
        transcriptViewId: target.transcriptViewId,
        clientRequestId: 'selection-req-1',
        clientMessageId: 'selection-msg-1',
        expectedRevision: 0,
        orderedPreambleIds: [idSecond, idFirst],
      });
      expect(saved.status).toBe('updated');
      expect(saved.selection).toEqual({ revision: 1, orderedPreambleIds: [idSecond, idFirst] });
      expect(saved.projection.eligiblePreambles.map((entry) => entry.title))
        .toEqual(['Second', 'First']);

      const invalidation = await fixture.client.waitForEvent(
        (event): event is ChatPreamblesInvalidatedMessage =>
          event.type === 'chat-preambles-invalidated' && event.chatId === chatId,
        'chat selection invalidation',
        { afterIndex: eventsCursor },
      );
      expect(invalidation.revision).toBe(1);

      const afterSave = await fixture.client.getMessages(chatId);
      expect(updateNotices(afterSave).map((entry) => entry.detail)).toEqual([{
        type: 'preamble-selection-changed',
        preambles: [
          { id: idSecond, title: 'Second' },
          { id: idFirst, title: 'First' },
        ],
      }]);

      const applyHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const applied = await fixture.client.runDirectChat({
        chatId,
        content: 'regular prompt after selection change',
        agent: fixture.directAgents.openAi,
      });
      const applyRequest = await applyHeld.received;
      expect(applyRequest.lastUserText.startsWith(
        '<garcon-preambles version="1">\nSYNTHETIC_SECOND_BODY\n\nSYNTHETIC_FIRST_BODY\n</garcon-preambles>\n\n<!-- garcon-preamble-input --> ',
      )).toBeTrue();
      expect(applyRequest.lastUserText.indexOf('SYNTHETIC_SECOND_BODY'))
        .toBeLessThan(applyRequest.lastUserText.indexOf('SYNTHETIC_FIRST_BODY'));
      expect(applyHeld.releaseText('second synthetic response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(chatId, applied.turnId);

      const history = await fixture.client.getMessages(chatId);
      expect(applicationNotices(history).map((entry) => (
        entry.detail?.type === 'preamble-application'
          ? entry.detail.preambles.map((preamble) => preamble.title)
          : []
      ))).toEqual([['Second', 'First']]);
      expect(updateNotices(history)).toHaveLength(1);
      expect(JSON.stringify(history)).not.toContain('SYNTHETIC_FIRST_BODY');
      expect(JSON.stringify(history)).not.toContain('SYNTHETIC_SECOND_BODY');

      const laterHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const later = await fixture.client.runDirectChat({
        chatId,
        content: 'ordinary follow-up',
        agent: fixture.directAgents.openAi,
      });
      const laterRequest = await laterHeld.received;
      expect(laterRequest.lastUserText).not.toContain('<garcon-preambles');
      expect(laterHeld.releaseText('third synthetic response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(chatId, later.turnId);
      expect(applicationNotices(await fixture.client.getMessages(chatId))).toHaveLength(1);
    });
  });

  test('[PREAMBLE-SELECTION.02-SERVER-02] saving an empty selection notices None applicable and consumes the boundary without an application', async () => {
    await withIntegrationFixture('preambles', async (fixture) => {
      const defaultsCatalog = await createPreamble(fixture, globalDefinition('Global only', 'SYNTHETIC_GLOBAL_BODY'));

      const chatId = fixture.newChatId();
      const held = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const started = await fixture.client.startDirectChat({
        chatId,
        content: 'start with defaults',
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await held.received;
      expect(held.releaseText('defaults response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(chatId, started.turnId);

      const target = await selectionTarget(fixture, chatId);
      expect(target.selection.orderedPreambleIds).toEqual([
        preambleId(defaultsCatalog, 'Global only'),
      ]);

      const saved = await saveSelection(fixture, {
        chatId,
        transcriptViewId: target.transcriptViewId,
        clientRequestId: 'selection-empty-1',
        clientMessageId: 'selection-empty-msg-1',
        expectedRevision: 0,
        orderedPreambleIds: [],
      });
      expect(saved.status).toBe('updated');

      const afterSave = await fixture.client.getMessages(chatId);
      expect(updateNotices(afterSave).map((entry) => entry.detail)).toEqual([{
        type: 'preamble-selection-changed',
        preambles: [],
      }]);

      const held2 = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const followUp = await fixture.client.runDirectChat({
        chatId,
        content: 'prompt with none enabled',
        agent: fixture.directAgents.openAi,
      });
      const request = await held2.received;
      expect(request.lastUserText).not.toContain('<garcon-preambles');
      expect(held2.releaseText('none enabled response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(chatId, followUp.turnId);

      const history = await fixture.client.getMessages(chatId);
      expect(applicationNotices(history)).toHaveLength(1);
      const boundaryProofUser = userContents(history.messages).at(-1);
      expect(boundaryProofUser).toBe('prompt with none enabled');
    });
  });

  test('[PREAMBLE-SELECTION.02-SERVER-03] conflicts by revision, replays duplicates, and rejects unsafe compositions', async () => {
    await withIntegrationFixture('preambles', async (fixture) => {
      await createPreamble(fixture, globalDefinition('First', 'SYNTHETIC_FIRST_BODY'));

      const chatId = fixture.newChatId();
      const held = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const started = await fixture.client.startDirectChat({
        chatId,
        content: 'initial',
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
        orderedPreambleIds: [],
      });
      await held.received;
      expect(held.releaseText('response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(chatId, started.turnId);

      const target = await selectionTarget(fixture, chatId);
      const request = {
        chatId,
        transcriptViewId: target.transcriptViewId,
        clientRequestId: 'selection-rev-1',
        clientMessageId: 'selection-rev-msg-1',
        expectedRevision: 4,
        orderedPreambleIds: [],
      };
      let conflict: unknown;
      try {
        await saveSelection(fixture, request);
      } catch (error) {
        conflict = error;
      }
      expect(conflict).toBeInstanceOf(GarconApiError);
      expect(conflict).toMatchObject({
        status: 409,
        body: { errorCode: 'PREAMBLE_SELECTION_REVISION_CONFLICT', retryable: true },
      });

      const conflictCatalog = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      const conflictFirstId = preambleId(conflictCatalog, 'First');
      const saved = await saveSelection(fixture, {
        ...request,
        expectedRevision: 0,
        orderedPreambleIds: [conflictFirstId],
      });
      expect(saved.status).toBe('updated');

      const duplicate = await saveSelection(fixture, {
        ...request,
        expectedRevision: 0,
        orderedPreambleIds: [conflictFirstId],
      });
      expect(duplicate.status).toBe('duplicate');
      expect(duplicate.mutationRevision).toBe(1);
      const history = await fixture.client.getMessages(chatId);
      expect(updateNotices(history)).toHaveLength(1);

      let unsafe: unknown;
      try {
        await saveSelection(fixture, {
          chatId,
          transcriptViewId: target.transcriptViewId,
          clientRequestId: 'selection-unsafe-1',
          clientMessageId: 'selection-unsafe-msg-1',
          expectedRevision: 1,
          orderedPreambleIds: ['not-a-uuid'],
        });
      } catch (error) {
        unsafe = error;
      }
      expect(unsafe).toBeInstanceOf(GarconApiError);
      expect(unsafe).toMatchObject({
        status: 400,
      });
    });
  });

  test('[PREAMBLE-SELECTION.02-SERVER-04] forks copy the source selection and deleted IDs stay saved as missing', async () => {
    await withIntegrationFixture('preambles', async (fixture) => {
      await createPreamble(fixture, globalDefinition('First', 'SYNTHETIC_FIRST_BODY'));
      const forkCatalog = await createPreamble(fixture, globalDefinition('Second', 'SYNTHETIC_SECOND_BODY'));
      const forkFirstId = preambleId(forkCatalog, 'First');
      const forkSecondId = preambleId(forkCatalog, 'Second');

      const sourceChatId = fixture.newChatId();
      const held = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const started = await fixture.client.startDirectChat({
        chatId: sourceChatId,
        content: 'source initial',
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
        orderedPreambleIds: [forkSecondId, forkFirstId],
      });
      await held.received;
      expect(held.releaseText('source response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(sourceChatId, started.turnId);

      const forkChatId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId, chatId: forkChatId });
      const forkTarget = await selectionTarget(fixture, forkChatId);
      expect(forkTarget.selection).toEqual({ revision: 0, orderedPreambleIds: [forkSecondId, forkFirstId] });

      await fixture.client.delete('/api/v1/preambles', {
        expectedRevision: forkCatalog.revision,
        id: forkSecondId,
      });
      const afterDelete = await selectionTarget(fixture, forkChatId);
      expect(afterDelete.selection.orderedPreambleIds).toEqual([forkSecondId, forkFirstId]);
      expect(afterDelete.projection.unavailable).toContainEqual({
        id: forkSecondId,
        reason: 'missing',
      });
      expect(afterDelete.projection.eligiblePreambles.map((entry) => entry.title)).toEqual(['First']);

      const forkHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const forkTurn = await fixture.client.runDirectChat({
        chatId: forkChatId,
        content: 'fork first prompt',
        agent: fixture.directAgents.openAi,
      });
      const forkRequest = await forkHeld.received;
      expect(forkRequest.lastUserText).toContain('SYNTHETIC_FIRST_BODY');
      expect(forkRequest.lastUserText).not.toContain('SYNTHETIC_SECOND_BODY');
      expect(forkHeld.releaseText('fork response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(forkChatId, forkTurn.turnId);

      const history = await fixture.client.getMessages(forkChatId);
      expect(applicationNotices(history).at(-1)?.detail).toMatchObject({
        preambles: [{ id: forkFirstId, title: 'First' }],
      });

      await createPreamble(fixture, globalDefinition('Resurrected', 'SYNTHETIC_RESURRECTED_BODY'));
      const snapshot = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      expect(snapshot.preambles.map((preamble) => preamble.id)).not.toContain(forkSecondId);
    });
  });

  test('[PREAMBLE-SELECTION.02-SERVER-05] previews and creation share automatic filters while explicit drafts bypass them', async () => {
    await withIntegrationFixture('preambles', async (fixture) => {
      await createPreamble(fixture, globalDefinition('First', 'SYNTHETIC_FIRST_BODY'));
      const agentId = fixture.directAgents.openAi.agentId;
      await createPreamble(fixture, globalDefinition(
        'Matching agent',
        'SYNTHETIC_MATCHING_AGENT_BODY',
        { agentIds: [agentId] },
      ));
      await createPreamble(fixture, globalDefinition(
        'Other agent',
        'SYNTHETIC_OTHER_AGENT_BODY',
        { agentIds: ['codex'] },
      ));
      await createPreamble(fixture, globalDefinition(
        'Any tag',
        'SYNTHETIC_ANY_TAG_BODY',
        { tagFilter: { mode: 'any', tags: ['backend', 'frontend'] } },
      ));
      await createPreamble(fixture, globalDefinition(
        'All tags',
        'SYNTHETIC_ALL_TAGS_BODY',
        { tagFilter: { mode: 'all', tags: ['backend', 'reviewed'] } },
      ));
      await createPreamble(fixture, {
        ...globalDefinition('Manual only', 'SYNTHETIC_MANUAL_BODY'),
        enabled: false,
      });
      const currentPreviewCatalog = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      const firstId = preambleId(currentPreviewCatalog, 'First');
      const matchingAgentId = preambleId(currentPreviewCatalog, 'Matching agent');
      const otherAgentId = preambleId(currentPreviewCatalog, 'Other agent');
      const anyTagId = preambleId(currentPreviewCatalog, 'Any tag');
      const allTagsId = preambleId(currentPreviewCatalog, 'All tags');
      const manualId = preambleId(currentPreviewCatalog, 'Manual only');

      const untagged = await fixture.client.post<PreambleSelectionPreviewResponse>(
        '/api/v1/preambles/selection-preview',
        { executorId: fixture.client.executorId, projectPath: fixture.dirs.project, agentId, tags: [] },
      );
      expect(untagged.orderedPreambleIds).toEqual([firstId, matchingAgentId]);

      const defaults = await fixture.client.post<PreambleSelectionPreviewResponse>(
        '/api/v1/preambles/selection-preview',
        { executorId: fixture.client.executorId, projectPath: fixture.dirs.project, agentId, tags: ['backend'] },
      );
      expect(defaults.orderedPreambleIds).toEqual([firstId, matchingAgentId, anyTagId]);
      expect(defaults.projection.eligiblePreambles).toHaveLength(3);
      expect(JSON.stringify(defaults)).not.toContain('SYNTHETIC_FIRST_BODY');

      const allTags = await fixture.client.post<PreambleSelectionPreviewResponse>(
        '/api/v1/preambles/selection-preview',
        { executorId: fixture.client.executorId, projectPath: fixture.dirs.project, agentId, tags: ['backend', 'reviewed'] },
      );
      expect(allTags.orderedPreambleIds).toEqual([
        firstId,
        matchingAgentId,
        anyTagId,
        allTagsId,
      ]);

      const explicit = await fixture.client.post<PreambleSelectionPreviewResponse>(
        '/api/v1/preambles/selection-preview',
        { executorId: fixture.client.executorId,
          projectPath: fixture.dirs.project,
          agentId,
          tags: [],
          orderedPreambleIds: [allTagsId!, otherAgentId!, manualId!, MISSING_ID],
        },
      );
      expect(explicit.orderedPreambleIds).toEqual([allTagsId, otherAgentId, manualId, MISSING_ID]);
      expect(explicit.projection.eligiblePreambles.map((entry) => entry.title))
        .toEqual(['All tags', 'Other agent', 'Manual only']);
      expect(explicit.projection.unavailable).toEqual([{ id: MISSING_ID, reason: 'missing' }]);

      const snapshotBefore = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      await fixture.client.post<PreambleSelectionPreviewResponse>(
        '/api/v1/preambles/selection-preview',
        { executorId: fixture.client.executorId, projectPath: fixture.dirs.project, agentId, tags: [] },
      );
      expect(await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles')).toEqual(snapshotBefore);

      const automaticChatId = fixture.newChatId();
      const automaticHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const automaticStart = await fixture.client.startChat({
        ...fixture.client.directStartRequest({
          chatId: automaticChatId,
          content: 'automatic filter prompt',
          projectPath: fixture.dirs.project,
          agent: fixture.directAgents.openAi,
        }),
        tags: ['backend'],
      });
      const automaticRequest = await automaticHeld.received;
      expect(automaticRequest.lastUserText).toContain('SYNTHETIC_FIRST_BODY');
      expect(automaticRequest.lastUserText).toContain('SYNTHETIC_MATCHING_AGENT_BODY');
      expect(automaticRequest.lastUserText).toContain('SYNTHETIC_ANY_TAG_BODY');
      expect(automaticRequest.lastUserText).not.toContain('SYNTHETIC_OTHER_AGENT_BODY');
      expect(automaticRequest.lastUserText).not.toContain('SYNTHETIC_ALL_TAGS_BODY');
      expect(automaticRequest.lastUserText).not.toContain('SYNTHETIC_MANUAL_BODY');
      expect(automaticHeld.releaseText('automatic response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(automaticChatId, automaticStart.turnId);
      expect((await selectionTarget(fixture, automaticChatId)).selection.orderedPreambleIds)
        .toEqual(defaults.orderedPreambleIds);

      const explicitChatId = fixture.newChatId();
      const explicitHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const explicitStart = await fixture.client.startDirectChat({
        chatId: explicitChatId,
        content: 'explicit filter bypass prompt',
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
        orderedPreambleIds: [allTagsId!, otherAgentId!, manualId!],
      });
      const explicitRequest = await explicitHeld.received;
      expect(explicitRequest.lastUserText).toContain('SYNTHETIC_ALL_TAGS_BODY');
      expect(explicitRequest.lastUserText).toContain('SYNTHETIC_OTHER_AGENT_BODY');
      expect(explicitRequest.lastUserText).toContain('SYNTHETIC_MANUAL_BODY');
      expect(explicitHeld.releaseText('explicit response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(explicitChatId, explicitStart.turnId);
    });
  });
});
