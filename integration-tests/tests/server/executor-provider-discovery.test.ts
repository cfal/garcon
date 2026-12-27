import { expect, test } from 'bun:test';
import type { ApiProviderCatalogEntry, ApiProviderModelDiscoveryResponse } from '../../../contract/api-providers.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

test.each(['remote-controller-dials', 'remote-executor-dials'] as const)('endpoint probes use the selected %s executor without falling back when disabled', async (executionBackend) => {
  const calls: string[] = [];
  const endpoint = Bun.serve({
    hostname: '0.0.0.0', port: 0,
    fetch(request) {
      calls.push(new URL(request.url).pathname);
      if (request.headers.get('authorization') !== 'Bearer synthetic-discovery-key') return new Response(null, { status: 401 });
      return Response.json({ data: [{ id: 'synthetic-worker-model' }] });
    },
  });
  try {
    await withIntegrationFixture(`provider-discovery-${executionBackend}`, async ({ client }) => {
      const input = {
        templateId: 'custom', label: 'Synthetic discovery endpoint',
        endpoint: {
          protocol: 'openai-compatible', baseUrl: `http://localhost:${endpoint.port}/v1`,
          apiKey: { action: 'replace', value: 'synthetic-discovery-key' }, defaultModel: 'synthetic-worker-model',
          models: [{ value: 'synthetic-worker-model', label: 'Synthetic Model' }],
          modelDiscovery: 'openai-models', supportsImages: false,
        },
      };
      const saved = await client.post<ApiProviderCatalogEntry>(`/api/v1/api-providers?executorId=${client.executorId}`, input);
      const discovery = { protocol: 'openai-compatible', baseUrl: input.endpoint.baseUrl,
        apiProviderId: saved.id, endpointId: saved.endpoints[0]!.id, revision: saved.revision };
      for (const [path, body] of [['test', input], ['models', discovery]] as const) {
        const result = await client.post<ApiProviderModelDiscoveryResponse>(`/api/v1/api-providers/${path}?executorId=${client.executorId}`, body);
        expect(result).toEqual({ success: true, models: [{ value: 'synthetic-worker-model', label: 'synthetic-worker-model' }] });
      }
      const withoutDiscovery = { ...input, endpoint: { ...input.endpoint, modelDiscovery: 'none' } };
      for (const body of [withoutDiscovery, { ...withoutDiscovery, apiProviderId: saved.id, endpointId: saved.endpoints[0]!.id,
        revision: saved.revision, endpoint: { ...withoutDiscovery.endpoint, id: saved.endpoints[0]!.id, apiKey: { action: 'keep' } } }]) {
        expect(await client.post<ApiProviderModelDiscoveryResponse>(`/api/v1/api-providers/test?executorId=${client.executorId}`, body)).toEqual({
          success: false, error: 'This provider does not support testing. Save it and send a message to check the connection.',
        });
      }
      expect(calls).toEqual(['/v1/models', '/v1/models']);
      await client.patch(`/api/v1/executors/${client.executorId}`, { enabled: false });
      for (const [path, body] of [['test', input], ['models', discovery]] as const) {
        expect(await rejectionOf(client.post(`/api/v1/api-providers/${path}?executorId=${client.executorId}`, body))).toMatchObject({ status: 503, body: { errorCode: 'EXECUTOR_UNAVAILABLE' } });
      }
      expect(calls).toHaveLength(2);
      expect(await rejectionOf(client.post('/api/v1/api-providers/models', discovery))).toMatchObject({ status: 409, body: { errorCode: 'API_PROVIDER_UNAVAILABLE' } });
      await client.put(`/api/v1/api-provider-assignments?executorId=local&apiProviderId=${saved.id}`, {});
      expect(await client.post<ApiProviderModelDiscoveryResponse>('/api/v1/api-providers/models', discovery)).toMatchObject({ success: true });
      expect(calls).toHaveLength(3);
    }, { executionBackend });
  } finally { endpoint.stop(true); }
}, 30_000);
