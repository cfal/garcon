import { describe, expect, test } from 'bun:test';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  ChatPreambleSelectionTargetResponse,
  UpdateChatPreambleSelectionResponse,
} from '../../../contract/chat-preamble-selection-contracts.js';
import type {
  Preamble,
  PreambleDefinitionInput,
  PreamblesMutationResponse,
  PreamblesSnapshot,
} from '../../../contract/preambles.js';
import type { ScheduledPromptDefinitionInput } from '../../../contract/scheduled-prompts.js';
import type { AgentRunFailedMessage } from '../../../contract/ws-events.js';
import { messagesOfType, userContents } from '../../support/chat-assertions.js';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import { withTimeout } from '../../support/deferred.js';
import { completeScript, prepareScriptWorkspace } from '../../support/garcon-script.js';
import type { ChatMessagesPage } from '../../support/garcon-client.js';
import { GarconApiError } from '../../support/garcon-client.js';
import {
  type IntegrationFixture,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const BUNDLED_PREAMBLES = [
  { id: 'cd0161e4-f5ab-4f2e-ab25-1db7347d742b', title: 'garcon-captain' },
  { id: 'f12a27a5-3ae9-455e-acfe-058123a61a5c', title: 'garcon-agent' },
  { id: 'e553cc77-d8e1-4694-be4a-79b9eacb688e', title: 'garcon-task' },
  { id: 'c1f63d3a-573c-4f1c-a0d8-1461eef8bd8e', title: 'garcon-message' },
  { id: '0b1f11f5-07ed-4b7c-a4d8-d1f50e1a3a41', title: 'garcon-schedule' },
  { id: 'b8d27419-1996-4e4a-a339-598a0c5aae78', title: 'garcon-ticket' },
  { id: '93741e2a-fc84-47c3-a3d6-7cb9851919ad', title: 'garcon-amp' },
  { id: '02c4ff52-571d-437e-b0ce-9785b0f5918d', title: 'garcon-manager' },
  { id: 'a42f7939-4761-4aa5-8f5f-6d7ad9a28d41', title: 'garcon-workflow' },
  { id: '5bdf6aa6-6abe-4e97-8e40-be733a45c340', title: 'All calls' },
] as const;

async function createPreamble(
  fixture: IntegrationFixture,
  preamble: PreambleDefinitionInput,
): Promise<PreamblesSnapshot> {
  const catalog = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
  const response = await fixture.client.post<PreamblesMutationResponse>(
    '/api/v1/preambles',
    {
      expectedRevision: catalog.revision,
      preamble,
    },
  );
  return response.snapshot;
}

function preambleByTitle(catalog: PreamblesSnapshot, title: string): Preamble {
  const preamble = catalog.preambles.find((entry) => entry.title === title);
  if (!preamble) throw new Error(`Preamble not found: ${title}`);
  return preamble;
}

function selectionApi(fixture: IntegrationFixture, chatId: string) {
  const path = '/api/v1/chats/preambles';
  const target = () => fixture.client.get<ChatPreambleSelectionTargetResponse>(`${path}?chatId=${chatId}`);
  return {
    target,
    async save(orderedPreambleIds: string[]) {
      const before = await target();
      return fixture.client.put<UpdateChatPreambleSelectionResponse>(path, {
        chatId, transcriptViewId: before.transcriptViewId, expectedRevision: before.selection.revision,
        clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), orderedPreambleIds,
      });
    },
  };
}

function applicationTitles(snapshot: ChatMessagesPage): string[][] {
  return messagesOfType(snapshot.messages, 'transcript-notice')
    .filter((message) => message.detail?.type === 'preamble-application')
    .map((message) => message.detail?.type === 'preamble-application'
      ? message.detail.preambles.map((preamble) => preamble.title)
      : []);
}

function expectApplicationImmediatelyBefore(
  snapshot: ChatMessagesPage,
  userContent: string,
  titles: readonly string[],
): void {
  const userIndex = snapshot.messages.findIndex(({ message }) => (
    message.type === 'user-message' && message.content === userContent
  ));
  expect(userIndex).toBeGreaterThan(0);
  expect(snapshot.messages[userIndex - 1]?.message).toMatchObject({
    type: 'transcript-notice',
    detail: {
      type: 'preamble-application',
      preambles: titles.map((title) => ({ title })),
    },
  });
}

async function expectPreambleSlashBlocked(request: Promise<unknown>): Promise<void> {
  let failure: unknown;
  try {
    await request;
  } catch (error) {
    failure = error;
  }
  expect(failure).toBeInstanceOf(GarconApiError);
  expect(failure).toMatchObject({
    status: 422,
    body: {
      errorCode: 'PREAMBLE_SLASH_COMMAND_BLOCKED',
      error: 'Matching preambles haven’t been sent yet. Start with a regular message before using provider slash commands.',
    },
  });
}

const MINUTE_MS = 60_000;

function scheduledTarget(fixture: IntegrationFixture, projectPath: string) {
  const agent = fixture.directAgents.openAi;
  return {
    type: 'new-chat', executorId: fixture.client.executorId, agentId: agent.agentId,
    projectPath, model: agent.provider.model, apiProviderId: agent.provider.providerId,
    modelEndpointId: agent.provider.endpointId, modelProtocol: agent.provider.protocol,
    permissionMode: 'default', thinkingMode: 'none',
    agentSettingsById: { [agent.agentId]: agent.agentSettings },
  } as const;
}

function nextScheduledRun(now = Date.now()): string {
  let nextRunAt = Math.floor(now / MINUTE_MS) * MINUTE_MS + MINUTE_MS;
  if (nextRunAt - now < 10_000) nextRunAt += MINUTE_MS;
  return new Date(nextRunAt).toISOString();
}

describe('preambles', () => {
  test('ships disabled command preambles and applies one only after explicit enablement and selection', async () => {
    await withIntegrationFixture('bundled-preambles', async (fixture) => {
      const catalog = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      expect(catalog.revision).toBe(1);
      expect(catalog.preambles.map(({ id, title, enabled }) => ({ id, title, enabled })))
        .toEqual(BUNDLED_PREAMBLES.map(({ id, title }) => ({ id, title, enabled: false })));

      const automaticChatId = fixture.newChatId();
      const automaticHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const automatic = await fixture.client.startDirectChat({
        chatId: automaticChatId,
        content: 'ordinary prompt without command instructions',
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      const automaticRequest = await automaticHeld.received;
      expect(automaticRequest.lastUserText).toBe('ordinary prompt without command instructions');
      expect(automaticHeld.releaseText('ordinary response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(automaticChatId, automatic.turnId);
      expect(applicationTitles(await fixture.client.getMessages(automaticChatId))).toEqual([]);

      const messages = preambleByTitle(catalog, 'garcon-message');
      const explicitChatId = fixture.newChatId();
      const explicitHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const explicit = await fixture.client.startDirectChat({
        chatId: explicitChatId,
        content: 'ordinary prompt with messaging instructions',
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
        orderedPreambleIds: [messages.snippetShortName!.toUpperCase()],
      });
      const explicitRequest = await explicitHeld.received;
      expect((await selectionApi(fixture, explicitChatId).target()).selection.orderedPreambleIds).toEqual([messages.id]);
      expect(explicitRequest.lastUserText).toContain('# Garcon Message');
      expect(explicitRequest.lastUserText).toEndWith('ordinary prompt with messaging instructions');
      expect(explicitHeld.releaseText('instructed response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(explicitChatId, explicit.turnId);
      expect(applicationTitles(await fixture.client.getMessages(explicitChatId)))
        .toEqual([['garcon-message']]);
    });
  });

  test('restores a deleted built-in and revives a saved chat selection', async () => {
    await withIntegrationFixture('restore-built-in-preambles', async (fixture) => {
      const catalog = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      const deleted = preambleByTitle(catalog, 'garcon-captain');
      const chatId = fixture.newChatId();
      const selection = selectionApi(fixture, chatId);
      const turn = async (source: string, orderedPreambleIds?: string[]) => {
        const content = `Synthetic restore turn ${orderedPreambleIds ? 'first' : 'after restore'}`;
        const request = fixture.fakeProviders.openAi.holdNext({ matchesLastUserText: text => text.endsWith(content) });
        const input = { chatId, content, agent: fixture.directAgents.openAi };
        const started = orderedPreambleIds
          ? await fixture.client.startDirectChat({ ...input, projectPath: fixture.dirs.project, orderedPreambleIds })
          : await fixture.client.runDirectChat(input);
        const received = await withTimeout(request.received, 15_000, () => 'Restore turn prompt missing');
        return { lastUserText: received.lastUserText, result: await completeScript(fixture, chatId, started.turnId, request, source) };
      };
      expect((await turn('return 1', [])).result).toMatchObject({ status: 'ok' });
      await selection.save([deleted.id]);

      const removed = await fixture.client.delete<PreamblesMutationResponse>('/api/v1/preambles', {
        expectedRevision: catalog.revision,
        id: deleted.id,
      });
      expect((await selection.target()).projection.unavailable)
        .toEqual([{ id: deleted.id, reason: 'missing' }]);

      await fixture.client.post('/api/v1/preambles/restore', {
        expectedRevision: removed.snapshot.revision,
        ids: [deleted.id],
      });
      const revived = await selection.target();
      expect(revived.projection.unavailable).toEqual([]);
      expect(revived.projection.eligiblePreambles)
        .toEqual([{ id: deleted.id, title: deleted.title, alias: 'captain' }]);

      const after = await turn('return catalog()');
      expect(after.result).toMatchObject({ status: 'ok' });
      expect(after.lastUserText).toContain("Act as the user's Garcon control room");
    }, { prepareControllerWorkspace: prepareScriptWorkspace() });
  });

  test('backfills partial workspaces without restoring deletions or replacing edits', async () => {
    const custom: Preamble = {
      id: 'd68a2ba6-b137-439e-a73e-4e3029079a36',
      enabled: true,
      title: 'Existing workspace instructions',
      content: 'SYNTHETIC_EXISTING_BODY',
      scope: { type: 'global' },
      agentIds: [],
      tagFilter: { mode: 'any', tags: [] },
      createdAt: '2026-09-01T00:00:00.000Z',
      updatedAt: '2026-09-02T00:00:00.000Z',
    };
    const editedBundle: Preamble = {
      id: BUNDLED_PREAMBLES[0].id,
      scope: { type: 'global' },
      agentIds: [],
      tagFilter: { mode: 'any', tags: [] },
      enabled: true,
      title: 'Customized Captain instructions',
      content: 'SYNTHETIC_CUSTOMIZED_BUNDLE_BODY',
      createdAt: '2026-09-03T00:00:00.000Z',
      updatedAt: '2026-09-04T00:00:00.000Z',
    };
    const retiredBundleId = BUNDLED_PREAMBLES[1]!.id;

    await withIntegrationFixture('bundled-preamble-backfill', async (fixture) => {
      const snapshot = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      expect(snapshot.revision).toBe(8);
      expect(snapshot.preambles.map((preamble) => preamble.id)).toEqual([
        custom.id,
        editedBundle.id,
        ...BUNDLED_PREAMBLES.slice(2).map((preamble) => preamble.id),
      ]);
      expect(snapshot.preambles[0]).toEqual(custom);
      expect(snapshot.preambles[1]).toEqual(editedBundle);
      expect(snapshot.preambles.slice(2).every((preamble) => preamble.builtIn && !preamble.enabled)).toBeTrue();

      const path = join(fixture.dirs.workspace, 'preambles.json');
      const installedFile = await readFile(path, 'utf8');
      expect(JSON.parse(installedFile)).toMatchObject({
        revision: 8,
        legacyRetiredCount: 1,
        retiredPreambleIds: [retiredBundleId],
      });

      await fixture.restartGarcon();
      expect(await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles')).toEqual(snapshot);
      expect(await readFile(path, 'utf8')).toBe(installedFile);
    }, {
      prepareControllerWorkspace: async ({ workspace }) => {
        await seedCurrentWorkspace(workspace);
        await writeFile(join(workspace, 'preambles.json'), `${JSON.stringify({
          version: 2,
          revision: 7,
          preambles: [custom, editedBundle],
          retiredPreambleIds: [retiredBundleId],
        }, null, 2)}\n`);
      },
    });
  });

  test('starts with a saved script that no longer works and leaves only that one off', async () => {
    const at = '2026-09-01T00:00:00.000Z';
    const script = (call: string) => [
      "preamble(name='Team', groups={'default': {'guidance': 'SYNTHETIC_TEAM', 'exports': [report]}})",
      'def report(body):',
      `    return ${call}(body)`,
      '',
    ].join('\n');
    const outdated: Preamble = {
      id: 'd68a2ba6-b137-439e-a73e-4e3029079a36',
      enabled: true,
      title: 'Old team',
      content: '',
      script: script('removed_call'),
      scope: { type: 'global' },
      agentIds: [],
      tagFilter: { mode: 'any', tags: [] },
      createdAt: at,
      updatedAt: at,
    };
    const text: Preamble = {
      ...outdated,
      id: '6d3ad0a4-5d1e-4a39-9c77-5a4a1a0f7f11',
      title: 'Text',
      content: 'SYNTHETIC_TEXT_BODY',
    };
    delete (text as { script?: string }).script;

    await withIntegrationFixture('outdated-script-preamble', async (fixture) => {
      const { client, directAgents, fakeProviders, executionDirs } = fixture;
      const catalog = () => client.get<PreamblesSnapshot>('/api/v1/preambles');
      const before = await catalog();
      expect(before.preambles.slice(0, 2)).toEqual([outdated, text]);
      expect(Object.keys(before.scriptErrors ?? {})).toEqual([outdated.id]);
      expect(before.scriptErrors?.[outdated.id]).toContain('removed_call');

      const agent = directAgents.openAi;
      const chatId = fixture.newChatId();
      const observed = fakeProviders.openAi.holdNext({ model: agent.provider.model });
      const started = await client.startDirectChat({
        chatId, projectPath: executionDirs.project, agent, content: 'Opening',
      });
      const request = await withTimeout(observed.received, 15_000, () => 'The opening did not reach the model.');
      expect(request.lastUserText).toContain('SYNTHETIC_TEXT_BODY');
      expect(request.lastUserText).not.toContain('SYNTHETIC_TEAM');
      observed.releaseText('Synthetic response');
      expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');

      const { save } = selectionApi(fixture, chatId);
      expect(await rejectionOf(save([outdated.id]))).toMatchObject({
        status: 422,
        body: { error: expect.stringContaining('"Old team"') },
      });
      const { id, createdAt: _created, updatedAt: _updated, ...definition } = outdated;
      const fixed = await client.put<PreamblesMutationResponse>('/api/v1/preambles', {
        id,
        expectedRevision: before.revision,
        preamble: { ...definition, script: script('reply_parent') },
      });
      expect(fixed.snapshot.scriptErrors).toBeUndefined();
      expect(await save([outdated.id])).toMatchObject({
        projection: { eligiblePreambles: [{ id: outdated.id, title: 'Old team' }], unavailable: [] },
      });
    }, {
      prepareControllerWorkspace: async ({ workspace }) => {
        await seedCurrentWorkspace(workspace);
        await writeFile(join(workspace, 'preambles.json'), `${JSON.stringify({
          version: 2, revision: 7, preambles: [outdated, text], retiredPreambleIds: [],
        }, null, 2)}\n`);
      },
    });
  });

  test('automatic prompts survive a broken snippets import and its repair', async () => {
    const id = 'a8d5fb46-2c75-42bd-9efe-c0f39014fe1a';
    const at = '2026-01-01T00:00:00.000Z';
    const rule = {
      id, enabled: true, scope: { type: 'global' }, title: 'Automatic rule',
      content: 'Keep {{arguments}} literal', createdAt: at, updatedAt: at,
    };
    await withIntegrationFixture('broken-prompt-import', async fixture => {
      const { client, directAgents, fakeProviders, executionDirs } = fixture;
      const catalog = () => fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      expect((await catalog()).readOnlyReason).toContain('snippets.json');
      const agent = directAgents.openAi;
      const chatId = fixture.newChatId();
      const held = fakeProviders.openAi.holdNext({ model: agent.provider.model });
      const turn = await client.startDirectChat({
        chatId, projectPath: executionDirs.project, agent, content: 'Opening',
      });
      const input = await withTimeout(held.received, 15_000, () => 'Missing opening');
      held.releaseText('Done');
      expect(input.lastUserText).toContain(rule.content);
      await client.waitForTurnTerminal(chatId, turn.turnId);
      await writeFile(join(fixture.dirs.workspace, 'snippets.json'), JSON.stringify({
        version: 2, revision: 1, snippets: [],
      }));
      await fixture.restartGarcon();
      expect((await catalog()).readOnlyReason).toBeUndefined();
      expect((await selectionApi(fixture, chatId).target()).selection.orderedPreambleIds).toEqual([id]);
    }, {
      prepareControllerWorkspace: async ({ workspace }) => {
        await seedCurrentWorkspace(workspace);
        await writeFile(join(workspace, 'preambles.json'), JSON.stringify({
          version: 2, revision: 1, preambles: [rule], retiredPreambleIds: [],
        }));
        await writeFile(join(workspace, 'snippets.json'), '{');
      },
    });
  });

  test('unavailable text stays selected but cannot be added to a chat or schedule', async () => {
    await withIntegrationFixture('missing-preamble-text', async (fixture) => {
      const entry = preambleByTitle(await createPreamble(fixture, {
        enabled: true, title: 'Temporary instructions', content: 'Original', scope: { type: 'global' },
      }), 'Temporary instructions');
      const agent = fixture.directAgents.openAi;
      const chatId = fixture.newChatId();
      const started = await fixture.client.startDirectChat({
        chatId, agent, projectPath: fixture.executionDirs.project, content: 'First turn',
      });
      await fixture.client.waitForTurnTerminal(chatId, started.turnId);
      const first = await fixture.fakeProviders.openAi.waitForRequest({ model: agent.provider.model });
      const orderedPreambleIds = [entry.id];
      const schedule: ScheduledPromptDefinitionInput = {
        schedule: { type: 'once', runAtUtc: nextScheduledRun(Date.now() + 600_000) },
        target: {
          ...scheduledTarget(fixture, fixture.executionDirs.project),
          tags: [],
          preambleChoice: { mode: 'explicit', orderedPreambleIds },
        },
        prompt: 'Scheduled turn',
      };
      const created = await fixture.client.createScheduledPrompt({
        expectedRevision: (await fixture.client.getScheduledPrompts()).revision,
        scheduledPrompt: schedule,
      });
      await writeFile(join(fixture.dirs.workspace, 'preambles', entry.id, 'content.txt'), '');
      await fixture.restartGarcon();
      const { client } = fixture;
      const { target, save } = selectionApi(fixture, chatId);
      expect((await target()).selection.orderedPreambleIds).toContain(entry.id);
      const catalog = await client.get<PreamblesSnapshot>('/api/v1/preambles');
      expect(catalog.textErrors?.[entry.id]).toBeTruthy();
      expect(preambleByTitle(catalog, entry.title).enabled).toBeTrue();
      await save([]);
      const refused = { status: 422, body: { errorCode: 'PREAMBLE_SELECTION_COMPOSITION_INVALID' } };
      expect(await rejectionOf(save(orderedPreambleIds))).toMatchObject(refused);
      expect(await rejectionOf(client.startDirectChat({
        chatId: fixture.newChatId(), agent, projectPath: fixture.executionDirs.project,
        content: 'New chat', orderedPreambleIds,
      }))).toMatchObject(refused);
      const scheduledPrompt = { ...schedule, schedule: { type: 'once', runAtUtc: nextScheduledRun() } } as const;
      const expectedRevision = (await client.getScheduledPrompts()).revision;
      expect(await rejectionOf(client.createScheduledPrompt({ expectedRevision, scheduledPrompt }))).toMatchObject(refused);
      await client.put('/api/v1/scheduled-prompts', {
        expectedRevision, id: created.snapshot.prompts[0]!.id, scheduledPrompt,
      });
      const run = await fixture.fakeProviders.openAi.waitForRequest(
        { model: agent.provider.model }, { afterId: first.id, timeoutMs: 90_000 },
      );
      expect(run.lastUserText).toContain('Scheduled turn');
      expect(run.lastUserText).not.toContain('Original');
    });
  }, 120_000);

  test('[TLV5-PREAMBLE.03-SERVER-01] applies ordered current preambles once at every boundary', async () => {
    await withIntegrationFixture('preambles', async (fixture) => {
      const nestedProject = join(fixture.dirs.project, 'nested');
      await mkdir(nestedProject, { recursive: true });

      const definitions: PreambleDefinitionInput[] = [
        {
          enabled: true,
          title: 'Global opening',
          content: 'SYNTHETIC_{{arguments}}_BODY',
          defaultArguments: 'GLOBAL_OPENING',
          scope: { type: 'global' },
        },
        {
          enabled: true,
          title: 'Nested project',
          content: 'SYNTHETIC_NESTED_PROJECT_BODY',
          scope: {
            type: 'project-paths',
            rules: [{ executorId: fixture.client.executorId, projectPath: fixture.dirs.project, includeNested: true }],
          },
        },
        {
          enabled: true,
          title: 'Global closing',
          content: 'SYNTHETIC_GLOBAL_CLOSING_BODY',
          scope: { type: 'global' },
        },
        {
          enabled: false,
          title: 'Disabled global',
          content: 'SYNTHETIC_DISABLED_GLOBAL_BODY',
          scope: { type: 'global' },
        },
      ];

      let catalog = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      for (const definition of definitions) {
        catalog = await createPreamble(fixture, definition);
      }
      expect(catalog.preambles.slice(-definitions.length).map((preamble) => preamble.title)).toEqual([
        'Global opening',
        'Nested project',
        'Global closing',
        'Disabled global',
      ]);

      const sourceChatId = fixture.newChatId();
      const firstHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const first = await fixture.client.startDirectChat({
        chatId: sourceChatId,
        content: 'first visible prompt',
        projectPath: nestedProject,
        agent: fixture.directAgents.openAi,
      });
      const firstProviderRequest = await firstHeld.received;
      expect(firstProviderRequest.lastUserText).toMatch(
        /^<garcon-preambles version="1">\nSYNTHETIC_GLOBAL_OPENING_BODY\n\nSYNTHETIC_NESTED_PROJECT_BODY\n\nSYNTHETIC_GLOBAL_CLOSING_BODY\n<\/garcon-preambles>\n\n<!-- garcon-preamble-input --> first visible prompt$/u,
      );
      expect(firstProviderRequest.lastUserText).not.toContain('SYNTHETIC_DISABLED_GLOBAL_BODY');
      expect(firstHeld.releaseText('first synthetic response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(sourceChatId, first.turnId);

      const firstHistory = await fixture.client.getMessages(sourceChatId);
      expect(firstHistory.messages.map((entry) => entry.message.type)).toEqual([
        'transcript-notice',
        'user-message',
        'assistant-message',
      ]);
      expect(applicationTitles(firstHistory)).toEqual([[
        'Global opening',
        'Nested project',
        'Global closing',
      ]]);
      expect(userContents(firstHistory.messages)).toEqual(['first visible prompt']);
      expect(JSON.stringify(firstHistory)).not.toContain('SYNTHETIC_GLOBAL_OPENING_BODY');
      expect(JSON.stringify(firstHistory)).not.toContain('SYNTHETIC_NESTED_PROJECT_BODY');
      expect(JSON.stringify(firstHistory)).not.toContain('SYNTHETIC_GLOBAL_CLOSING_BODY');
      expectApplicationImmediatelyBefore(firstHistory, 'first visible prompt', [
        'Global opening',
        'Nested project',
        'Global closing',
      ]);

      const ordinaryHeld = fixture.fakeProviders.openAi.holdNext({
        lastUserText: 'ordinary visible prompt',
      });
      const ordinary = await fixture.client.runDirectChat({
        chatId: sourceChatId,
        content: 'ordinary visible prompt',
        agent: fixture.directAgents.openAi,
      });
      await ordinaryHeld.received;
      expect(ordinaryHeld.releaseText('ordinary synthetic response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(sourceChatId, ordinary.turnId);
      expect(applicationTitles(await fixture.client.getMessages(sourceChatId))).toHaveLength(1);

      const slashForkChatId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId, chatId: slashForkChatId });
      let slashFailure: unknown;
      try {
        await fixture.client.runDirectChat({
          chatId: slashForkChatId,
          content: '/provider-command',
          agent: fixture.directAgents.openAi,
        });
      } catch (error) {
        slashFailure = error;
      }
      expect(slashFailure).toBeInstanceOf(GarconApiError);
      expect(slashFailure).toMatchObject({
        status: 422,
        body: {
          errorCode: 'PREAMBLE_SLASH_COMMAND_BLOCKED',
          error: 'Matching preambles haven\u2019t been sent yet. Start with a regular message before using provider slash commands.',
        },
      });
      expect(userContents((await fixture.client.getMessages(slashForkChatId)).messages)).not.toContain(
        '/provider-command',
      );

      const afterSlashHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const afterSlash = await fixture.client.runDirectChat({
        chatId: slashForkChatId,
        content: 'regular message after blocked slash command',
        agent: fixture.directAgents.openAi,
      });
      const afterSlashRequest = await afterSlashHeld.received;
      expect(afterSlashRequest.lastUserText).toContain('SYNTHETIC_GLOBAL_OPENING_BODY');
      expect(afterSlashRequest.lastUserText).not.toContain('SYNTHETIC_DISABLED_GLOBAL_BODY');
      expect(afterSlashHeld.releaseText('after slash synthetic response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(slashForkChatId, afterSlash.turnId);
      expect(applicationTitles(await fixture.client.getMessages(slashForkChatId))).toHaveLength(2);

      const queuedSlashForkChatId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId, chatId: queuedSlashForkChatId });
      const queuedSlashCursor = fixture.client.markEvents();
      await fixture.client.enqueueNew(queuedSlashForkChatId, '/queued-provider-command');
      const queuedSlashFailure = await fixture.client.waitForEvent(
        (event): event is AgentRunFailedMessage => (
          event.type === 'agent-run-failed' && event.chatId === queuedSlashForkChatId
        ),
        'queued preamble slash-command rejection',
        { afterIndex: queuedSlashCursor },
      );
      expect(queuedSlashFailure.error).toContain('Matching preambles haven’t been sent yet');
      const rejectedQueue = (await fixture.client.getExecutionControl(queuedSlashForkChatId)).queue;
      expect(rejectedQueue.entries).toHaveLength(0);
      expect(rejectedQueue.recentlyDispatched).toHaveLength(0);
      expect(userContents((await fixture.client.getMessages(queuedSlashForkChatId)).messages))
        .not.toContain('/queued-provider-command');

      const queuedRegularHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const queuedRegularCursor = fixture.client.markEvents();
      await fixture.client.enqueueNew(queuedSlashForkChatId, 'queued regular message');
      const queuedRegularRequest = await queuedRegularHeld.received;
      expect(queuedRegularRequest.lastUserText).toContain('SYNTHETIC_GLOBAL_OPENING_BODY');
      expect(queuedRegularRequest.lastUserText).toEndWith('queued regular message');
      expect(queuedRegularHeld.releaseText('queued regular response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(queuedSlashForkChatId, undefined, {
        afterIndex: queuedRegularCursor,
      });
      expectApplicationImmediatelyBefore(
        await fixture.client.getMessages(queuedSlashForkChatId),
        'queued regular message',
        ['Global opening', 'Nested project', 'Global closing'],
      );

      const opening = preambleByTitle(catalog, 'Global opening');
      const updated = await fixture.client.put<PreamblesMutationResponse>('/api/v1/preambles', {
        expectedRevision: catalog.revision,
        id: opening.id,
        preamble: {
          enabled: true,
          title: 'Global opening current',
          content: 'SYNTHETIC_CURRENT_OPENING_BODY',
          scope: { type: 'global' },
        },
      });
      catalog = updated.snapshot;

      const targetChatId = fixture.newChatId();
      const forkHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const fork = await fixture.client.forkRunChat({
        sourceChatId,
        chatId: targetChatId,
        command: 'fork visible prompt',
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        expectedSource: await fixture.client.captureForkSource(sourceChatId),
      });
      const forkProviderRequest = await forkHeld.received;
      expect(forkProviderRequest.lastUserText).toContain('SYNTHETIC_CURRENT_OPENING_BODY');
      expect(forkProviderRequest.lastUserText).toContain('SYNTHETIC_NESTED_PROJECT_BODY');
      expect(forkProviderRequest.lastUserText).toContain('SYNTHETIC_GLOBAL_CLOSING_BODY');
      expect(forkProviderRequest.lastUserText).not.toContain('SYNTHETIC_GLOBAL_OPENING_BODY');
      expect(forkProviderRequest.lastUserText).toEndWith('fork visible prompt');
      expect(forkHeld.releaseText('fork synthetic response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(targetChatId, fork.turnId);

      const forkHistory = await fixture.client.getMessages(targetChatId);
      expect(applicationTitles(forkHistory)).toEqual([
        ['Global opening', 'Nested project', 'Global closing'],
        ['Global opening current', 'Nested project', 'Global closing'],
      ]);
      expect(JSON.stringify(forkHistory)).not.toContain('SYNTHETIC_CURRENT_OPENING_BODY');
      expectApplicationImmediatelyBefore(forkHistory, 'fork visible prompt', [
        'Global opening current',
        'Nested project',
        'Global closing',
      ]);

      const continuationChatId = fixture.newChatId();
      const continuationHeld = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const continuation = await fixture.client.post<{ chat: { id: string }; turnId?: string }>(
        '/api/v1/chats/handoff-run',
        {
          clientRequestId: crypto.randomUUID(),
          clientMessageId: crypto.randomUUID(),
          sourceChatId,
          chatId: continuationChatId,
          command: 'continuation visible prompt',
        },
      );
      const continuationRequest = await continuationHeld.received;
      expect(continuationRequest.lastUserText).toContain('SYNTHETIC_CURRENT_OPENING_BODY');
      expect(continuationRequest.lastUserText).toContain('SYNTHETIC_NESTED_PROJECT_BODY');
      expect(continuationRequest.lastUserText).toContain('SYNTHETIC_GLOBAL_CLOSING_BODY');
      expect(continuationRequest.lastUserText).toEndWith('continuation visible prompt');
      expect(continuationHeld.releaseText('continuation synthetic response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(continuationChatId, continuation.turnId);

      const continuationHistory = await fixture.client.getMessages(continuationChatId);
      expect(applicationTitles(continuationHistory)).toEqual([
        ['Global opening', 'Nested project', 'Global closing'],
        ['Global opening current', 'Nested project', 'Global closing'],
      ]);
      expectApplicationImmediatelyBefore(continuationHistory, 'continuation visible prompt', [
        'Global opening current',
        'Nested project',
        'Global closing',
      ]);
      expect(JSON.stringify(continuationHistory)).not.toContain('SYNTHETIC_CURRENT_OPENING_BODY');

      const switchHeld = fixture.fakeProviders.anthropic.holdNext({
        model: fixture.directAgents.anthropic.provider.model,
      });
      const switched = await fixture.client.handoffDirectChat({
        chatId: sourceChatId,
        content: 'agent switch visible prompt',
        agent: fixture.directAgents.anthropic,
      });
      const switchRequest = await switchHeld.received;
      expect(switchRequest.lastUserText).toContain('SYNTHETIC_CURRENT_OPENING_BODY');
      expect(switchRequest.lastUserText).toContain('SYNTHETIC_NESTED_PROJECT_BODY');
      expect(switchRequest.lastUserText).toContain('SYNTHETIC_GLOBAL_CLOSING_BODY');
      expect(switchRequest.lastUserText).toEndWith('agent switch visible prompt');
      expect(switchHeld.releaseText('agent switch synthetic response')).toBeTrue();
      await fixture.client.waitForTurnTerminal(sourceChatId, switched.turnId);

      const switchedHistory = await fixture.client.getMessages(sourceChatId);
      expect(applicationTitles(switchedHistory)).toEqual([
        ['Global opening', 'Nested project', 'Global closing'],
        ['Global opening current', 'Nested project', 'Global closing'],
      ]);
      expectApplicationImmediatelyBefore(switchedHistory, 'agent switch visible prompt', [
        'Global opening current',
        'Nested project',
        'Global closing',
      ]);
      expect(JSON.stringify(switchedHistory)).not.toContain('SYNTHETIC_CURRENT_OPENING_BODY');

      await fixture.restartGarcon();
      expect(applicationTitles(await fixture.client.getMessages(targetChatId))).toEqual([
        ['Global opening', 'Nested project', 'Global closing'],
        ['Global opening current', 'Nested project', 'Global closing'],
      ]);

      const resumedHeld = fixture.fakeProviders.openAi.holdNext({
        lastUserText: 'ordinary prompt after restart',
      });
      const resumed = await fixture.client.runDirectChat({
        chatId: targetChatId,
        content: 'ordinary prompt after restart',
        agent: fixture.directAgents.openAi,
      });
      const resumedRequest = await resumedHeld.received;
      expect(resumedRequest.lastUserText).not.toContain('SYNTHETIC_CURRENT_OPENING_BODY');
      expect(resumedHeld.releaseText('ordinary response after restart')).toBeTrue();
      await fixture.client.waitForTurnTerminal(targetChatId, resumed.turnId);
      expect(applicationTitles(await fixture.client.getMessages(targetChatId))).toHaveLength(2);
    });
  }, 60_000);

  test('version 5 removes skipped chat and schedule selections once', async () => {
    await withIntegrationFixture('skipped-project-selections', async (fixture) => {
      const project = fixture.executionDirs.project;
      const other = join(project, 'other');
      await mkdir(other);
      const { id } = preambleByTitle(await createPreamble(fixture, {
        enabled: true, title: 'Other folder', content: 'Synthetic instructions',
        scope: { type: 'project-paths', rules: [
          { projectPath: other, executorId: fixture.client.executorId, includeNested: false },
        ] },
      }), 'Other folder');
      const chatId = fixture.newChatId();
      const { target, save } = selectionApi(fixture, chatId);
      const started = await fixture.client.startDirectChat({
        chatId, agent: fixture.directAgents.openAi, projectPath: project, content: 'First turn',
        orderedPreambleIds: [id],
      });
      await fixture.client.waitForTurnTerminal(chatId, started.turnId);
      const schedule = async () => fixture.client.createScheduledPrompt({
        expectedRevision: (await fixture.client.getScheduledPrompts()).revision,
        scheduledPrompt: {
          schedule: { type: 'once', runAtUtc: nextScheduledRun(Date.now() + 600_000) },
          target: {
            ...scheduledTarget(fixture, project), tags: [],
            preambleChoice: { mode: 'explicit', orderedPreambleIds: [id] },
          },
          prompt: 'Scheduled turn',
        },
      });
      await schedule();
      const path = join(fixture.dirs.workspace, 'preambles.json');
      await fixture.restartGarcon({ beforeStart: async () => {
        const catalog = JSON.parse(await readFile(path, 'utf8'));
        await writeFile(path, JSON.stringify({ ...catalog, version: 4 }));
      } });
      expect(JSON.parse(await readFile(path, 'utf8')).version).toBe(5);
      expect((await target()).selection.orderedPreambleIds).toEqual([]);
      const choices = async () => (await fixture.client.getScheduledPrompts()).prompts.map(
        ({ target }) => target.type === 'new-chat' && target.preambleChoice,
      );
      expect(await choices()).toEqual([{ mode: 'explicit', orderedPreambleIds: [] }]);
      await save([id]);
      await schedule();
      await fixture.restartGarcon();
      expect((await target()).selection.orderedPreambleIds).toEqual([id]);
      expect(await choices()).toContainEqual({ mode: 'explicit', orderedPreambleIds: [id] });
    });
  }, 60_000);

  test('[TLV5-PREAMBLE.08-SERVER-01] keeps unavailable selections without applying them or blocking slash input', async () => {
    await withIntegrationFixture('unavailable-preamble-selection', async (fixture) => {
      const { client, directAgents, fakeProviders, executionDirs } = fixture;
      const outside = join(executionDirs.project, 'not-the-chat-project');
      await mkdir(outside, { recursive: true });
      const scoped = preambleByTitle(await createPreamble(fixture, {
        enabled: true,
        title: 'Out-of-scope preamble',
        content: 'Synthetic body for another project',
        scope: { type: 'project-paths', rules: [{
          executorId: client.executorId, projectPath: outside, includeNested: false,
        }] },
      }), 'Out-of-scope preamble');
      const manual = preambleByTitle(await createPreamble(fixture, {
        enabled: false,
        title: 'Manual preamble',
        content: 'Advice {{arguments}} in {{project_path}} / {{chat_id}}',
        defaultArguments: 'for {{chat_id}}',
        scope: { type: 'global' },
      }), 'Manual preamble');
      const absent = crypto.randomUUID();
      const unavailable = [
        { id: absent, reason: 'missing' },
      ];
      const chatId = fixture.newChatId();
      const agent = directAgents.openAi;
      const started = await client.startDirectChat({
        chatId, projectPath: executionDirs.project, agent, content: 'Baseline input', orderedPreambleIds: [],
      });
      expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
      const { target, save } = selectionApi(fixture, chatId);

      const allUnavailable = [absent];
      expect(await save(allUnavailable)).toMatchObject({
        selection: { revision: 1, orderedPreambleIds: allUnavailable },
        projection: { eligiblePreambles: [], unavailable },
      });
      const slash = '/synthetic-provider-command';
      const observedSlash = fakeProviders.openAi.holdNext({ model: agent.provider.model });
      const slashRun = await client.runDirectChat({ chatId, agent, content: slash });
      const slashRequest = await withTimeout(observedSlash.received, 15_000, () => 'Slash input did not reach the model.');
      expect(slashRequest.lastUserText).toBe(slash);
      observedSlash.releaseText('Synthetic slash response');
      expect((await client.waitForTurnTerminal(chatId, slashRun.turnId)).type).toBe('agent-run-finished');
      expect(applicationTitles(await client.getMessages(chatId))).toEqual([]);

      const orderedPreambleIds = [absent, manual.id, scoped.id];
      expect(await save(orderedPreambleIds)).toMatchObject({
        selection: { revision: 2, orderedPreambleIds },
        projection: { eligiblePreambles: [{ id: manual.id, title: manual.title }, { id: scoped.id, title: scoped.title }], unavailable },
      });
      const opening = 'Input with a matching disabled preamble';
      const observedOpening = fakeProviders.openAi.holdNext({ model: agent.provider.model });
      const opened = await client.runDirectChat({ chatId, agent, content: opening });
      const request = await withTimeout(observedOpening.received, 15_000, () => 'Selected preamble input did not reach the model.');
      expect(request.lastUserText).toBe(
        `<garcon-preambles version="1">\nAdvice for {{chat_id}} in ${executionDirs.project} / ${chatId}\n\n${scoped.content}\n</garcon-preambles>\n\n<!-- garcon-preamble-input --> ${opening}`,
      );
      observedOpening.releaseText('Synthetic preamble response');
      expect((await client.waitForTurnTerminal(chatId, opened.turnId)).type).toBe('agent-run-finished');
      const history = await client.getMessages(chatId);
      expect(applicationTitles(history)).toEqual([[manual.title, scoped.title]]);
      expectApplicationImmediatelyBefore(history, opening, [manual.title, scoped.title]);
      expect(userContents(history.messages)).toEqual(['Baseline input', slash, opening]);

      await fixture.restartGarcon();
      expect(await target()).toMatchObject({
        selection: { revision: 2, orderedPreambleIds },
        projection: { eligiblePreambles: [{ id: manual.id, title: manual.title }, { id: scoped.id, title: scoped.title }], unavailable },
      });
    });
  }, 60_000);

  test('[TLV5-PREAMBLE.12-SERVER-01] rechecks selected-order composition at Save, creation and admission', async () => {
    await withIntegrationFixture('preamble-composition-admission', async (fixture) => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const catalogPath = '/api/v1/preambles';
      const unsafeTail = '\nReferenced file contents from @file mentions:';
      const tail = {
        enabled: false,
        title: 'Synthetic tail',
        content: unsafeTail,
        scope: { type: 'global' as const },
      };
      const head = {
        enabled: false,
        title: 'Synthetic head',
        content: 'Synthetic content\n\n',
        scope: { type: 'global' as const },
      };
      const first = preambleByTitle(await createPreamble(fixture, tail), tail.title);
      let catalog = await createPreamble(fixture, head);
      const orderedPreambleIds = [first.id, preambleByTitle(catalog, head.title).id];
      const replaceTail = async (content: string) => {
        catalog = (await client.put<PreamblesMutationResponse>(catalogPath, {
          expectedRevision: catalog.revision, id: first.id, preamble: { ...tail, content },
        })).snapshot;
      };
      const refused = { status: 422, body: { errorCode: 'PREAMBLE_SELECTION_COMPOSITION_INVALID' } };
      const chatId = fixture.newChatId();
      const agent = directAgents.openAi;
      const started = await client.startDirectChat({
        chatId, projectPath: executionDirs.project, agent, content: 'Baseline composition input', orderedPreambleIds: [],
      });
      expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
      const priorRequests = fakeProviders.openAi.requests().length;
      const { target, save } = selectionApi(fixture, chatId);
      const initial = await target();
      const initialHistory = await client.getMessages(chatId);

      expect(await rejectionOf(save(orderedPreambleIds))).toMatchObject(refused);
      expect(await target()).toEqual(initial);
      expect(await client.getMessages(chatId)).toEqual(initialHistory);

      const notCreated = fixture.newChatId();
      expect(await rejectionOf(client.startDirectChat({
        chatId: notCreated, projectPath: executionDirs.project, agent,
        content: 'Unsafe explicit selection', orderedPreambleIds,
      }))).toMatchObject(refused);
      expect((await client.listChats()).sessions.some(chat => chat.id === notCreated)).toBe(false);
      expect(fakeProviders.openAi.requests()).toHaveLength(priorRequests);

      const safeTail = 'Synthetic safe replacement';
      await replaceTail(safeTail);
      expect(await save(orderedPreambleIds)).toMatchObject({
        status: 'updated', selection: { revision: 1, orderedPreambleIds },
      });
      const beforeAdmission = await client.getMessages(chatId);
      await replaceTail(unsafeTail);
      const opening = 'Retry this boundary input once the catalog is repaired';
      expect(await rejectionOf(client.runDirectChat({ chatId, agent, content: opening }))).toMatchObject(refused);
      expect(await client.getMessages(chatId)).toEqual(beforeAdmission);
      expect((await target()).selection).toEqual({ revision: 1, orderedPreambleIds });
      expect(fakeProviders.openAi.requests()).toHaveLength(priorRequests);

      await replaceTail(safeTail);
      const held = fakeProviders.openAi.holdNext({ model: agent.provider.model });
      const admitted = await client.runDirectChat({ chatId, agent, content: opening });
      const dispatched = await withTimeout(held.received, 15_000, () => 'Repaired input did not reach the model.');
      expect(dispatched.lastUserText).toContain(`\n${safeTail}\n\n${head.content}`);
      expect(dispatched.lastUserText).toEndWith(opening);
      held.releaseText('Synthetic repaired composition response');
      expect((await client.waitForTurnTerminal(chatId, admitted.turnId)).type).toBe('agent-run-finished');
      const finalHistory = await client.getMessages(chatId);
      expect(applicationTitles(finalHistory)).toEqual([[tail.title, head.title]]);
      expectApplicationImmediatelyBefore(finalHistory, opening, [tail.title, head.title]);
    });
  }, 60_000);

  test('retains newly prepared boundary chats after blocking an opening slash command', async () => {
    await withIntegrationFixture('preamble-slash-boundaries', async (fixture) => {
      const body = 'SYNTHETIC_RETAINED_BOUNDARY_BODY';
      await createPreamble(fixture, {
        enabled: true,
        title: 'Retained boundary instructions',
        content: body,
        scope: { type: 'global' },
      });
      const agent = fixture.directAgents.openAi;

      const runRegularBoundary = async (
        chatId: string,
        content: string,
        expectedApplicationCount: number,
      ): Promise<void> => {
        const held = fixture.fakeProviders.openAi.holdNext({ model: agent.provider.model });
        const run = await fixture.client.runDirectChat({ chatId, content, agent });
        const providerRequest = await held.received;
        expect(providerRequest.lastUserText).toContain(body);
        expect(providerRequest.lastUserText).toEndWith(content);
        expect(held.releaseText(`response for ${content}`)).toBeTrue();
        await fixture.client.waitForTurnTerminal(chatId, run.turnId);
        const history = await fixture.client.getMessages(chatId);
        expect(applicationTitles(history)).toHaveLength(expectedApplicationCount);
        expectApplicationImmediatelyBefore(history, content, ['Retained boundary instructions']);
        expect(JSON.stringify(history)).not.toContain(body);
      };

      const newChatId = fixture.newChatId();
      const blockedStart = {
        chatId: newChatId,
        content: '/provider-command',
        projectPath: fixture.dirs.project,
        agent,
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
      };
      await expectPreambleSlashBlocked(fixture.client.startDirectChat(blockedStart));
      await expectPreambleSlashBlocked(fixture.client.startDirectChat(blockedStart));
      const blockedNewChat = (await fixture.client.listChats()).sessions.find(
        (chat) => chat.id === newChatId,
      );
      expect(blockedNewChat).toMatchObject({
        title: 'New Session',
        preview: {
          firstMessage: 'New Session',
          lastMessage: 'New Session',
        },
      });
      expect(userContents((await fixture.client.getMessages(newChatId)).messages))
        .not.toContain('/provider-command');
      await runRegularBoundary(newChatId, 'regular new-chat message', 1);
      const admittedNewChat = (await fixture.client.listChats()).sessions.find(
        (chat) => chat.id === newChatId,
      );
      expect(admittedNewChat?.title).toBe('regular new-chat message');
      expect(admittedNewChat?.preview.firstMessage).toBe('regular new-chat message');
      expect(admittedNewChat?.preview.lastMessage).not.toContain('/provider-command');

      const forkChatId = fixture.newChatId();
      await expectPreambleSlashBlocked(fixture.client.forkRunChat({
        sourceChatId: newChatId,
        chatId: forkChatId,
        command: '/provider-command',
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        expectedSource: await fixture.client.captureForkSource(newChatId),
      }));
      expect((await fixture.client.listChats()).sessions.some((chat) => chat.id === forkChatId))
        .toBeTrue();
      expect(userContents((await fixture.client.getMessages(forkChatId)).messages))
        .not.toContain('/provider-command');
      await runRegularBoundary(forkChatId, 'regular fork message', 2);

      const continuationChatId = fixture.newChatId();
      await expectPreambleSlashBlocked(fixture.client.post('/api/v1/chats/handoff-run', {
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        sourceChatId: newChatId,
        chatId: continuationChatId,
        command: '/provider-command',
      }));
      expect(
        (await fixture.client.listChats()).sessions.some((chat) => chat.id === continuationChatId),
      ).toBeTrue();
      expect(userContents((await fixture.client.getMessages(continuationChatId)).messages))
        .not.toContain('/provider-command');
      await runRegularBoundary(continuationChatId, 'regular continuation message', 2);
    });
  }, 60_000);

  test('applies preambles to scheduled new chats', async () => {
    await withIntegrationFixture('scheduled-preambles', async (fixture) => {
      const firstBody = 'SYNTHETIC_SCHEDULED_FIRST_BODY';
      const secondBody = 'SYNTHETIC_SCHEDULED_SECOND_BODY';
      let catalog = await createPreamble(fixture, {
        enabled: true,
        title: 'Scheduled first',
        content: firstBody,
        scope: { type: 'global' },
      });
      catalog = await createPreamble(fixture, {
        enabled: true,
        title: 'Scheduled second',
        content: secondBody,
        scope: { type: 'global' },
      });
      const firstId = preambleByTitle(catalog, 'Scheduled first').id;
      const secondId = preambleByTitle(catalog, 'Scheduled second').id;

      const agent = fixture.directAgents.openAi;
      const initial = await fixture.client.getScheduledPrompts();
      const runAtUtc = nextScheduledRun();
      const scheduledEvents = fixture.client.markEvents();
      const automatic = await fixture.client.createScheduledPrompt({
        expectedRevision: initial.revision,
        scheduledPrompt: {
          schedule: { type: 'once', runAtUtc },
          target: {
            ...scheduledTarget(fixture, fixture.dirs.project),
            tags: ['scheduled-default-preambles'],
            preambleChoice: { mode: 'defaults' },
          },
          prompt: 'scheduled defaults prompt',
        },
      });
      await fixture.client.createScheduledPrompt({
        expectedRevision: automatic.snapshot.revision,
        scheduledPrompt: {
          schedule: { type: 'once', runAtUtc },
          target: {
            ...scheduledTarget(fixture, fixture.dirs.project),
            tags: ['scheduled-explicit-preambles'],
            preambleChoice: { mode: 'explicit', orderedPreambleIds: [secondId!, firstId!] },
          },
          prompt: 'scheduled explicit prompt',
        },
      });

      const firstRequest = await fixture.fakeProviders.openAi.waitForRequest(
        { model: agent.provider.model },
        { timeoutMs: 90_000 },
      );
      const secondRequest = await fixture.fakeProviders.openAi.waitForRequest(
        { model: agent.provider.model },
        { afterId: firstRequest.id, timeoutMs: 90_000 },
      );
      const requests = [firstRequest, secondRequest];
      const defaultsRequest = requests.find((request) =>
        request.lastUserText.endsWith('scheduled defaults prompt'));
      const explicitRequest = requests.find((request) =>
        request.lastUserText.endsWith('scheduled explicit prompt'));
      if (!defaultsRequest || !explicitRequest) throw new Error('Scheduled provider requests were not found.');
      expect(defaultsRequest.lastUserText).toContain(firstBody);
      expect(defaultsRequest.lastUserText).toContain(secondBody);
      expect(defaultsRequest.lastUserText.indexOf(firstBody)).toBeLessThan(
        defaultsRequest.lastUserText.indexOf(secondBody),
      );
      expect(explicitRequest.lastUserText).toContain(firstBody);
      expect(explicitRequest.lastUserText).toContain(secondBody);
      expect(explicitRequest.lastUserText.indexOf(secondBody)).toBeLessThan(
        explicitRequest.lastUserText.indexOf(firstBody),
      );

      const chats = (await fixture.client.listChats()).sessions;
      const defaultsChat = chats.find((entry) => entry.tags.includes('scheduled-default-preambles'));
      const explicitChat = chats.find((entry) => entry.tags.includes('scheduled-explicit-preambles'));
      if (!defaultsChat || !explicitChat) throw new Error('Scheduled preamble chats were not created.');
      expectApplicationImmediatelyBefore(
        await fixture.client.getMessages(defaultsChat.id),
        'scheduled defaults prompt',
        ['Scheduled first', 'Scheduled second'],
      );
      const explicitHistory = await fixture.client.getMessages(explicitChat.id);
      expectApplicationImmediatelyBefore(explicitHistory, 'scheduled explicit prompt', [
        'Scheduled second',
        'Scheduled first',
      ]);
      const garconOwnedRows = explicitHistory.messages.filter(({ message }) => (
        message.type === 'transcript-notice' || message.type === 'user-message'
      ));
      expect(JSON.stringify(garconOwnedRows)).not.toContain(firstBody);
      expect(JSON.stringify(garconOwnedRows)).not.toContain(secondBody);
      if (process.env.GARCON_TEST_TRACE_DIR) {
        await Promise.all([defaultsChat.id, explicitChat.id].map(chatId =>
          fixture.client.waitForTurnTerminal(chatId, undefined, { afterIndex: scheduledEvents, timeoutMs: 10_000 }),
        ));
        await fixture.client.ping();
      }
    });
  }, 120_000);
});
