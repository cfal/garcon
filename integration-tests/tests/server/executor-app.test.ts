import { expect, test } from 'bun:test';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseExecutors, type BrowserCreatedExecutor, type BrowserExecutorConnection } from '../../../contract/executors.js';
import { ExecutorsChangedMessage } from '../../../contract/ws-events.js';
import { ExecutorProcess, exportControllerConnection } from '../../support/execution-backend.js';
import { withIntegrationFixture, type IntegrationDirectories } from '../../support/integration-fixture.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { userContents } from '../../support/chat-assertions.js';
import type { RemoteSettingsSnapshot } from '../../../contract/settings.js';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));

async function directories(root: string): Promise<IntegrationDirectories> {
  const dirs = { root, config: join(root, 'config'), workspace: join(root, 'workspace'), project: join(root, 'project'), home: join(root, 'home') };
  for (const directory of Object.values(dirs)) await mkdir(directory, { recursive: true });
  return dirs;
}

async function executorSnapshots(client: GarconTestClient) {
  const response = await client.get<{ executors: unknown }>('/api/v1/executors');
  const executors = parseExecutors(response.executors);
  if (!executors) throw new Error('Invalid executor snapshot');
  return executors;
}

async function waitReady(client: GarconTestClient, id: string): Promise<void> {
  const afterIndex = client.markEvents();
  if ((await executorSnapshots(client)).some((executor) => executor.id === id && executor.availability === 'ready')) return;
  await client.waitForEvent(
    (message): message is ExecutorsChangedMessage => message instanceof ExecutorsChangedMessage
      && message.executors.some((executor) => executor.id === id && executor.availability === 'ready'),
    'Executor ready', { afterIndex, timeoutMs: 20_000 },
  );
}

test('executor onboarding is available offline and keeps credentials out of public snapshots', async () => {
  await withIntegrationFixture('executor-offline-onboarding', async (fixture) => {
    const client = fixture.client;
    expect(await executorSnapshots(client)).toMatchObject([{ id: 'local', availability: 'ready' }]);
    const created = await client.post<BrowserCreatedExecutor>('/api/v1/executors', {
      label: 'Waiting worker', direction: 'executor-connects',
    });
    expect(created).toEqual({ id: created.id, revision: expect.any(String), direction: 'executor-connects', noTls: false, allowUnverifiedTls: false });
    const exported = await exportControllerConnection({
      repoRoot, configDir: fixture.dirs.config, homeDir: fixture.dirs.home,
    }, created.id);
    const descriptor = new URL(exported);
    expect(descriptor.protocol).toBe('ws:');
    expect(descriptor.pathname).toBe(`/executor/${created.id}`);
    const secret = new URLSearchParams(descriptor.hash.slice(1)).get('secret')!;
    expect(secret).toHaveLength(43);
    const executors = await executorSnapshots(client);
    expect(executors[1]).toMatchObject({ id: created.id, availability: 'offline', projectBasePath: null });
    expect(JSON.stringify(executors)).not.toContain(secret);
    const reveal = await fixture.client.fetch(`/api/v1/executors/${created.id}/connection`);
    expect(reveal.headers.get('cache-control')).toBe('no-store');
    expect(await reveal.json()).toEqual({ revision: expect.any(String), direction: 'executor-connects', noTls: false, allowUnverifiedTls: false });
    const { revision: expectedRevision } = await client.get<BrowserExecutorConnection>(`/api/v1/executors/${created.id}/connection`);
    await client.patch(`/api/v1/executors/${created.id}`, { connection: { direction: 'executor-connects', noTls: true, expectedRevision } });
    expect(await rejectionOf(client.patch(`/api/v1/executors/${created.id}`, {
      connection: { direction: 'executor-connects', noTls: false, expectedRevision },
    }))).toMatchObject({ status: 409, body: { errorCode: 'EXECUTOR_CONNECTION_CHANGED' } });
    const inherited = await client.fetch(`/api/v1/executors/${created.id}/connection`, { headers: { host: 'next-controller.test' } });
    const inheritedBody = await inherited.text();
    expect(JSON.parse(inheritedBody)).toEqual({ revision: expect.any(String), direction: 'executor-connects', noTls: true, allowUnverifiedTls: false });
    expect(inheritedBody).not.toContain(secret);
    const stored = JSON.parse(await readFile(join(fixture.dirs.workspace, 'executors.json'), 'utf8'));
    expect(stored.executors[0].connection).toEqual({
      kind: 'executor-connects', advertisedUrl: null, publicBase: expect.stringMatching(/^http:\/\/127\.0\.0\.1:\d+\/$/u),
    });
    expect(await rejectionOf(client.get(`/api/v1/models?executorId=${created.id}`))).toMatchObject({ status: 503 });
    expect(await rejectionOf(client.delete('/api/v1/executors/local'))).toMatchObject({
      status: 404, body: { errorCode: 'EXECUTOR_NOT_FOUND' },
    });
    await client.patch(`/api/v1/executors/${created.id}`, { label: 'Renamed', enabled: false });
    expect((await executorSnapshots(client))[1]).toMatchObject({ label: 'Renamed', enabled: false });
    await client.delete(`/api/v1/executors/${created.id}`);
    expect(await executorSnapshots(client)).toHaveLength(1);
  }, { executionBackend: 'local' });
}, 30_000);

test('Local and two public workers coexist and retain chats and settings for deleted executors after restart', async () => {
  await withIntegrationFixture('executor-app', async (fixture) => {
    const workers: ExecutorProcess[] = [];
    try {
      const client = fixture.client;
      const a = await directories(join(fixture.dirs.root, 'worker-a'));
      const b = await directories(join(fixture.dirs.root, 'worker-b'));
      const inbound = await client.post<BrowserCreatedExecutor>('/api/v1/executors', {
        label: 'Inbound', direction: 'executor-connects', noTls: true,
      });
      const inboundUrl = new URL(await exportControllerConnection({
        repoRoot, configDir: fixture.dirs.config, homeDir: fixture.dirs.home,
      }, inbound.id));
      inboundUrl.protocol = 'ws:';
      inboundUrl.host = new URL(fixture.garcon.baseUrl).host;
      const workerA = await ExecutorProcess.start({
        repoRoot, directories: a, environment: {}, connection: { kind: 'dial', url: inboundUrl.href },
      });
      workers.push(workerA);
      await waitReady(client, inbound.id);
      const workerB = await ExecutorProcess.start({
        repoRoot, directories: b, environment: {}, connection: { kind: 'listen', port: 0, bindAddress: '127.0.0.1' },
      });
      workers.push(workerB);
      expect(new URL(await workerB.listening()).hostname).toBe('127.0.0.1');
      const outboundUrl = new URL(await workerB.connectionUrl());
      outboundUrl.hostname = '127.0.0.1';
      const outbound = await client.post<BrowserCreatedExecutor>('/api/v1/executors', {
        label: 'Outbound', direction: 'controller-connects', connectionUrl: outboundUrl.href, noTls: true,
      });
      await waitReady(client, outbound.id);
      expect((await executorSnapshots(client)).map((executor) => executor.availability)).toEqual(['ready', 'ready', 'ready']);

      const agent = fixture.directAgents.openAi;
      for (const executor of [inbound, outbound]) {
        await client.put(`/api/v1/api-provider-assignments?executorId=${executor.id}&apiProviderId=${agent.provider.providerId}`, {});
      }
      const chatA = fixture.newChatId();
      const chatB = fixture.newChatId();
      const localChat = fixture.newChatId();
      const startedA = await client.startDirectChat({ executorId: inbound.id, chatId: chatA, projectPath: a.project, agent, content: 'Synthetic input A' });
      await client.waitForTurnTerminal(chatA, startedA.turnId);
      await client.waitForProcessing(chatA, false);
      const schedules = await client.createScheduledPrompt({
        expectedRevision: (await client.getScheduledPrompts()).revision,
        scheduledPrompt: {
          prompt: 'Synthetic future prompt',
          schedule: { type: 'once', runAtUtc: '2099-01-01T00:00:00.000Z' },
          target: {
            type: 'new-chat', executorId: inbound.id, agentId: agent.agentId, projectPath: a.project,
            model: agent.provider.model, apiProviderId: agent.provider.providerId,
            modelEndpointId: agent.provider.endpointId, modelProtocol: agent.provider.protocol,
            permissionMode: 'default', thinkingMode: 'none', agentSettingsById: {}, tags: [],
            preambleChoice: { mode: 'defaults' },
          },
        },
      });
      const preambles = (await client.post<{ snapshot: PreamblesSnapshot }>('/api/v1/preambles', {
        expectedRevision: (await client.get<PreamblesSnapshot>('/api/v1/preambles')).revision,
        preamble: {
          enabled: true, title: 'Synthetic remote preamble', content: 'Synthetic preamble body',
          scope: { type: 'project-paths', rules: [{ executorId: inbound.id, projectPath: a.project, includeNested: false }] },
        },
      })).snapshot;
      const held = fixture.fakeProviders.openAi.holdNext({ model: agent.provider.model });
      const startedB = await client.startDirectChat({ executorId: outbound.id, chatId: chatB, projectPath: b.project, agent, content: 'Synthetic input B' });
      await held.received;
      expect(await rejectionOf(client.patch(`/api/v1/executors/${outbound.id}`, { enabled: false }))).toMatchObject({ status: 409 });
      expect(await rejectionOf(client.delete(`/api/v1/executors/${outbound.id}`))).toMatchObject({ status: 409 });
      await client.patch(`/api/v1/executors/${outbound.id}`, { label: 'Running worker' });
      await client.patch(`/api/v1/executors/${inbound.id}`, { enabled: false });
      expect((await executorSnapshots(client)).find((executor) => executor.id === outbound.id)?.availability).toBe('ready');
      const local = await client.startDirectChat({ executorId: 'local', chatId: localChat, projectPath: fixture.dirs.project, agent, content: 'Synthetic local input' });
      await client.waitForTurnTerminal(localChat, local.turnId);
      held.releaseText('Synthetic answer B');
      await client.waitForTurnTerminal(chatB, startedB.turnId);

      const localFile = join(fixture.dirs.project, 'input.txt');
      await writeFile(localFile, 'Controller content');
      const blocked = await fixture.client.fetch(`/api/v1/files/text?projectPath=${encodeURIComponent(fixture.dirs.project)}&path=input.txt`, {
        method: 'PUT', headers: { 'Content-Type': 'Application/JSON' },
        body: JSON.stringify({ executorId: outbound.id, content: 'Do not write', expectedRevision: 'v1:synthetic', conflictResolution: 'overwrite' }),
      });
      expect(blocked.status).toBe(400);
      expect(await readFile(localFile, 'utf8')).toBe('Controller content');

      await client.updateSettings({ ui: { promptRefinement: {
        executorId: inbound.id, agentId: agent.agentId, model: agent.provider.model,
        apiProviderId: agent.provider.providerId, modelEndpointId: agent.provider.endpointId,
        modelProtocol: agent.provider.protocol, thinkingMode: 'none',
      } } });
      await client.delete(`/api/v1/executors/${inbound.id}`);
      expect(await rejectionOf(client.get(`/api/v1/models?executorId=${inbound.id}`))).toMatchObject({ status: 503 });
      const requestCount = fixture.fakeProviders.openAi.requests().length;
      expect(await rejectionOf(client.refinePrompt({ draft: 'Synthetic draft', target: 'prompt' }))).toMatchObject({ status: 502, body: { errorCode: 'PROMPT_REFINEMENT_FAILED' } });
      expect(fixture.fakeProviders.openAi.requests()).toHaveLength(requestCount);

      for (const worker of workers) await worker.stop();
      workers.length = 0;
      await fixture.crashAndRestartGarcon();
      expect((await executorSnapshots(fixture.client)).map((executor) => executor.availability)).toEqual(['ready', 'offline']);
      expect((await fixture.client.get<RemoteSettingsSnapshot>('/api/v1/app/settings')).ui.promptRefinement?.executorId).toBe(inbound.id);
      expect((await fixture.client.getScheduledPrompts()).prompts).toEqual(schedules.snapshot.prompts);
      expect(await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles')).toEqual(preambles);
      const chats = (await fixture.client.listChats()).sessions;
      expect(chats.find((chat) => chat.id === chatA)).toMatchObject({ executorId: inbound.id, projectPath: a.project });
      expect(chats.find((chat) => chat.id === chatB)).toMatchObject({ executorId: outbound.id, projectPath: b.project });
      expect(userContents((await fixture.client.getMessages(chatA)).messages)).toEqual(['Synthetic input A']);
      expect(userContents((await fixture.client.getMessages(chatB)).messages)).toEqual(['Synthetic input B']);
      await fixture.client.deleteChat(chatA);
      expect((await fixture.client.listChats()).sessions.some((chat) => chat.id === chatA)).toBe(false);
    } finally {
      for (const worker of workers.reverse()) await worker.stop();
    }
  }, { executionBackend: 'local' });
}, 60_000);
