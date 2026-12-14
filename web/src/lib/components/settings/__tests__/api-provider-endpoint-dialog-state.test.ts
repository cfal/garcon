import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
	createApiProvider,
	updateApiProvider,
	deleteApiProvider,
	discoverApiProviderModels,
	testApiProvider,
} from '$lib/api/api-providers.js';
import {
	ApiProviderEndpointDialogState,
} from '../api-provider-endpoint-dialog-state.svelte.ts';
import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import type { ApiProviderCatalogEntry } from '$shared/api-providers';
import { detectApiKeyProvider } from '../api-key-provider';

vi.mock('$lib/api/api-providers.js', () => ({
	createApiProvider: vi.fn(),
	deleteApiProvider: vi.fn(),
	discoverApiProviderModels: vi.fn(),
	testApiProvider: vi.fn(),
	updateApiProvider: vi.fn(),
}));

function makeModelCatalog(endpoint: ReturnType<ModelCatalogStore['findEndpoint']> = null) {
	return {
		executorId: 'local',
		findEndpoint: vi.fn(() => endpoint),
		forceRefresh: vi.fn().mockResolvedValue(undefined),
		invalidateAll: vi.fn(),
	};
}

function dialogPorts(catalog: Pick<ModelCatalogStore, 'executorId' | 'findEndpoint' | 'forceRefresh' | 'invalidateAll'> = makeModelCatalog(), mode: 'inherit' | 'direct' = 'inherit') {
	return {
		modelCatalog: catalog,
		providers: {
			findEndpoint: (id: string) => {
				const found = catalog.findEndpoint(id);
				return found && { ...found, apiProvider: { ...found.apiProvider, proxy: { mode } } };
			},
			isAssigned: () => true,
			executorIdsFor: () => [catalog.executorId],
			invalidate: () => catalog.invalidateAll(),
			refresh: async () => {},
		},
		isExecutorReady: () => true,
	} satisfies Pick<ConstructorParameters<typeof ApiProviderEndpointDialogState>[0], 'modelCatalog' | 'providers' | 'isExecutorReady'>;
}

describe('ApiProviderEndpointDialogState', () => {
	it('prefills a key draft without probing or saving and clears credentials on dispose', async () => {
		const apiKey = 'sk-or-v1-synthetic_key';
		const template = detectApiKeyProvider(apiKey)!;
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(),
			getProtocol: () => template.protocol,
			getEndpointId: () => null,
			getInitialKeyDraft: () => ({ apiKey, template }),
		});
		await dialog.load();
		expect(dialog.payload()).toMatchObject({
			label: 'OpenRouter',
			endpoint: { baseUrl: template.baseUrl, apiKey },
		});
		expect(dialog.executorIds).toEqual(['local']);
		expect(createApiProvider).not.toHaveBeenCalled();
		expect(discoverApiProviderModels).not.toHaveBeenCalled();
		expect(testApiProvider).not.toHaveBeenCalled();
		dialog.dispose();
		expect(dialog.apiKey).toBe('');
	});
	beforeEach(() => {
		vi.mocked(createApiProvider).mockReset();
		vi.mocked(updateApiProvider).mockReset();
		vi.mocked(deleteApiProvider).mockReset();
		vi.mocked(discoverApiProviderModels).mockReset();
		vi.mocked(testApiProvider).mockReset();
	});

	it('omits OpenAI capabilities for Anthropic-compatible endpoints', () => {
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'anthropic-messages',
			getEndpointId: () => null,
			getTemplateId: () => 'custom',
		});

		dialog.beginCreate();

		expect(dialog.usesOpenAiCapabilityToggles).toBe(false);
		expect(dialog.supportsChatCompletionsApi).toBe(false);
		expect(dialog.supportsResponsesApi).toBe(false);
		expect(dialog.hasRequiredApiCapability).toBe(true);
		expect(dialog.payload().endpoint.capabilities).toBeUndefined();
	});

	it('maps OpenAI capability toggles to endpoint capabilities', () => {
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => null,
			getTemplateId: () => 'custom',
		});

		dialog.beginCreate();

		expect(dialog.usesOpenAiCapabilityToggles).toBe(true);
		expect(dialog.supportsChatCompletionsApi).toBe(true);
		expect(dialog.supportsResponsesApi).toBe(false);
		expect(dialog.payload().endpoint.capabilities).toEqual({
			chatCompletions: true,
			responses: false,
		});

		dialog.setSupportsResponsesApi(true);

		expect(dialog.supportsResponsesApi).toBe(true);
		expect(dialog.payload().endpoint.capabilities).toEqual({
			chatCompletions: true,
			responses: true,
		});

		dialog.setSupportsChatCompletionsApi(false);

		expect(dialog.supportsChatCompletionsApi).toBe(false);
		expect(dialog.payload().endpoint.capabilities).toEqual({
			chatCompletions: false,
			responses: true,
		});
	});

	it('loads edit state without exposing the stored API key', async () => {
		const endpoint: NonNullable<ReturnType<ModelCatalogStore['findEndpoint']>> = {
			apiProvider: {
				id: 'zai',
				revision: 1, createdAt: '', updatedAt: '', endpoints: [],
				label: 'Z.AI',
				templateId: 'zai',
			},
			endpoint: {
				id: 'zai_openai',
				protocol: 'openai-compatible',
				baseUrl: 'https://api.z.ai/api/coding/paas/v4',
				capabilities: { chatCompletions: false, responses: true },
				defaultModel: 'glm-5.1',
				models: [{ value: 'glm-5.1', label: 'GLM-5.1' }],
				supportsImages: false,
				hasApiKey: true,
				modelDiscovery: 'none',
			},
		};
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog(endpoint)),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => 'zai_openai',
			getTemplateId: () => 'custom',
		});

		await dialog.load();

		expect(dialog.apiProviderId).toBe('zai');
		expect(dialog.label).toBe('Z.AI');
		expect(dialog.apiKey).toBe('');
		expect(dialog.supportsResponsesApi).toBe(true);
		expect(dialog.supportsChatCompletionsApi).toBe(false);
	});

	it('prefills OpenRouter template values for OpenAI-compatible creation', () => {
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => null,
			getTemplateId: () => 'openrouter',
		});

		dialog.beginCreate();

		expect(dialog.templateId).toBe('openrouter');
		expect(dialog.label).toBe('OpenRouter');
		expect(dialog.baseUrl).toBe('https://openrouter.ai/api/v1');
		expect(dialog.modelDiscovery).toBe('openrouter-models');
		expect(dialog.supportsResponsesApi).toBe(true);
		expect(dialog.supportsChatCompletionsApi).toBe(true);
		expect(dialog.apiKeyRequired).toBe(true);
	});

	it.each(['custom', 'ollama'] as const)('requires a fresh key when duplicating a keyed %s profile', async (templateId) => {
		const provider: ApiProviderCatalogEntry = {
			id: 'synthetic', revision: 1, label: 'Synthetic', templateId, createdAt: '', updatedAt: '',
			endpoints: [{
				id: 'synthetic_openai', protocol: 'openai-compatible', baseUrl: 'https://example.test/v1',
				defaultModel: 'model', models: [{ value: 'model', label: 'Model' }],
				supportsImages: false, hasApiKey: true,
			}],
		};
		let duplicate = true;
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog({ apiProvider: provider, endpoint: provider.endpoints[0]! }), 'direct'),
			getProtocol: () => 'openai-compatible', getEndpointId: () => 'synthetic_openai',
			getTemplateId: () => templateId, getDuplicate: () => duplicate,
		});
		await dialog.load();
		expect(dialog.apiProviderId).toBeNull();
		expect(dialog.payload().proxy).toEqual({ mode: 'direct' });
		expect(dialog.apiKey).toBe('');
		expect(dialog.apiKeyRequired).toBe(true);
		expect(dialog.canSave).toBe(false);
		expect(dialog.apiKeyPlaceholder).toBe('API key or token');
		expect(dialog.canFetchModels).toBe(false);
		expect(dialog.canTest).toBe(false);
		await dialog.save();
		expect(createApiProvider).not.toHaveBeenCalled();

		dialog.apiKey = 'synthetic-new-key';
		expect(dialog.canSave).toBe(true);
		vi.mocked(createApiProvider).mockResolvedValueOnce({
			...provider, id: 'synthetic_copy', assignment: { executorIds: ['local'], status: 'assigned' },
		});
		await dialog.save();
			expect(createApiProvider).toHaveBeenCalledWith(expect.objectContaining({
			apiProviderId: undefined, endpoint: expect.objectContaining({ apiKey: 'synthetic-new-key' }),
			executorIds: ['local'],
		}));

		duplicate = false;
		await dialog.load();
		expect(dialog.apiKeyRequired).toBe(false);
		expect(dialog.canSave).toBe(true);
		expect(dialog.canFetchModels).toBe(true);
		duplicate = true;
		await dialog.load();
		dialog.beginCreate();
		expect(dialog.apiKeyRequired).toBe(false);
		await dialog.load();
		dialog.dispose();
		expect(dialog.apiKeyRequired).toBe(false);

		provider.endpoints[0]!.hasApiKey = false;
		await dialog.load();
		expect(dialog.canSave).toBe(true);
		expect(dialog.canFetchModels).toBe(true);
		expect(dialog.payload().endpoint.apiKey).toBeUndefined();
	});

	it.each([
		['alibaba-cloud', 'Alibaba Cloud API key'],
		['fireworks', 'Fireworks.ai API key'],
		['gemini', 'Gemini API key'],
		['openrouter', 'OpenRouter API key'],
		['together', 'Together.ai API key'],
		['zai', 'Z.AI API key'],
	] as const)('preserves the %s key hint when duplicating a keyed profile', async (templateId, placeholder) => {
		const provider: ApiProviderCatalogEntry = {
			id: 'synthetic', revision: 1, label: 'Synthetic', templateId, createdAt: '', updatedAt: '',
			endpoints: [{
				id: 'synthetic_openai', protocol: 'openai-compatible', baseUrl: 'https://example.test/v1',
				defaultModel: 'model', models: [{ value: 'model', label: 'Model' }],
				supportsImages: false, hasApiKey: true,
			}],
		};
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog({ apiProvider: provider, endpoint: provider.endpoints[0]! }), 'direct'),
			getProtocol: () => 'openai-compatible', getEndpointId: () => 'synthetic_openai',
			getTemplateId: () => templateId, getDuplicate: () => true,
		});
		await dialog.load();
		expect(dialog.apiKeyPlaceholder).toBe(placeholder);
		expect(dialog.apiKeyRequired).toBe(true);
	});

	it('prefills Alibaba Cloud Singapore URLs for both protocols', () => {
		const anthropicDialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'anthropic-messages',
			getEndpointId: () => null,
			getTemplateId: () => 'alibaba-cloud',
		});
		const openAiDialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => null,
			getTemplateId: () => 'alibaba-cloud',
		});

		anthropicDialog.beginCreate();
		openAiDialog.beginCreate();

		expect(anthropicDialog.label).toBe('Alibaba Cloud');
		expect(anthropicDialog.baseUrl).toBe('https://dashscope-intl.aliyuncs.com/apps/anthropic');
		expect(anthropicDialog.defaultModel).toBe('qwen-plus');
		expect(anthropicDialog.apiKeyPlaceholder).toBe('Alibaba Cloud API key');
		expect(openAiDialog.baseUrl).toBe('https://dashscope-intl.aliyuncs.com/compatible-mode/v1');
		expect(openAiDialog.defaultModel).toBe('qwen-plus');
		expect(openAiDialog.modelDiscovery).toBe('openai-models');
		expect(openAiDialog.supportsResponsesApi).toBe(true);
		expect(openAiDialog.supportsChatCompletionsApi).toBe(true);
	});

	it('prefills Fireworks, Gemini, and Together provider templates', () => {
		const fireworksAnthropicDialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'anthropic-messages',
			getEndpointId: () => null,
			getTemplateId: () => 'fireworks',
		});
		const fireworksOpenAiDialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => null,
			getTemplateId: () => 'fireworks',
		});
		const geminiDialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => null,
			getTemplateId: () => 'gemini',
		});
		const togetherDialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => null,
			getTemplateId: () => 'together',
		});

		fireworksAnthropicDialog.beginCreate();
		fireworksOpenAiDialog.beginCreate();
		geminiDialog.beginCreate();
		togetherDialog.beginCreate();

		expect(fireworksAnthropicDialog.baseUrl).toBe('https://api.fireworks.ai/inference');
		expect(fireworksOpenAiDialog.baseUrl).toBe('https://api.fireworks.ai/inference/v1');
		expect(fireworksOpenAiDialog.defaultModel).toBe('accounts/fireworks/models/kimi-k2p5');
		expect(fireworksOpenAiDialog.apiKeyPlaceholder).toBe('Fireworks.ai API key');
		expect(fireworksOpenAiDialog.supportsResponsesApi).toBe(true);
		expect(fireworksOpenAiDialog.supportsChatCompletionsApi).toBe(true);
		expect(geminiDialog.label).toBe('Gemini');
		expect(geminiDialog.baseUrl).toBe('https://generativelanguage.googleapis.com/v1beta/openai');
		expect(geminiDialog.defaultModel).toBe('gemini-3-flash-preview');
		expect(geminiDialog.supportsImages).toBe(true);
		expect(geminiDialog.apiKeyPlaceholder).toBe('Gemini API key');
		expect(geminiDialog.supportsResponsesApi).toBe(false);
		expect(geminiDialog.supportsChatCompletionsApi).toBe(true);
		expect(togetherDialog.label).toBe('Together.ai');
		expect(togetherDialog.baseUrl).toBe('https://api.together.ai/v1');
		expect(togetherDialog.defaultModel).toBe('openai/gpt-oss-20b');
		expect(togetherDialog.apiKeyPlaceholder).toBe('Together.ai API key');
		expect(togetherDialog.supportsResponsesApi).toBe(false);
		expect(togetherDialog.supportsChatCompletionsApi).toBe(true);
	});

	it('prefills Ollama template with blank key support', () => {
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => null,
			getTemplateId: () => 'ollama',
		});

		dialog.beginCreate();

		expect(dialog.templateId).toBe('ollama');
		expect(dialog.label).toBe('Ollama');
		expect(dialog.apiKey).toBe('');
		expect(dialog.apiKeyRequired).toBe(false);
		expect(dialog.modelDiscovery).toBe('ollama-tags');
		expect(dialog.supportsResponsesApi).toBe(true);
		expect(dialog.supportsChatCompletionsApi).toBe(true);
	});

	it('requires a parsed model, valid default model, and at least one API capability before saving', () => {
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => null,
			getTemplateId: () => 'custom',
		});

		dialog.beginCreate();
		dialog.label = 'Acme';
		dialog.baseUrl = 'https://api.acme.test/v1';

		expect(dialog.supportsResponsesApi).toBe(false);
		expect(dialog.supportsChatCompletionsApi).toBe(true);
		expect(dialog.canSave).toBe(false);

		dialog.modelsText = 'acme-code|Acme Code';
		dialog.syncDefaultModelWithModels();

		expect(dialog.defaultModel).toBe('acme-code');
		expect(dialog.canSave).toBe(true);

		dialog.setSupportsChatCompletionsApi(false);
		expect(dialog.canSave).toBe(false);

		dialog.setSupportsResponsesApi(true);
		expect(dialog.canSave).toBe(true);

		dialog.defaultModel = 'missing-model';
		expect(dialog.canSave).toBe(false);
	});

	it('fetches OpenAI-compatible models and uses them as default model choices', async () => {
		vi.mocked(discoverApiProviderModels).mockResolvedValueOnce({
			success: true,
			models: [
				{ value: 'acme-fast', label: 'Acme Fast' },
				{ value: 'acme-code', label: 'Acme Code' },
			],
		});
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => null,
			getTemplateId: () => 'custom',
		});

		dialog.beginCreate();
		dialog.baseUrl = 'https://api.acme.test/v1';

		await dialog.fetchModels();

		expect(discoverApiProviderModels).toHaveBeenCalledWith({
			proxy: { mode: 'inherit' },
			protocol: 'openai-compatible',
			baseUrl: 'https://api.acme.test/v1',
			apiKey: undefined,
			apiProviderId: null,
			endpointId: null,
			revision: undefined,
			modelDiscovery: 'openai-models',
		}, 'local');
		expect(dialog.modelsText).toBe('acme-code|Acme Code\nacme-fast|Acme Fast');
		expect(dialog.defaultModel).toBe('acme-code');
		expect(dialog.modelOptions.map((model) => model.value)).toEqual(['acme-code', 'acme-fast']);
	});

	it('uses Anthropic model discovery for custom Anthropic-compatible providers', async () => {
		vi.mocked(discoverApiProviderModels).mockResolvedValueOnce({
			success: true,
			models: [{ value: 'claude-sonnet-4-20250514', label: 'Claude Sonnet 4' }],
		});
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'anthropic-messages',
			getEndpointId: () => null,
			getTemplateId: () => 'custom',
		});

		dialog.beginCreate();
		dialog.baseUrl = 'https://api.anthropic.com';

		await dialog.fetchModels();

		expect(discoverApiProviderModels).toHaveBeenCalledWith({
			proxy: { mode: 'inherit' },
			protocol: 'anthropic-messages',
			baseUrl: 'https://api.anthropic.com',
			apiKey: undefined,
			apiProviderId: null,
			endpointId: null,
			revision: undefined,
			modelDiscovery: 'anthropic-models',
		}, 'local');
		expect(dialog.modelDiscovery).toBe('anthropic-models');
		expect(dialog.defaultModel).toBe('claude-sonnet-4-20250514');
	});

	it('keeps Anthropic payload free of OpenAI capabilities when fetching Anthropic models', async () => {
		vi.mocked(discoverApiProviderModels).mockResolvedValueOnce({
			success: true,
			models: [{ value: 'acme-sonnet', label: 'Acme Sonnet' }],
		});
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog()),
			getProtocol: () => 'anthropic-messages',
			getEndpointId: () => null,
			getTemplateId: () => 'custom',
		});

		dialog.beginCreate();
		dialog.baseUrl = 'https://api.acme.test';

		await dialog.fetchModels();

		expect(discoverApiProviderModels).toHaveBeenCalledWith({
			proxy: { mode: 'inherit' },
			protocol: 'anthropic-messages',
			baseUrl: 'https://api.acme.test',
			apiKey: undefined,
			apiProviderId: null,
			endpointId: null,
			revision: undefined,
			modelDiscovery: 'anthropic-models',
		}, 'local');
		expect(dialog.payload().endpoint.capabilities).toBeUndefined();
		expect(dialog.defaultModel).toBe('acme-sonnet');
	});

	it('allows model fetching on edit when the stored key is redacted from the dialog', async () => {
		vi.mocked(discoverApiProviderModels).mockResolvedValueOnce({
			success: true,
			models: [{ value: 'glm-5.1', label: 'GLM-5.1' }],
		});
		const endpoint: NonNullable<ReturnType<ModelCatalogStore['findEndpoint']>> = {
			apiProvider: {
				id: 'zai',
				revision: 1, createdAt: '', updatedAt: '', endpoints: [],
				label: 'Z.AI',
				templateId: 'zai',
			},
			endpoint: {
				id: 'zai_openai',
				protocol: 'openai-compatible',
				baseUrl: 'https://api.z.ai/api/coding/paas/v4',
				capabilities: { chatCompletions: false, responses: true },
				defaultModel: 'glm-5.1',
				models: [{ value: 'glm-5.1', label: 'GLM-5.1' }],
				supportsImages: false,
				hasApiKey: true,
				modelDiscovery: 'none',
			},
		};
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(makeModelCatalog(endpoint)),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => 'zai_openai',
			getTemplateId: () => 'custom',
		});

		await dialog.load();

		expect(dialog.apiKey).toBe('');
		expect(dialog.canFetchModels).toBe(true);

		await dialog.fetchModels();

		expect(discoverApiProviderModels).toHaveBeenCalledWith({
			proxy: { mode: 'inherit' },
			protocol: 'openai-compatible',
			baseUrl: 'https://api.z.ai/api/coding/paas/v4',
			apiKey: undefined,
			apiProviderId: 'zai',
			endpointId: 'zai_openai',
			revision: 1,
			modelDiscovery: 'openai-models',
		}, 'local');
	});

	it.each(['fetchModels', 'test'] as const)('runs %s on the selected executor and discards a response after switching executors', async (operation) => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const remote = { ...makeModelCatalog(), executorId, findEndpoint: () => null };
		let catalog = remote;
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(remote),
			get modelCatalog() { return catalog; },
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => null,
		});
		await dialog.load();
		dialog.label = 'Synthetic endpoint';
		dialog.baseUrl = 'http://localhost:11434/v1';
		dialog.modelsText = 'synthetic-model';
		dialog.defaultModel = 'synthetic-model';
		const api = operation === 'fetchModels' ? discoverApiProviderModels : testApiProvider;
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof api>>>();
		vi.mocked(api).mockReturnValueOnce(pending.promise);
		const request = dialog[operation]();
		expect(api).toHaveBeenLastCalledWith(expect.any(Object), executorId);

		catalog = { ...remote, executorId: 'local' };
		await dialog.load();
		dialog.modelsText = 'current-model';
		pending.resolve({ success: true, models: [{ value: 'stale-model', label: 'Stale Model' }] });
		await request;
		expect(dialog.modelsText).toBe('current-model');
		expect(dialog.testMessage).toBeNull();
		expect(dialog.error).toBeNull();
		expect(dialog.isTesting).toBe(false);
		expect(dialog.isFetchingModels).toBe(false);
	});

	it.each(['fetchModels', 'test'] as const)('preserves the editor draft and fences %s across a host round trip', async (operation) => {
		const remote = { ...makeModelCatalog(), executorId: '22222222-2222-4222-8222-222222222222' };
		let catalog = remote;
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(remote), get modelCatalog() { return catalog; },
			getProtocol: () => 'openai-compatible', getEndpointId: () => null,
		});
		await dialog.load();
		dialog.label = 'Synthetic draft';
		dialog.apiKey = 'synthetic-key';
		dialog.baseUrl = 'http://localhost:11434/v1';
		dialog.modelsText = 'synthetic-model';
		dialog.defaultModel = 'synthetic-model';
		const draft = dialog.payload();
		const api = operation === 'fetchModels' ? discoverApiProviderModels : testApiProvider;
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof api>>>();
		vi.mocked(api).mockReturnValueOnce(pending.promise);
		const request = dialog[operation]();
		dialog.clearProbeResults();
		catalog = { ...remote, executorId: 'local' };
		expect(dialog.payload()).toEqual(draft);
		expect(dialog.isTesting).toBe(false);
		expect(dialog.isFetchingModels).toBe(false);
		dialog.clearProbeResults();
		catalog = remote;
		pending.resolve({ success: true, models: [{ value: 'stale', label: 'Stale' }] });
		await request;
		expect(dialog.payload()).toEqual(draft);
		expect(dialog.testMessage).toBeNull();
	});

	it('does not refresh a replaced catalog or close a replacement dialog after saving', async () => {
		const remote = { ...makeModelCatalog(), executorId: '22222222-2222-4222-8222-222222222222', findEndpoint: () => null };
		const local = { ...remote, executorId: 'local', forceRefresh: vi.fn(async () => {}) };
		let catalog = remote;
		const onSaved = vi.fn();
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(remote),
			get modelCatalog() { return catalog; },
			getProtocol: () => 'openai-compatible', getEndpointId: () => null, onSaved,
		});
		await dialog.load();
		dialog.label = 'Synthetic endpoint';
		dialog.baseUrl = 'http://localhost:11434/v1';
		dialog.modelsText = 'synthetic-model';
		dialog.defaultModel = 'synthetic-model';
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof createApiProvider>>>();
		vi.mocked(createApiProvider).mockReturnValueOnce(pending.promise);
		const request = dialog.save();
		catalog = local;
		await dialog.load();
		pending.resolve({ id: 'synthetic', revision: 1, assignment: { executorIds: [remote.executorId], status: 'assigned' }, label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [] });
		await request;
		expect(remote.forceRefresh).not.toHaveBeenCalled();
		expect(local.forceRefresh).not.toHaveBeenCalled();
		expect(onSaved).not.toHaveBeenCalled();
	});

	it.each(['assigned', 'not-assigned'] as const)('settles a %s save when the probe catalog is replaced', async (status) => {
		const original = makeModelCatalog();
		let catalog = original;
		const ports = dialogPorts(original);
		ports.providers.executorIdsFor = () => [];
		const onSaved = vi.fn();
		const dialog = new ApiProviderEndpointDialogState({
			...ports, get modelCatalog() { return catalog; },
			getProtocol: () => 'openai-compatible', getEndpointId: () => null, onSaved,
		});
		await dialog.load();
		dialog.label = 'Synthetic endpoint';
		dialog.baseUrl = 'http://localhost:1234/v1';
		dialog.modelsText = 'synthetic-model';
		dialog.defaultModel = 'synthetic-model';
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof createApiProvider>>>();
		vi.mocked(createApiProvider).mockReturnValueOnce(pending.promise);
		const request = dialog.save();
		catalog = makeModelCatalog();
		pending.resolve({ id: 'synthetic', revision: 1, label: 'Synthetic endpoint', createdAt: '', updatedAt: '', endpoints: [],
			assignment: { executorIds: ['local'], status, error: status === 'not-assigned' ? 'Assignment incomplete' : undefined },
		});
		await request;
		expect(dialog.isSaving).toBe(false);
		expect(dialog.apiProviderId).toBe('synthetic');
		expect(dialog.revision).toBe(1);
		expect(original.forceRefresh).not.toHaveBeenCalled();
		expect(catalog.forceRefresh).not.toHaveBeenCalled();
		if (status === 'assigned') {
			expect(onSaved).toHaveBeenCalledOnce();
		} else {
			expect(onSaved).not.toHaveBeenCalled();
			expect(dialog.error).toBe('Assignment incomplete');
			expect(dialog.canSave).toBe(true);
			vi.mocked(updateApiProvider).mockResolvedValueOnce({ id: 'synthetic', revision: 1,
				label: 'Synthetic endpoint', createdAt: '', updatedAt: '', endpoints: [],
				assignment: { executorIds: ['local'], status: 'assigned' },
			});
			await dialog.save();
			expect(updateApiProvider).toHaveBeenCalledWith('synthetic', { revision: 1, executorIds: ['local'] });
			expect(createApiProvider).toHaveBeenCalledOnce();
		}
	});

	it.each(['create', 'update'] as const)('invalidates every executor catalog after a remote %s', async (operation) => {
		const provider: ApiProviderCatalogEntry = {
			id: 'synthetic', revision: 1, label: 'Synthetic endpoint', templateId: 'custom', createdAt: '', updatedAt: '',
			endpoints: [{
				id: 'synthetic_openai', protocol: 'openai-compatible', baseUrl: 'http://localhost:11434/v1',
				defaultModel: 'synthetic-model', models: [{ value: 'synthetic-model', label: 'Synthetic Model' }],
				supportsImages: false, hasApiKey: false, modelDiscovery: 'openai-models',
			}],
		};
		const root = new ModelCatalogStore();
		const remote = root.forExecutor('22222222-2222-4222-8222-222222222222');
		const other = root.forExecutor('33333333-3333-4333-8333-333333333333');
		for (const catalog of [root, remote, other]) {
			catalog.apiProviderCatalog = [provider];
			catalog.lastValidatedAt = Date.now();
			expect(catalog.isValidated).toBe(true);
		}
		const refresh = vi.spyOn(remote, 'forceRefresh').mockImplementation(async () => {
			for (const catalog of [root, remote, other]) expect(catalog.isValidated).toBe(false);
			remote.lastValidatedAt = Date.now();
		});
		vi.mocked(createApiProvider).mockResolvedValueOnce({ ...provider, assignment: { executorIds: [remote.executorId], status: 'assigned' } });
		vi.mocked(updateApiProvider).mockResolvedValueOnce(provider);
		vi.mocked(deleteApiProvider).mockResolvedValueOnce({ success: true });
		{
			const dialog = new ApiProviderEndpointDialogState({
				providers: { findEndpoint: dialogPorts(remote).providers.findEndpoint, isAssigned: () => true,
					executorIdsFor: () => [remote.executorId],
					invalidate: () => root.invalidateAll(), refresh: async () => {} },
				isExecutorReady: () => true,
				modelCatalog: remote, getProtocol: () => 'openai-compatible',
				getEndpointId: () => operation === 'update' ? 'synthetic_openai' : null,
			});
			await dialog.load();
			dialog.label = 'Synthetic endpoint';
			dialog.baseUrl = 'http://localhost:11434/v1';
			dialog.modelsText = 'synthetic-model';
			dialog.defaultModel = 'synthetic-model';
			await dialog.save();
			expect(dialog.error).toBeNull();
		}
		expect(refresh).toHaveBeenCalledOnce();
		expect(root.isValidated).toBe(false);
		expect(other.isValidated).toBe(false);
		expect(remote.isValidated).toBe(true);
	});

	it('calls forceRefresh after saving a new provider to refresh agentModels', async () => {
		vi.mocked(createApiProvider).mockResolvedValueOnce({ id: 'synthetic', revision: 1,
			assignment: { executorIds: ['local'], status: 'assigned' }, label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [] });
		const catalog = makeModelCatalog();
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(catalog),
			getProtocol: () => 'openai-compatible',
			getEndpointId: () => null,
			getTemplateId: () => 'custom',
			onSaved: vi.fn(),
		});

		dialog.beginCreate();
		dialog.label = 'Test Provider';
		dialog.baseUrl = 'https://api.example.com';
		dialog.apiKey = 'sk-test';
		dialog.modelsText = 'gpt-4|GPT-4';
		dialog.defaultModel = 'gpt-4';

		await dialog.save();

		expect(catalog.forceRefresh).toHaveBeenCalledOnce();
	});

	it.each(['not-assigned', 'unknown'] as const)('retains the saved identity after a %s create outcome without duplicating it', async (status) => {
		const catalog = makeModelCatalog();
		const onSaved = vi.fn();
		const ports = dialogPorts(catalog);
		ports.providers.executorIdsFor = () => [];
		const dialog = new ApiProviderEndpointDialogState({ ...ports,
			getProtocol: () => 'openai-compatible', getEndpointId: () => null, onSaved });
		await dialog.load();
		dialog.label = 'Synthetic'; dialog.baseUrl = 'http://localhost:1234/v1';
		dialog.modelsText = 'synthetic-model'; dialog.defaultModel = 'synthetic-model';
		vi.mocked(createApiProvider).mockResolvedValueOnce({ id: 'synthetic', revision: 1,
			assignment: { executorIds: ['local'], status, error: 'Assignment incomplete' }, label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [] });
		await dialog.save();
		expect(dialog.apiProviderId).toBe('synthetic');
		expect(dialog.error).toBe('Assignment incomplete');
		expect(onSaved).not.toHaveBeenCalled();
		expect(catalog.forceRefresh).not.toHaveBeenCalled();
		vi.mocked(updateApiProvider).mockResolvedValueOnce({ id: 'synthetic', revision: 2, label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [] });
		await dialog.save();
		expect(createApiProvider).toHaveBeenCalledTimes(1);
		if (status === 'unknown') {
			expect(updateApiProvider).not.toHaveBeenCalled();
			expect(dialog.canSave).toBe(false);
		} else {
			expect(updateApiProvider).toHaveBeenCalledWith('synthetic', { revision: 1, executorIds: ['local'] });
		}
	});

	it('allows saving an offline configuration without testing or fetching models', async () => {
		const catalog = makeModelCatalog();
		const dialog = new ApiProviderEndpointDialogState({ ...dialogPorts(catalog), isExecutorReady: () => false,
			getProtocol: () => 'openai-compatible', getEndpointId: () => null });
		await dialog.load();
		dialog.label = 'Synthetic'; dialog.baseUrl = 'http://localhost:1234/v1';
		dialog.modelsText = 'synthetic-model'; dialog.defaultModel = 'synthetic-model';
		expect(dialog.canSave).toBe(true); expect(dialog.canFetchModels).toBe(false); expect(dialog.canTest).toBe(false);
		await dialog.fetchModels(); await dialog.test();
		expect(testApiProvider).not.toHaveBeenCalled(); expect(discoverApiProviderModels).not.toHaveBeenCalled();
		vi.mocked(createApiProvider).mockResolvedValueOnce({ id: 'synthetic', revision: 1,
			assignment: { executorIds: ['local'], status: 'assigned' }, label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [] });
		await dialog.save();
		expect(dialog.error).toBeNull(); expect(catalog.forceRefresh).not.toHaveBeenCalled();
	});

	it('does not replace newer model edits with an in-flight discovery result', async () => {
		const dialog = new ApiProviderEndpointDialogState({ ...dialogPorts(), getProtocol: () => 'openai-compatible', getEndpointId: () => null });
		await dialog.load();
		dialog.baseUrl = 'http://localhost:1234/v1';
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof discoverApiProviderModels>>>();
		vi.mocked(discoverApiProviderModels).mockReturnValueOnce(pending.promise);
		const request = dialog.fetchModels();
		dialog.modelsText = 'newer-edit';
		pending.resolve({ success: true, models: [{ value: 'stale', label: 'Stale' }] });
		await request;
		expect(dialog.modelsText).toBe('newer-edit'); expect(dialog.testMessage).toBeNull();
	});

	it('probes an unassigned executor with only the entered key and preserves references for Save', async () => {
		const provider: ApiProviderCatalogEntry = {
			id: 'synthetic', revision: 4, label: 'Synthetic', createdAt: '', updatedAt: '',
			endpoints: [{ id: 'synthetic_openai', protocol: 'openai-compatible', baseUrl: 'http://localhost:1234/v1',
				defaultModel: 'model', models: [{ value: 'model', label: 'Model' }], supportsImages: false, hasApiKey: true }],
		};
		const ports = dialogPorts(makeModelCatalog({ apiProvider: provider, endpoint: provider.endpoints[0]! }));
		const dialog = new ApiProviderEndpointDialogState({
			...ports,
			providers: { ...ports.providers, isAssigned: () => false, executorIdsFor: () => ['remote'] },
			getProtocol: () => 'openai-compatible', getEndpointId: () => 'synthetic_openai',
		});
		await dialog.load();
		expect(dialog.canProbe).toBe(false);
		dialog.apiKey = 'synthetic-new-key';
		dialog.applyProxy({ mode: 'direct' });
		vi.mocked(testApiProvider).mockResolvedValueOnce({ success: true });
		vi.mocked(discoverApiProviderModels).mockResolvedValueOnce({ success: true, models: provider.endpoints[0]!.models });
		await dialog.test();
		await dialog.fetchModels();
		for (const [input, executorId] of [
			vi.mocked(testApiProvider).mock.calls[0]!,
			vi.mocked(discoverApiProviderModels).mock.calls[0]!,
		]) {
			expect(executorId).toBe('local');
			expect(input.proxy).toEqual({ mode: 'direct' });
			expect(input).not.toHaveProperty('apiProviderId');
			expect(input).not.toHaveProperty('endpointId');
			expect(input).not.toHaveProperty('revision');
			expect(input).not.toHaveProperty('endpoint.id');
			expect('endpoint' in input ? input.endpoint.apiKey : input.apiKey).toBe(dialog.apiKey);
		}
		expect(dialog.payload()).toMatchObject({
			apiProviderId: provider.id, revision: 4, endpointId: 'synthetic_openai',
			endpoint: { id: 'synthetic_openai', apiKey: dialog.apiKey },
		});
	});

	it('omits unchanged access on combined edits and only checks the revision on an unchanged save', async () => {
		const provider: ApiProviderCatalogEntry = {
			id: 'synthetic', revision: 4, label: 'Synthetic', createdAt: '', updatedAt: '',
			endpoints: [{ id: 'synthetic_openai', protocol: 'openai-compatible', baseUrl: 'http://localhost:1234/v1',
				defaultModel: 'model', models: [{ value: 'model', label: 'Model' }], supportsImages: false, hasApiKey: true }],
		};
		const ports = dialogPorts(makeModelCatalog({ apiProvider: provider, endpoint: provider.endpoints[0]! }));
		const dialog = new ApiProviderEndpointDialogState({ ...ports, getProtocol: () => 'openai-compatible',
			getEndpointId: () => 'synthetic_openai' });
		await dialog.load();
		dialog.baseUrl = 'https://updated.example/v1';
		dialog.applyProxy({ mode: 'custom', httpProxy: 'http://proxy', noProxy: '' });
		dialog.setExecutorSelected('local', false);
		dialog.setExecutorSelected('local', true);
		vi.mocked(updateApiProvider).mockResolvedValue({ ...provider, revision: 5 });
		await dialog.save();
		const patch = vi.mocked(updateApiProvider).mock.calls[0]![1];
		expect(patch).toMatchObject({ revision: 4, proxy: dialog.proxy, endpoint: { baseUrl: dialog.baseUrl } });
		expect(patch).not.toHaveProperty('executorIds');

		dialog.applyProxy({ mode: 'custom', noProxy: '', httpProxy: 'http://proxy' });
		await dialog.save();
		expect(vi.mocked(updateApiProvider).mock.calls[1]).toStrictEqual([provider.id, { revision: 5 }]);
	});

	it.each(['proxy', 'profile'] as const)('retains a saved %s revision after partial edits and retries only executor access', async (edit) => {
		const provider: ApiProviderCatalogEntry = {
			id: 'synthetic', revision: 4, label: 'Synthetic', createdAt: '', updatedAt: '',
			endpoints: [{ id: 'synthetic_openai', protocol: 'openai-compatible', baseUrl: 'http://localhost:1234/v1',
				defaultModel: 'model', models: [{ value: 'model', label: 'Model' }], supportsImages: false, hasApiKey: true }],
		};
		const ports = dialogPorts(makeModelCatalog({ apiProvider: provider, endpoint: provider.endpoints[0]! }));
		const onSaved = vi.fn();
		const dialog = new ApiProviderEndpointDialogState({ ...ports, getProtocol: () => 'openai-compatible',
			getEndpointId: () => 'synthetic_openai', onSaved });
		await dialog.load();
		if (edit === 'profile') dialog.label = 'Changed label';
		dialog.applyProxy({ mode: 'direct' });
		dialog.setExecutorSelected('local', false);
		expect(dialog.canProbe).toBe(true);
		vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 5,
			assignment: { executorIds: [], status: 'not-assigned', error: 'Access write failed' } });
		await dialog.save();
		const patch = vi.mocked(updateApiProvider).mock.calls[0]![1];
		const changes = { revision: 4, proxy: { mode: 'direct' }, executorIds: [] };
		if (edit === 'proxy') expect(patch).toStrictEqual(changes);
		else expect(patch).toMatchObject({ ...changes, label: 'Changed label' });
		expect(dialog.revision).toBe(5);
		expect(dialog.error).toBe('Access write failed');
		expect(onSaved).not.toHaveBeenCalled();
		vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 5,
			assignment: { executorIds: [], status: 'assigned' } });
		await dialog.save();
		expect(vi.mocked(updateApiProvider).mock.calls[1]).toStrictEqual([provider.id, { revision: 5, executorIds: [] }]);
		expect(onSaved).toHaveBeenCalledOnce();
	});

	it('preserves unsaved selections on refresh and rejects overwriting changed persisted access', async () => {
		const provider: ApiProviderCatalogEntry = {
			id: 'synthetic', revision: 1, label: 'Synthetic', createdAt: '', updatedAt: '',
			endpoints: [{ id: 'synthetic_openai', protocol: 'openai-compatible', baseUrl: 'http://localhost:1234/v1',
				defaultModel: 'model', models: [{ value: 'model', label: 'Model' }], supportsImages: false, hasApiKey: true }],
		};
		let persisted = ['local'];
		const ports = dialogPorts(makeModelCatalog({ apiProvider: provider, endpoint: provider.endpoints[0]! }));
		ports.providers.executorIdsFor = () => [...persisted];
		const dialog = new ApiProviderEndpointDialogState({ ...ports, getProtocol: () => 'openai-compatible', getEndpointId: () => 'synthetic_openai' });
		await dialog.load();
		dialog.setExecutorSelected('local', false);
		persisted = ['22222222-2222-4222-8222-222222222222'];
		expect(dialog.executorIds).toEqual([]);
		await dialog.save();
		expect(updateApiProvider).not.toHaveBeenCalled();
		expect(dialog.error).toContain('Executor access changed');
	});

	it('does not retry an unconfirmed create and duplicate a possibly saved profile', async () => {
		const dialog = new ApiProviderEndpointDialogState({ ...dialogPorts(), getProtocol: () => 'openai-compatible', getEndpointId: () => null });
		await dialog.load();
		dialog.label = 'Synthetic'; dialog.baseUrl = 'http://localhost:1234/v1';
		dialog.modelsText = 'model'; dialog.defaultModel = 'model';
		vi.mocked(createApiProvider).mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await dialog.save();
		expect(dialog.canSave).toBe(false);
		expect(dialog.error).toContain('Save could not be confirmed');
		await dialog.save();
		expect(createApiProvider).toHaveBeenCalledOnce();
	});

});

it.each(['test', 'fetchModels'] as const)('invalidates pending %s when applying a draft proxy', async operation => {
	const dialog = new ApiProviderEndpointDialogState({
		...dialogPorts(), getProtocol: () => 'openai-compatible', getEndpointId: () => null,
	});
	await dialog.load();
	dialog.label = 'Synthetic';
	dialog.baseUrl = 'http://localhost:11434/v1';
	dialog.modelsText = dialog.defaultModel = 'synthetic';
	const api = operation === 'test' ? testApiProvider : discoverApiProviderModels;
	const pending = Promise.withResolvers<Awaited<ReturnType<typeof api>>>();
	vi.mocked(api).mockReturnValueOnce(pending.promise);
	const request = dialog[operation]();
	expect(api).toHaveBeenLastCalledWith(expect.objectContaining({ proxy: { mode: 'inherit' } }), 'local');
	dialog.applyProxy({ mode: 'direct' });
	pending.resolve({ success: true, models: [{ value: 'old', label: 'Old' }] });
	await request;
	expect(dialog.payload().proxy).toEqual({ mode: 'direct' });
	expect(dialog.modelsText).toBe('synthetic');
	expect(dialog.testMessage).toBeNull();
	await dialog.load();
	expect(dialog.payload().proxy).toEqual({ mode: 'inherit' });
});
