import { getAgentProxies, updateAgentProxy } from '../agent-proxies';
import { afterEach, expect, it, vi } from 'vitest';
import { createApiProvider, deleteApiProvider, discoverApiProviderModels, getApiProviderManagement, testApiProvider, updateApiProvider } from '../api-providers';

afterEach(() => vi.unstubAllGlobals());

it.each(['local', '22222222-2222-4222-8222-222222222222'])('qualifies endpoint test and model discovery by %s', async (executorId) => {
	const fetchMock = vi.fn<typeof fetch>(async () => Response.json({ success: true }));
	vi.stubGlobal('fetch', fetchMock);
	const request = {
		protocol: 'openai-compatible' as const, baseUrl: 'http://localhost:11434/v1',
		modelDiscovery: 'openai-models' as const,
	};
	const proxy = { mode: 'direct' } as const;
	await discoverApiProviderModels({ ...request, proxy }, executorId);
	await testApiProvider({
		proxy, templateId: 'custom', label: 'Synthetic endpoint',
		endpoint: { ...request, defaultModel: 'synthetic-model', models: [], supportsImages: false },
	}, executorId);
	for (const [index, path] of ['models', 'test'].entries()) {
		const [url, options] = fetchMock.mock.calls[index]!;
		expect(url).toBe(`/api/v1/api-providers/${path}?executorId=${executorId}`);
		expect(options?.method).toBe('POST');
		expect(JSON.parse(String(options?.body)).proxy).toEqual(proxy);
	}
});

it('uses explicit executor grants and revisioned global edits with acknowledged shared deletion', async () => {
	const fetchMock = vi.fn<typeof fetch>(async () => Response.json({}));
	vi.stubGlobal('fetch', fetchMock);
	await getApiProviderManagement();
	await updateApiProvider('synthetic_profile', { revision: 3, label: 'Updated profile', executorIds: [] });
	await deleteApiProvider('synthetic_profile');
	await createApiProvider({ executorIds: ['local', '22222222-2222-4222-8222-222222222222'], templateId: 'custom', label: 'New profile', endpoint: {
		protocol: 'openai-compatible', baseUrl: 'http://localhost:11434/v1', defaultModel: 'synthetic', models: [], supportsImages: false,
	} });
	expect(fetchMock.mock.calls.map(([url, options]) => [url, options?.method ?? 'GET'])).toEqual([
		['/api/v1/api-providers', 'GET'],
		['/api/v1/api-providers?id=synthetic_profile', 'PUT'],
		['/api/v1/api-providers?id=synthetic_profile&acknowledgeSharedImpact=true', 'DELETE'],
		['/api/v1/api-providers?executorId=local', 'POST'],
	]);
	expect(JSON.parse(String(fetchMock.mock.calls[1]![1]?.body))).toEqual({ revision: 3, label: 'Updated profile', executorIds: [] });
	expect(JSON.parse(String(fetchMock.mock.calls[3]![1]?.body)).executorIds).toEqual(['local', '22222222-2222-4222-8222-222222222222']);
});

it('sends one expected native policy and only the revision for a shared proxy edit', async () => {
	const fetchMock = vi.fn<typeof fetch>(async () => Response.json({ byAgent: {} }));
	vi.stubGlobal('fetch', fetchMock);
	const expected = { mode: 'inherit' } as const;
	const proxy = { mode: 'direct' } as const;
	await getAgentProxies('local');
	await updateAgentProxy('local', 'codex', expected, proxy);
	await updateApiProvider('example', { revision: 7, proxy });
	expect(fetchMock.mock.calls.slice(0, 2).map(([url]) => url)).toEqual(Array(2).fill('/api/v1/agent-proxies?executorId=local'));
	expect(JSON.parse(String(fetchMock.mock.calls[1]![1]?.body))).toEqual({ agentId: 'codex', expected, proxy });
	expect(JSON.parse(String(fetchMock.mock.calls[2]![1]?.body))).toEqual({ revision: 7, proxy });
});
