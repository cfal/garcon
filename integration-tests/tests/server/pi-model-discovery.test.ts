import { expect, it } from 'bun:test';
import { mkdir, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { AgentCatalog } from '../../../contract/agents.js';
import type { SharedModelOption } from '../../../contract/models.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { PI_DISCOVERY_MODELS, preparePiModelDiscoveryFixture } from '../../support/pi-model-discovery-fixture.js';
import { PI_BINARY } from '../../support/pinned-agent-binaries.js';
import { rejectionOf } from '../../support/promise-assertions.js';

async function discover(
  name: string,
  { env = {}, prepare }: {
    env?: Record<string, string> | ((home: string) => Record<string, string>);
    prepare?: (home: string) => Promise<unknown>;
  } = {},
): Promise<SharedModelOption[]> {
  const node = Bun.which('node');
  if (!node) throw new Error('The pinned Pi CLI requires Node.');

  return withIntegrationFixture(name, async ({ client }) => {
    const query = new URLSearchParams({ agent: 'pi', executorId: client.executorId });
    const { catalog } = await client.get<{ catalog: AgentCatalog }>(`/api/v1/models?${query}`);
    expect(catalog.agents.map(agent => agent.id)).toEqual(['pi']);
    return [...catalog.agents[0]!.models];
  }, {
    executionBackend: 'local',
    resolveServerEnvironment: ({ home }) => ({
      PATH: join(home, 'bin'), PI_CODING_AGENT_DIR: join(home, '.pi', 'agent'),
      ...(typeof env === 'function' ? env(home) : env),
    }),
    prepareWorkspace: async ({ home }) => {
      const bin = join(home, 'bin');
      await mkdir(bin, { recursive: true });
      await symlink(node, join(bin, 'node'));
      await symlink(PI_BINARY, join(bin, 'pi'));
      await prepare?.(home);
    },
  });
}

it('discovers configured legacy, native, and virtual extension models through the installed CLI', async () => {
  const models = await discover('pi-extension-models', { prepare: preparePiModelDiscoveryFixture });
  expect(models.map((model) => model.value).sort()).toEqual(PI_DISCOVERY_MODELS);
  expect(models).toContainEqual({ value: 'garcon-discovery/physical', label: 'garcon-discovery: physical', supportsImages: false });
  expect(models).toContainEqual({ value: 'garcon-native/native', label: 'garcon-native: native', supportsImages: false });
  expect(models).toContainEqual({ value: 'garcon-router/auto', label: 'garcon-router: auto', supportsImages: true });
}, 30_000);

it('lists only chat models from a mixed models.json provider', async () => {
  const models = await discover('pi-mixed-models', {
    prepare: async home => {
      const agentDir = join(home, '.pi', 'agent');
      await mkdir(agentDir, { recursive: true });
      await writeFile(join(agentDir, 'models.json'), JSON.stringify({
        providers: {
          mixed: {
            baseUrl: 'http://127.0.0.1:1/v1', apiKey: 'synthetic-key', api: 'openai-completions',
            models: [
              { id: 'shared', input: ['text', 'image'] },
              { type: 'classifier', id: 'shared', api: 'typesafe-system-one', contextWindow: 8192 },
              { type: 'image', id: 'image-only', api: 'openrouter-images' },
            ],
          },
        },
      }));
    },
  });
  expect(models).toEqual([{ value: 'mixed/shared', label: 'mixed: shared', supportsImages: true }]);
}, 30_000);

it('discovers the renamed Azure provider without duplicating classifier variants through the CLI', async () => {
  const models = await discover('pi-azure-models', { env: {
    AZURE_OPENAI_API_KEY: 'synthetic-key', OPENAI_API_KEY: 'synthetic-key', GEMINI_API_KEY: 'synthetic-key',
  } });
  const values = models.map((model) => model.value);
  expect(values).toContain('azure/gpt-5.4');
  expect(values).toContain('azure/deepseek-v4-pro');
  expect(values).toContain('azure/gpt-6.2-astra');
  expect(values).toContain('azure/gpt-6.2-sol');
  expect(values).toContain('azure/gpt-6.3-astra');
  expect(values.some((value) => value.startsWith('azure-openai-responses/'))).toBe(false);
  expect(values).toContain('openai/gpt-5.5');
  expect(values).toContain('openai/gpt-6.1-terra');
  expect(values).toContain('openai/gpt-6.2-astra');
  expect(values).toContain('openai/gpt-6.2-sol');
  expect(values).toContain('openai/gpt-6.3-astra');
  expect(values).toContain('google/gemini-robotics-er-2-preview');
  expect(values).not.toContain('openai/gpt-realtime-2.1');
  expect(values).not.toContain('google/gemini-3.1-flash-live-preview');
  expect(values).not.toContain('google/gemini-3.1-flash-lite-image');
  expect(values.filter((value) => value === 'openai/gpt-6-luna')).toHaveLength(1);
}, 30_000);

it.each([false, true])('preserves offline OpenRouter model rank and IDs (empty snapshot: %s)', async (empty) => {
  const models = await discover('pi-openrouter-models', {
    env: home => ({ OPENROUTER_API_KEY: 'synthetic-key', NODE_OPTIONS: `--require="${join(home, 'no-network.cjs')}"` }),
    prepare: async home => {
      const agentDir = join(home, '.pi', 'agent');
      await mkdir(agentDir, { recursive: true });
      const chatModel = {
        id: 'garcon-personalized', name: 'Personalized', provider: 'openrouter',
        api: 'openai-completions', baseUrl: 'http://127.0.0.1:1/v1',
        reasoning: false, input: ['text', 'image'], contextWindow: 8192, maxTokens: 1024,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      };
      await writeFile(join(agentDir, 'models-store.json'), JSON.stringify({
        openrouter: {
          checkedAt: 1,
          models: empty ? [] : [
            chatModel,
            { ...chatModel, id: 'ranked-first', rank: -1, label: 'Preferred model', input: ['text'] },
            { ...chatModel, type: 'classifier', id: 'classifier-only', api: 'typesafe-system-one' },
          ],
        },
      }));
      await writeFile(join(home, 'no-network.cjs'), "globalThis.fetch = () => { process.exit(79); };");
    },
  });
  if (empty) {
    expect(models.length).toBeGreaterThan(1);
    expect(models.every((model) => model.value.startsWith('openrouter/'))).toBe(true);
  } else {
    expect(models).toEqual([
      { value: 'openrouter/ranked-first', label: 'openrouter: ranked-first', supportsImages: false },
      { value: 'openrouter/garcon-personalized', label: 'openrouter: garcon-personalized', supportsImages: true },
    ]);
  }
}, 30_000);

it('distinguishes a signed-out installation from broken model configuration', async () => {
  expect(await discover('pi-signed-out')).toEqual([]);
  const failure = await rejectionOf(discover('pi-broken-models', {
    prepare: async home => {
      const agentDir = join(home, '.pi', 'agent');
      await mkdir(agentDir, { recursive: true });
      await writeFile(join(agentDir, 'models.json'), '{invalid');
    },
  }));
  expect(failure).toMatchObject({
    status: 503,
    body: { error: 'Model discovery unavailable', reason: expect.stringContaining('discovery errors') },
  });
}, 30_000);
