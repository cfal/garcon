import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ApiProviderUpdateResult } from '../../../contract/api-providers.js';
import { withTimeout } from '../../support/deferred.js';
import { executionBackend } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { INTEGRATION_OPENAI_API_KEY } from '../../support/openai-test-contract.js';
import { NATIVE_AGENT_IDS, OTHER_AGENT_IDS } from '../../../contract/provider-proxy.js';
import { profileRevision, recordingProxy } from '../../support/provider-proxy.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const direct = { mode: 'direct' } as const;
const inherit = { mode: 'inherit' } as const;

function inheritedProxy(address: string) {
  return { HTTP_PROXY: address, http_proxy: address, NO_PROXY: '', no_proxy: '' };
}

test('provider proxy routes discovery, streaming, resume and generation on the selected executor', async () => {
  const worker = await recordingProxy();
  const controller = await recordingProxy();
  const custom = await recordingProxy();
  try {
    await withIntegrationFixture('provider-proxy', async fixture => {
      const { client, directAgents, fakeProviders } = fixture;
      const agent = directAgents.openAi;
      const { providerId, endpointId, protocol, model } = agent.provider;
      const origin = fakeProviders.openAi.baseUrl;
      worker.allow(origin);
      custom.allow(origin);
      const baseUrl = `${origin}/v1`;
      const profile = `/api/v1/api-providers?id=${providerId}`;
      const models = `/api/v1/api-providers/models?executorId=${client.executorId}`;
      const probe = `/api/v1/api-providers/test?executorId=${client.executorId}`;
      const revision = await profileRevision(fixture, providerId);
      const discovery = { apiProviderId: providerId, endpointId, protocol, baseUrl, revision };
      const getModels = (key: string) => ({ line: `GET ${baseUrl}/models HTTP/1.1`, authorization: `Bearer ${key}` });
      const completion = { line: `POST ${baseUrl}/chat/completions HTTP/1.1`, authorization: `Bearer ${INTEGRATION_OPENAI_API_KEY}` };
      expect(await client.post(models, discovery)).toMatchObject({ success: true });
      expect(worker.calls).toEqual([getModels(INTEGRATION_OPENAI_API_KEY)]);
      const saved = await client.put<ApiProviderUpdateResult>(profile, { revision, proxy: custom.policy });
      expect(saved.revision).toBe(revision + 1);
      expect(await rejectionOf(client.put(profile, { revision, proxy: direct }))).toMatchObject({ status: 409 });
      const reference = { apiProviderId: providerId, endpointId, revision: saved.revision };
      const draft = {
        ...reference, templateId: 'custom', label: 'Synthetic',
        endpoint: { protocol, baseUrl, defaultModel: model, models: [{ value: model, label: model }],
          modelDiscovery: 'openai-models', supportsImages: false, apiKey: { action: 'keep' } },
      };
      const fetchModels = { ...discovery, ...reference };
      for (const [path, body] of [[probe, draft], [models, fetchModels]] as const) {
        expect(await client.post(path, body)).toMatchObject({ success: false });
        expect(await client.post(path, { ...body, proxy: worker.policy })).toMatchObject({ success: false });
        expect(await client.post(path, { ...body, proxy: custom.policy })).toMatchObject({ success: true });
      }
      expect(custom.calls).toEqual([getModels(INTEGRATION_OPENAI_API_KEY), getModels(INTEGRATION_OPENAI_API_KEY)]);
      expect(worker.calls).toHaveLength(1);
      expect(await client.post(models, { ...fetchModels, proxy: worker.policy, apiKey: 'draft-key' }))
        .toMatchObject({ success: true });
      expect(worker.calls).toEqual([getModels(INTEGRATION_OPENAI_API_KEY), getModels('draft-key')]);

      const chatId = fixture.newChatId();
      const queued = fakeProviders.openAi.holdNext({ lastUserText: 'queued' });
      const held = fakeProviders.openAi.holdNext({ lastUserText: 'first' });
      try {
        const started = await client.startDirectChat({ chatId, agent, projectPath: fixture.executionDirs.project, content: 'first' });
        const terminal = client.waitForTurnTerminal(chatId, started.turnId);
        await Promise.race([held.received, terminal]);
        expect(custom.calls.slice(2)).toEqual([completion]);
        await client.enqueueNew(chatId, 'queued');
        await client.put(profile, { revision: saved.revision, proxy: direct });
        held.releaseEcho();
        expect(await terminal).toMatchObject({ type: 'agent-run-finished' });
        await withTimeout(queued.received, 8_000, () => 'Queued turn did not reach the model after the proxy edit');
        expect(custom.calls).toHaveLength(3);
        expect(worker.calls).toHaveLength(2);
        const cursor = client.markEvents();
        queued.releaseEcho();
        expect(await client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor }))
          .toMatchObject({ type: 'agent-run-finished' });
      } finally {
        held.releaseEcho();
        queued.releaseEcho();
      }
      const afterIndex = client.markEvents();
      const resumed = await client.runDirectChat({ chatId, agent, content: 'second' });
      expect(await client.waitForTurnTerminal(chatId, resumed.turnId, { afterIndex })).toMatchObject({ type: 'agent-run-finished' });
      expect(fakeProviders.openAi.requests().map(call => call.lastUserText)).toEqual(['first', 'queued', 'second']);
      expect(custom.calls).toHaveLength(3);
      await client.put(profile, { revision: saved.revision + 1, proxy: custom.policy });
      const title = fakeProviders.openAi.holdNext({});
      const pending = client.generateChatTitle({ chatId, message: 'Generate a synthetic title' });
      try {
        await Promise.race([title.received, pending]);
      } finally {
        title.releaseText('Synthetic title');
      }
      expect(await pending).toMatchObject({ success: true, title: 'Synthetic title' });
      expect(custom.calls.slice(2)).toEqual([completion, completion]);
      expect(worker.calls).toHaveLength(2);
      expect(controller.calls).toEqual([]);
      if (client.executorId !== 'local') {
        await client.patch(`/api/v1/executors/${client.executorId}`, { enabled: false });
        expect(await rejectionOf(client.post(models, { protocol, baseUrl, proxy: custom.policy }))).toMatchObject({ status: 503 });
        expect(custom.calls).toHaveLength(4);
        expect(controller.calls).toEqual([]);
      }
    }, {
      chatTitleAgent: 'openAi',
      executorEnvironment: inheritedProxy(worker.httpProxy),
      controllerEnvironment: executionBackend() === 'local' ? {} : inheritedProxy(controller.httpProxy),
    });
  } finally {
    worker.close();
    controller.close();
    custom.close();
  }
}, 45_000);

test('provider proxy applies native Claude settings and lets profiles override them across restart', async () => {
  const names = ['HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY', 'NO_PROXY', 'http_proxy', 'https_proxy', 'all_proxy', 'no_proxy'];
  const inherited = Object.fromEntries(names.map((name, index) => [
    name, name.toLowerCase() === 'no_proxy' ? `ignored-${index}.invalid` : `http://127.0.0.1:${31000 + index}`,
  ]));
  const native = { mode: 'custom', httpsProxy: 'http://127.0.0.1:31234', noProxy: 'native.invalid' };
  const expected = { HTTPS_PROXY: native.httpsProxy, https_proxy: native.httpsProxy, NO_PROXY: native.noProxy, no_proxy: native.noProxy };
  const environment: Record<string, string> = { ...inherited, ANTHROPIC_API_KEY: 'synthetic-claude-key' };
  await withIntegrationFixture('provider-proxy-claude', async fixture => {
    const { client, directAgents } = fixture;
    const settings = `/api/v1/agent-proxies?executorId=${client.executorId}`;
    const { providerId, endpointId, model, protocol } = directAgents.anthropic.provider;
    const profile = `/api/v1/api-providers?id=${providerId}`;
    const claude = (await client.listAgentCatalog()).agents.find(agent => agent.id === 'claude')!;
    const selection = { model, apiProviderId: providerId, modelEndpointId: endpointId, modelProtocol: protocol };
    const options = { permissionMode: 'default', thinkingMode: 'none', agentSettings: claude.defaultSettings } as const;
    const launches = async () => (await Bun.file(join(fixture.executionDirs.root, 'launches')).text())
      .trim().split('\n').map(line => JSON.parse(line));
    async function start(route: { model: string }) {
      const chatId = fixture.newChatId();
      const started = await fixture.client.startChat({
        origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        chatId, agentId: 'claude', projectPath: fixture.executionDirs.project, command: 'synthetic prompt',
        ...options, ...route,
      });
      expect(await fixture.client.waitForTurnTerminal(chatId, started.turnId)).toMatchObject({ type: 'agent-run-finished' });
      return chatId;
    }
    for (const agentId of [...NATIVE_AGENT_IDS, ...OTHER_AGENT_IDS]) {
      expect(await client.put(settings, { agentId, expected: inherit, proxy: inherit })).toEqual({ byAgent: {} });
    }
    await client.put(settings, { agentId: 'claude', expected: inherit, proxy: native });
    expect(await rejectionOf(client.put(settings, { agentId: 'claude', expected: inherit, proxy: direct })))
      .toMatchObject({ status: 409 });
    const offline = await client.post<{ id: string }>('/api/v1/executors', {
      label: 'Synthetic offline worker', direction: 'executor-connects',
    });
    await Promise.all([
      client.put(settings, { agentId: 'codex', expected: inherit, proxy: direct }),
      client.put(`/api/v1/agent-proxies?executorId=${offline.id}`, { agentId: 'claude', expected: inherit, proxy: direct }),
    ]);
    await client.delete(`/api/v1/executors/${offline.id}`);
    const stored = await Bun.file(join(fixture.dirs.workspace, 'executors.json')).json();
    expect(stored.agentProxies).toEqual({ [client.executorId]: { claude: native, codex: direct } });
    const nativeId = await start({ model: claude.defaultModel });
    expect((await launches()).at(-1)).toEqual({ kind: 'start', env: expected });
    await start(selection);
    expect((await launches()).at(-1)).toEqual({ kind: 'start', env: inherited });
    await client.put(profile, { revision: await profileRevision(fixture, providerId), proxy: direct });
    await fixture.restartGarcon();
    expect(await fixture.client.get(settings)).toEqual({ byAgent: { claude: native, codex: direct } });
    const resumed = await fixture.client.runChat({
      clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), chatId: nativeId,
      command: 'synthetic resume', model: claude.defaultModel, ...options,
    });
    expect(await fixture.client.waitForTurnTerminal(nativeId, resumed.turnId)).toMatchObject({ type: 'agent-run-finished' });
    expect((await launches()).at(-1)).toEqual({ kind: 'resume', env: expected });
    const chatId = await start(selection);
    expect((await launches()).at(-1)).toEqual({ kind: 'start', env: {} });
    await fixture.client.updateSettings({ ui: { chatTitle: {
      enabled: false, executorId: fixture.client.executorId, agentId: 'claude', thinkingMode: 'none', ...selection,
    } } });
    expect(await fixture.client.generateChatTitle({ chatId, message: 'Synthetic title input' })).toMatchObject({ success: true });
    expect((await launches()).at(-1)).toEqual({ kind: 'query', env: {} });
  }, {
    serverEnvironment: environment,
    async prepareWorkspace({ root, home }) {
      const binary = join(root, 'claude');
      const fake = new URL('../../support/fake-claude-cli.ts', import.meta.url);
      await writeFile(binary, `#!${process.execPath}
import { appendFileSync } from 'node:fs';
const flags = process.argv.slice(2).map(arg => arg.split('=', 1)[0]);
let kind;
if (flags.includes('--print') && !flags.includes('--output-format')) kind = 'query';
else if (flags.includes('--resume')) kind = 'resume';
else if (flags.includes('--session-id')) kind = 'start';
if (kind) {
  const env = Object.fromEntries(${JSON.stringify(names)}.map(name => [name, process.env[name]]));
  appendFileSync(${JSON.stringify(join(root, 'launches'))}, JSON.stringify({ kind, env }) + '\\n');
}
if (kind === 'query') console.log('Synthetic title');
else await import(${JSON.stringify(fake.href)});
`, { mode: 0o755 });
      environment.CLAUDE_BINARY = binary;
      environment.CLAUDE_CONFIG_DIR = join(home, '.claude-integration');
    },
  });
}, 45_000);
