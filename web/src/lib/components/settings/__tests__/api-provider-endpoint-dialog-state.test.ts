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
import { ApiError } from '$lib/api/client.js';
import { ApiProvidersStore } from '$lib/api-providers/api-providers-store.svelte.js';
import type {
	ApiProviderCatalogEntry,
	ApiProviderEndpointCatalogEntry,
	ProviderEditorSnapshot,
} from '$shared/api-providers';
import type { ApiProviderTemplateId } from '$shared/api-provider-templates';
import { ApiKeyProviderDraft, detectApiKeyProvider } from '../api-key-provider';

vi.mock('$lib/api/api-providers.js', () => ({
	createApiProvider: vi.fn(),
	deleteApiProvider: vi.fn(),
	discoverApiProviderModels: vi.fn(),
	testApiProvider: vi.fn(),
	updateApiProvider: vi.fn(),
	getApiProviderManagement: vi.fn(),
}));

function makeModelCatalog(endpoint: ReturnType<ModelCatalogStore['findEndpoint']> = null) {
	return {
		executorId: 'local',
		findEndpoint: vi.fn(() => endpoint),
		forceRefresh: vi.fn().mockResolvedValue(undefined),
		invalidateAll: vi.fn(),
	};
}

const saveTracking = {
	snapshot: null as ProviderEditorSnapshot | null,
	changesPaused: false,
	settle: async () => {},
	trackSave: <T>(save: () => Promise<T>) => save(),
	reportUnknownOutcome: () => {},
};

function dialogPorts(catalog: Pick<ModelCatalogStore, 'executorId' | 'findEndpoint' | 'forceRefresh' | 'invalidateAll'> = makeModelCatalog(), mode: 'inherit' | 'direct' = 'inherit') {
	return {
		modelCatalog: catalog,
		providers: {
			findEndpoint: (id: string) => {
				const found = catalog.findEndpoint(id);
				return found && { ...found, apiProvider: { ...found.apiProvider, proxy: { mode } } };
			},
			isAssigned: (): boolean => true,
			executorIdsFor: () => [catalog.executorId],
			invalidate: () => catalog.invalidateAll(),
			refresh: async () => {},
			...saveTracking,
		},
		isExecutorReady: () => true,
	} satisfies Pick<ConstructorParameters<typeof ApiProviderEndpointDialogState>[0], 'modelCatalog' | 'providers' | 'isExecutorReady'>;
}

function savedProfileDialog() {
	const provider: ApiProviderCatalogEntry = {
		id: 'synthetic', revision: 4, label: 'Synthetic', createdAt: '', updatedAt: '',
		endpoints: [{
			id: 'synthetic_openai', protocol: 'openai-compatible', baseUrl: 'http://localhost:1234/v1',
			defaultModel: 'model', models: [{ value: 'model', label: 'Model' }],
			supportsImages: false, hasApiKey: true, configuredHeaderNames: ['X-Synthetic-Tenant'],
		}],
	};
	const endpoint = provider.endpoints[0]!;
	const ports = dialogPorts(makeModelCatalog({ apiProvider: provider, endpoint }));
	const onSaved = vi.fn();
	const dialog = new ApiProviderEndpointDialogState({
		...ports,
		getProtocol: () => endpoint.protocol,
		getEndpointId: () => endpoint.id,
		onSaved,
	});
	return { dialog, provider, providers: ports.providers, onSaved };
}

function syntheticEndpoint(
	id: string,
	overrides: Partial<ApiProviderEndpointCatalogEntry> = {},
): ApiProviderEndpointCatalogEntry {
	return {
		id, protocol: 'openai-compatible', baseUrl: 'https://example.test/v1',
		defaultModel: 'model', models: [{ value: 'model', label: 'Model' }],
		supportsImages: false, hasApiKey: false, configuredHeaderNames: [], ...overrides,
	};
}

function multiEndpointDialog() {
	const provider: ApiProviderCatalogEntry = {
		id: 'synthetic', revision: 4, label: 'Synthetic', templateId: 'custom', createdAt: '', updatedAt: '',
		endpoints: [
			syntheticEndpoint('synthetic_first', { hasApiKey: true, configuredHeaderNames: ['X-First'] }),
			syntheticEndpoint('synthetic_second', { baseUrl: 'https://second.example.test/v1', configuredHeaderNames: ['X-Second'] }),
		],
	};
	const endpoint = provider.endpoints[1]!;
	const onSaved = vi.fn();
	const dialog = new ApiProviderEndpointDialogState({
		...dialogPorts(makeModelCatalog({ apiProvider: provider, endpoint })),
		getProtocol: () => endpoint.protocol,
		getEndpointId: () => endpoint.id,
		onSaved,
	});
	return { dialog, provider, onSaved };
}

function templatedProfileDialog(templateId: ApiProviderTemplateId, hasApiKey: boolean) {
	const provider: ApiProviderCatalogEntry = {
		id: 'synthetic', revision: 4, label: 'Synthetic', templateId, createdAt: '', updatedAt: '',
		endpoints: [syntheticEndpoint('synthetic_openai', { hasApiKey })],
	};
	const dialog = new ApiProviderEndpointDialogState({
		...dialogPorts(makeModelCatalog({ apiProvider: provider, endpoint: provider.endpoints[0]! })),
		getProtocol: () => 'openai-compatible',
		getEndpointId: () => 'synthetic_openai',
	});
	return { dialog, provider };
}

describe('ApiProviderEndpointDialogState', () => {
	it('prefills a key draft without probing or saving and clears credentials on dispose', async () => {
		const apiKey = 'sk-or-v1-synthetic_key';
		const template = detectApiKeyProvider(apiKey)!;
		const draft = new ApiKeyProviderDraft(template, apiKey);
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(),
			getProtocol: () => template.protocol,
			getEndpointId: () => null,
			getInitialKeyDraft: () => draft,
		});
		await dialog.load();
		expect(dialog.payload()).toMatchObject({
			label: 'OpenRouter',
			endpoint: { baseUrl: template.baseUrl, apiKey: { action: 'replace', value: apiKey } },
		});
		expect(dialog.executorIds).toEqual(['local']);
		expect(createApiProvider).not.toHaveBeenCalled();
		expect(discoverApiProviderModels).not.toHaveBeenCalled();
		expect(testApiProvider).not.toHaveBeenCalled();
		dialog.dispose();
		expect(dialog.apiKey).toBe('');
	});

	it('takes the quick setup key once so reloading the editor cannot reapply it', async () => {
		const apiKey = 'sk-or-v1-synthetic_key';
		const draft = new ApiKeyProviderDraft(detectApiKeyProvider(apiKey)!, apiKey);
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(),
			getProtocol: () => draft.template.protocol,
			getEndpointId: () => null,
			getInitialKeyDraft: () => draft,
		});
		await dialog.load();
		expect(dialog.apiKey).toBe(apiKey);
		expect(draft.takeApiKey()).toBe('');
		await dialog.load();
		expect(dialog.apiKey).toBe('');
		expect(dialog.label).toBe('OpenRouter');
		expect(dialog.apiKeyEntryRequired).toBe(true);
	});

	it.each(['not-assigned', 'unknown'] as const)('leaves no quick setup key after a %s assignment outcome', async (status) => {
		const apiKey = 'sk-or-v1-synthetic_key';
		const replacementKey = 'sk-or-v1-synthetic_replacement';
		const draft = new ApiKeyProviderDraft(detectApiKeyProvider(apiKey)!, apiKey);
		const onSaved = vi.fn();
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(),
			getProtocol: () => draft.template.protocol,
			getEndpointId: () => null,
			getInitialKeyDraft: () => draft,
			onSaved,
		});
		await dialog.load();
		dialog.apiKey = replacementKey;
		dialog.modelsText = 'synthetic-model';
		dialog.defaultModel = 'synthetic-model';
		vi.mocked(createApiProvider).mockResolvedValueOnce({ id: 'synthetic', revision: 1,
			assignment: { executorIds: ['local'], status, error: 'Assignment incomplete' },
			label: 'OpenRouter', createdAt: '', updatedAt: '', endpoints: [syntheticEndpoint('synthetic_openai')] });
		await dialog.save();
		expect(vi.mocked(createApiProvider).mock.calls[0]?.[0].endpoint.apiKey)
			.toEqual({ action: 'replace', value: replacementKey });
		expect(onSaved).not.toHaveBeenCalled();
		expect(dialog.error).toBe('Assignment incomplete');
		expect(dialog.apiProviderId).toBe('synthetic');
		expect(dialog.apiKey).toBe('');
		expect(draft.takeApiKey()).toBe('');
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
				configuredHeaderNames: [],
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
				supportsImages: false, hasApiKey: true, configuredHeaderNames: [],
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
			apiProviderId: undefined, endpoint: expect.objectContaining({ apiKey: { action: 'replace', value: 'synthetic-new-key' } }),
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
				supportsImages: false, hasApiKey: true, configuredHeaderNames: [],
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
				configuredHeaderNames: [],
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
		pending.resolve({ id: 'synthetic', revision: 1, assignment: { executorIds: [remote.executorId], status: 'assigned' }, label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [syntheticEndpoint('synthetic_openai')] });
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
		pending.resolve({ id: 'synthetic', revision: 1, label: 'Synthetic endpoint', createdAt: '', updatedAt: '', endpoints: [syntheticEndpoint('synthetic_openai')],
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
				label: 'Synthetic endpoint', createdAt: '', updatedAt: '', endpoints: [syntheticEndpoint('synthetic_openai')],
				assignment: { executorIds: ['local'], status: 'assigned' },
			});
			await dialog.save();
			expect(updateApiProvider).toHaveBeenCalledWith('synthetic', { revision: 1, executorIds: ['local'], expectedExecutorIds: [] });
			expect(createApiProvider).toHaveBeenCalledOnce();
		}
	});

	it.each(['create', 'update'] as const)('invalidates every executor catalog after a remote %s', async (operation) => {
		const provider: ApiProviderCatalogEntry = {
			id: 'synthetic', revision: 1, label: 'Synthetic endpoint', templateId: 'custom', createdAt: '', updatedAt: '',
			endpoints: [{
				id: 'synthetic_openai', protocol: 'openai-compatible', baseUrl: 'http://localhost:11434/v1',
				defaultModel: 'synthetic-model', models: [{ value: 'synthetic-model', label: 'Synthetic Model' }],
				supportsImages: false, hasApiKey: false, configuredHeaderNames: [], modelDiscovery: 'openai-models',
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
		vi.mocked(deleteApiProvider).mockResolvedValueOnce();
		{
			const dialog = new ApiProviderEndpointDialogState({
				providers: { findEndpoint: dialogPorts(remote).providers.findEndpoint, isAssigned: () => true,
					executorIdsFor: () => [remote.executorId],
					invalidate: () => root.invalidateAll(), refresh: async () => {}, ...saveTracking },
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
			assignment: { executorIds: ['local'], status: 'assigned' }, label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [syntheticEndpoint('synthetic_openai')] });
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
			assignment: { executorIds: ['local'], status, error: 'Assignment incomplete' }, label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [syntheticEndpoint('synthetic_openai')] });
		await dialog.save();
		expect(dialog.apiProviderId).toBe('synthetic');
		expect(dialog.error).toBe('Assignment incomplete');
		expect(onSaved).not.toHaveBeenCalled();
		expect(catalog.forceRefresh).not.toHaveBeenCalled();
		vi.mocked(updateApiProvider).mockResolvedValueOnce({ id: 'synthetic', revision: 2, label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [syntheticEndpoint('synthetic_openai')] });
		await dialog.save();
		expect(createApiProvider).toHaveBeenCalledTimes(1);
		if (status === 'unknown') {
			expect(updateApiProvider).not.toHaveBeenCalled();
			expect(dialog.canSave).toBe(false);
		} else {
			expect(updateApiProvider).toHaveBeenCalledWith('synthetic', { revision: 1, executorIds: ['local'], expectedExecutorIds: [] });
		}
	});

	it('recognizes a profile deleted while its partly applied save refreshes', async () => {
		const { dialog, provider, providers } = savedProfileDialog();
		const found = providers.findEndpoint;
		let deleted = false;
		providers.findEndpoint = (id) => (deleted ? null : found(id));
		providers.refresh = async () => {
			deleted = true;
		};
		await dialog.load();
		dialog.label = 'Renamed';
		vi.mocked(updateApiProvider).mockResolvedValueOnce({
			...provider, revision: 5, label: 'Renamed',
			assignment: { executorIds: ['local'], status: 'not-assigned', error: 'Assignment incomplete' },
		});
		await dialog.save();
		expect(dialog.profileOutdated).toBe(true);
		expect(dialog.canSave).toBe(false);
		dialog.apiKey = 'synthetic-late-key';
		expect(dialog.apiKey).toBe('');
	});

	it('never turns an edit of an endpoint deleted while opening into a new profile', async () => {
		const { dialog, providers } = savedProfileDialog();
		const deletion = Promise.withResolvers<void>();
		const editing = Object.assign(providers, { changesPaused: true });
		editing.settle = () => deletion.promise;
		const loading = dialog.load();
		editing.findEndpoint = () => null;
		editing.changesPaused = false;
		deletion.resolve();
		await loading;
		expect(dialog.error).toBe('Endpoint no longer exists.');
		dialog.label = 'Synthetic';
		dialog.baseUrl = 'http://localhost:1234/v1';
		dialog.modelsText = dialog.defaultModel = 'model';
		dialog.apiKey = 'synthetic-late-key';
		expect(dialog.apiKey).toBe('');
		expect([dialog.canSave, dialog.canTest, dialog.canFetchModels]).toEqual([false, false, false]);
		await dialog.save();
		expect(createApiProvider).not.toHaveBeenCalled();
	});

	it.each(['the first', 'a later'])('recognizes a partly created profile that %s provider read no longer lists', async (which) => {
		const read = vi.fn<() => Promise<ProviderEditorSnapshot>>();
		const providers = new ApiProvidersStore(() => {}, { read, delete: async () => {} });
		const empty = (): ProviderEditorSnapshot => ({ providers: [], assignments: { revision: 1, assignments: {} } });
		read.mockResolvedValueOnce(empty());
		await providers.refresh();
		const dialog = new ApiProviderEndpointDialogState({
			...dialogPorts(), providers,
			getProtocol: () => 'openai-compatible', getEndpointId: () => null,
		});
		await dialog.load();
		dialog.label = 'Synthetic';
		dialog.baseUrl = 'http://localhost:1234/v1';
		dialog.modelsText = dialog.defaultModel = 'model';
		vi.mocked(createApiProvider).mockResolvedValueOnce({
			id: 'synthetic', revision: 1, label: 'Synthetic', createdAt: '', updatedAt: '',
			endpoints: [syntheticEndpoint('synthetic_openai')],
			assignment: { executorIds: ['local'], status: 'not-assigned', error: 'Assignment incomplete' },
		});
		if (which === 'a later') read.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		read.mockResolvedValue(empty());
		await dialog.save();
		if (which === 'a later') {
			expect(dialog.profileOutdated).toBe(false);
			await providers.refresh();
		}
		expect(dialog.profileOutdated).toBe(true);
		dialog.apiKey = 'synthetic-late-key';
		expect(dialog.apiKey).toBe('');
		expect([dialog.canSave, dialog.canTest]).toEqual([false, false]);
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
			assignment: { executorIds: ['local'], status: 'assigned' }, label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [syntheticEndpoint('synthetic_openai')] });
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
		const { dialog, provider, providers } = savedProfileDialog();
		providers.isAssigned = () => false;
		providers.executorIdsFor = () => ['remote'];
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
		}
		expect(vi.mocked(testApiProvider).mock.calls[0]![0].endpoint.apiKey).toEqual({ action: 'replace', value: 'synthetic-new-key' });
		expect(vi.mocked(discoverApiProviderModels).mock.calls[0]![0].apiKey).toBe('synthetic-new-key');
		expect(dialog.payload()).toMatchObject({
			apiProviderId: provider.id, revision: 4, endpointId: 'synthetic_openai',
			endpoint: { id: 'synthetic_openai', apiKey: { action: 'replace', value: 'synthetic-new-key' } },
		});
	});

	it('omits unchanged access on combined edits and only checks the revision on an unchanged save', async () => {
		const { dialog, provider } = savedProfileDialog();
		await dialog.load();
		dialog.baseUrl = 'http://localhost:1234/updated/v1';
		dialog.applyProxy({ mode: 'custom', httpProxy: 'http://proxy', noProxy: '' });
		dialog.setExecutorSelected('local', false);
		dialog.setExecutorSelected('local', true);
		vi.mocked(updateApiProvider).mockResolvedValue({ ...provider, revision: 5 });
		await dialog.save();
		const patch = vi.mocked(updateApiProvider).mock.calls[0]![1];
		expect(patch).toMatchObject({ revision: 4, proxy: dialog.proxy, endpoint: { baseUrl: dialog.baseUrl } });
		expect(patch).not.toHaveProperty('executorIds');
		expect(patch).not.toHaveProperty('expectedExecutorIds');

		dialog.applyProxy({ mode: 'custom', noProxy: '', httpProxy: 'http://proxy' });
		await dialog.save();
		expect(vi.mocked(updateApiProvider).mock.calls[1]).toStrictEqual([provider.id, { revision: 5 }]);
	});

	it.each(['proxy', 'profile'] as const)('retains a saved %s revision after partial edits and retries only executor access', async (edit) => {
		const { dialog, provider, onSaved } = savedProfileDialog();
		await dialog.load();
		if (edit === 'profile') dialog.label = 'Changed label';
		dialog.applyProxy({ mode: 'direct' });
		dialog.setExecutorSelected('local', false);
		expect(dialog.canProbe).toBe(true);
		vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 5,
			assignment: { executorIds: [], status: 'not-assigned', error: 'Access write failed' } });
		await dialog.save();
		const patch = vi.mocked(updateApiProvider).mock.calls[0]![1];
		const changes = { revision: 4, proxy: { mode: 'direct' }, executorIds: [], expectedExecutorIds: ['local'] };
		if (edit === 'proxy') expect(patch).toStrictEqual(changes);
		else expect(patch).toMatchObject({ ...changes, label: 'Changed label' });
		expect(dialog.revision).toBe(5);
		expect(dialog.error).toBe('Access write failed');
		expect(onSaved).not.toHaveBeenCalled();
		vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 5,
			assignment: { executorIds: [], status: 'assigned' } });
		await dialog.save();
		expect(vi.mocked(updateApiProvider).mock.calls[1]).toStrictEqual([provider.id, { revision: 5, executorIds: [], expectedExecutorIds: ['local'] }]);
		expect(onSaved).toHaveBeenCalledOnce();
	});

	it('sends the loaded assignment baseline with changed executor access and surfaces a stale-baseline outcome', async () => {
		const remoteId = '22222222-2222-4222-8222-222222222222';
		const { dialog, provider, providers, onSaved } = savedProfileDialog();
		let persisted = ['local', remoteId];
		providers.executorIdsFor = () => [...persisted];
		await dialog.load();
		persisted = [remoteId, 'local'];
		dialog.setExecutorSelected(remoteId, false);
		vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider,
			assignment: { executorIds: [remoteId, 'local'], status: 'not-assigned', error: 'Executor access changed concurrently' } });
		await dialog.save();
		expect(vi.mocked(updateApiProvider).mock.calls[0]).toStrictEqual([provider.id, {
			revision: 4, executorIds: ['local'], expectedExecutorIds: ['local', remoteId],
		}]);
		expect(dialog.error).toBe('Executor access changed concurrently');
		expect(onSaved).not.toHaveBeenCalled();
	});

	it('sends the executor access it was shown with a key replacement that leaves access unchanged', async () => {
		const { dialog, provider, onSaved } = savedProfileDialog();
		await dialog.load();
		dialog.apiKey = 'synthetic-replacement-key';
		vi.mocked(updateApiProvider).mockRejectedValueOnce(
			new ApiError(409, 'Provider configuration changed', 'API_PROVIDER_CONFIGURATION_CHANGED'));
		await dialog.save();
		expect(vi.mocked(updateApiProvider).mock.calls[0]).toStrictEqual([provider.id, {
			revision: 4,
			endpoint: { id: 'synthetic_openai', apiKey: { action: 'replace', value: 'synthetic-replacement-key' } },
			executorIds: ['local'],
			expectedExecutorIds: ['local'],
		}]);
		expect(dialog.error).toBe('Provider configuration changed');
		expect(dialog.apiKey).toBe('synthetic-replacement-key');
		expect(onSaved).not.toHaveBeenCalled();
	});

	describe('after a key replacement whose access change was only partly applied', () => {
		const removed = '22222222-2222-4222-8222-222222222222';
		const added = '33333333-3333-4333-8333-333333333333';

		async function partlyApplied(outcome: 'not-assigned' | 'refused') {
			const { dialog, provider, providers, onSaved } = savedProfileDialog();
			const access = { persisted: ['local', removed] };
			providers.executorIdsFor = () => [...access.persisted];
			await dialog.load();
			dialog.apiKey = 'synthetic-replacement-key';
			dialog.setExecutorSelected(removed, false);
			dialog.setExecutorSelected(added, true);
			const request = vi.mocked(updateApiProvider);
			if (outcome === 'refused') {
				request.mockRejectedValueOnce(new ApiError(503, 'Not saved', 'API_PROVIDER_CREDENTIAL_NOT_SAVED'));
			} else {
				request.mockResolvedValueOnce({ ...provider, revision: 5,
					assignment: { executorIds: ['local', added], status: 'not-assigned', error: 'Access was not saved' } });
			}
			await dialog.save();
			expect(dialog.executorIds).toEqual(['local', added]);
			expect(dialog.canSave).toBe(true);
			return { dialog, provider, access, onSaved };
		}

		it('does not adopt narrowed access after a refused save', async () => {
			const { dialog, access } = await partlyApplied('refused');
			access.persisted = ['local'];
			await dialog.save();
			expect(updateApiProvider).toHaveBeenCalledOnce();
			expect(dialog.error).toContain('Executor access changed');
		});

		it('retries a confirmed save against the access its own request left behind', async () => {
			const { dialog, provider, access, onSaved } = await partlyApplied('not-assigned');
			access.persisted = ['local'];
			vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 6,
				assignment: { executorIds: ['local', added], status: 'assigned' } });
			await dialog.save();
			expect(vi.mocked(updateApiProvider).mock.calls[1]![1]).toMatchObject({
				executorIds: ['local', added], expectedExecutorIds: ['local'],
			});
			expect(onSaved).toHaveBeenCalledOnce();
		});

		it.each([
			['replaced', [removed]],
			['restored to the original set', ['local', removed]],
		])('still refuses access that someone else %s', async (_case, persisted) => {
			const { dialog, access } = await partlyApplied('not-assigned');
			access.persisted = persisted;
			await dialog.save();
			expect(updateApiProvider).toHaveBeenCalledOnce();
			expect(dialog.error).toContain('Executor access changed');
		});
	});

	it('does not send an assignment baseline on create', async () => {
		const dialog = new ApiProviderEndpointDialogState({ ...dialogPorts(), getProtocol: () => 'openai-compatible', getEndpointId: () => null });
		await dialog.load();
		dialog.label = 'Synthetic'; dialog.baseUrl = 'http://localhost:1234/v1';
		dialog.modelsText = 'model'; dialog.defaultModel = 'model';
		vi.mocked(createApiProvider).mockResolvedValueOnce({ id: 'synthetic', revision: 1,
			assignment: { executorIds: ['local'], status: 'assigned' }, label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [syntheticEndpoint('synthetic_openai')] });
		await dialog.save();
		const input = vi.mocked(createApiProvider).mock.calls[0]![0];
		expect(input.executorIds).toEqual(['local']);
		expect(input).not.toHaveProperty('expectedExecutorIds');
	});

	it('preserves unsaved selections on refresh and rejects overwriting changed persisted access', async () => {
		const provider: ApiProviderCatalogEntry = {
			id: 'synthetic', revision: 1, label: 'Synthetic', createdAt: '', updatedAt: '',
			endpoints: [{ id: 'synthetic_openai', protocol: 'openai-compatible', baseUrl: 'http://localhost:1234/v1',
				defaultModel: 'model', models: [{ value: 'model', label: 'Model' }], supportsImages: false, hasApiKey: true, configuredHeaderNames: [] }],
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

	it.each([
		['a lost reply', new TypeError('Failed to fetch')],
		['a proxy refusal', new ApiError(403, 'Forbidden')],
	])('does not retry a create that ended in %s and duplicate a possibly saved profile', async (_case, failure) => {
		const dialog = new ApiProviderEndpointDialogState({ ...dialogPorts(), getProtocol: () => 'openai-compatible', getEndpointId: () => null });
		await dialog.load();
		dialog.label = 'Synthetic'; dialog.baseUrl = 'http://localhost:1234/v1';
		dialog.modelsText = 'model'; dialog.defaultModel = 'model';
		vi.mocked(createApiProvider).mockRejectedValueOnce(failure);
		await dialog.save();
		expect(dialog.canSave).toBe(false);
		expect(dialog.error).toContain('Save could not be confirmed');
		await dialog.save();
		expect(createApiProvider).toHaveBeenCalledOnce();
		expect(dialog.canFetchModels).toBe(false);
		await dialog.fetchModels();
		expect(discoverApiProviderModels).not.toHaveBeenCalled();
		expect(dialog.error).toContain('Save could not be confirmed');
	});

	it.each([
		['an empty object', {}],
		['no body', null],
		['no endpoints', { id: 'synthetic', revision: 1, endpoints: [] }],
		['an incomplete endpoint', { id: 'synthetic', revision: 1, endpoints: [{ id: 'synthetic_openai' }] }],
		['no assignment outcome', { id: 'synthetic', revision: 1, endpoints: [syntheticEndpoint('synthetic_openai')] }],
		['an unrecognized assignment outcome', { id: 'synthetic', revision: 1, endpoints: [syntheticEndpoint('synthetic_openai')], assignment: { executorIds: ['local'], status: 'other' } }],
	])('treats a successful create reply with %s as an unknown outcome', async (_name, reply) => {
		const reported = vi.fn();
		const onSaved = vi.fn();
		const ports = dialogPorts();
		const dialog = new ApiProviderEndpointDialogState({
			...ports, providers: { ...ports.providers, reportUnknownOutcome: reported },
			getProtocol: () => 'openai-compatible', getEndpointId: () => null, onSaved,
		});
		await dialog.load();
		dialog.label = 'Synthetic'; dialog.baseUrl = 'http://localhost:1234/v1';
		dialog.modelsText = 'model'; dialog.defaultModel = 'model';
		dialog.apiKey = 'synthetic-key';
		vi.mocked(createApiProvider).mockResolvedValueOnce(reply as Awaited<ReturnType<typeof createApiProvider>>);
		await dialog.save();
		expect(reported).toHaveBeenCalledOnce();
		expect(dialog.error).toContain('Save could not be confirmed');
		expect(dialog.apiKey).toBe('');
		expect(dialog.canSave).toBe(false);
		expect(onSaved).not.toHaveBeenCalled();
	});

	it('treats an access update without an assignment outcome as unconfirmed', async () => {
		const { dialog, provider, onSaved } = savedProfileDialog();
		await dialog.load();
		dialog.setExecutorSelected('local', false);
		vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 5 });
		await dialog.save();
		expect(dialog.error).toContain('Save could not be confirmed');
		expect(dialog.canSave).toBe(false);
		expect(onSaved).not.toHaveBeenCalled();
	});

	it('discards an entered key and ignores a running probe when the session is lost', async () => {
		const { dialog } = savedProfileDialog();
		await dialog.load();
		dialog.apiKey = 'synthetic-entered-key';
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof testApiProvider>>>();
		vi.mocked(testApiProvider).mockReturnValueOnce(pending.promise);
		const testing = dialog.test();
		dialog.discardCredentials();
		pending.resolve({ success: true });
		await testing;
		expect(dialog.apiKey).toBe('');
		expect(dialog.testMessage).toBeNull();
		expect(dialog.isTesting).toBe(false);
	});

	it('ignores a draft-key probe that finishes after its profile changed elsewhere', async () => {
		const { dialog, provider, providers } = savedProfileDialog();
		const found = providers.findEndpoint;
		const shown = { revision: provider.revision };
		providers.findEndpoint = (id) => {
			const entry = found(id);
			return entry && { ...entry, apiProvider: { ...entry.apiProvider, revision: shown.revision } };
		};
		await dialog.load();
		dialog.apiKey = 'synthetic-entered-key';
		const probe = Promise.withResolvers<Awaited<ReturnType<typeof testApiProvider>>>();
		vi.mocked(testApiProvider).mockReturnValueOnce(probe.promise);
		const testing = dialog.test();
		shown.revision += 1;
		probe.resolve({ success: true });
		await testing;
		expect(dialog.testMessage).toBeNull();
		expect(dialog.canTest).toBe(false);
		expect(dialog.canFetchModels).toBe(false);
		expect(dialog.canSave).toBe(false);
		dialog.discardCredentials();
		dialog.apiKey = 'synthetic-late-key';
		expect(dialog.apiKey).toBe('');
	});

	it('discards the entered key of an update that could not be confirmed and refuses another', async () => {
		const { dialog } = savedProfileDialog();
		await dialog.load();
		dialog.apiKey = 'synthetic-entered-key';
		vi.mocked(updateApiProvider).mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await dialog.save();
		expect(dialog.error).toContain('Save could not be confirmed');
		expect(dialog.apiKey).toBe('');
		dialog.apiKey = 'synthetic-late-key';
		expect(dialog.apiKey).toBe('');
		expect(dialog.canSave).toBe(false);
	});

	it('drops a running probe but keeps a running save when the session is lost', async () => {
		const { dialog, provider } = savedProfileDialog();
		await dialog.load();
		const probe = Promise.withResolvers<Awaited<ReturnType<typeof testApiProvider>>>();
		vi.mocked(testApiProvider).mockReturnValueOnce(probe.promise);
		const testing = dialog.test();
		const update = Promise.withResolvers<Awaited<ReturnType<typeof updateApiProvider>>>();
		vi.mocked(updateApiProvider).mockReturnValueOnce(update.promise);
		const saving = dialog.save();
		expect(dialog.isSaving).toBe(true);
		dialog.discardCredentials();
		expect(dialog.isTesting).toBe(false);
		probe.resolve({ success: true });
		await testing;
		expect(dialog.testMessage).toBeNull();
		expect(dialog.isSaving).toBe(true);
		update.resolve({ ...provider, revision: 5 });
		await saving;
		expect(dialog.isSaving).toBe(false);
		expect(dialog.revision).toBe(5);
	});

	it('settles a running save after the session is lost without restoring its key', async () => {
		const { dialog } = savedProfileDialog();
		await dialog.load();
		dialog.apiKey = 'synthetic-entered-key';
		const pending = Promise.withResolvers<never>();
		vi.mocked(updateApiProvider).mockReturnValueOnce(pending.promise);
		const saving = dialog.save();
		dialog.discardCredentials();
		pending.reject(new ApiError(401, 'Session ended', 'AUTH_SESSION_INVALID'));
		await saving;
		expect(dialog.apiKey).toBe('');
		expect(dialog.isSaving).toBe(false);
		expect(dialog.error).toBe('Session ended');
	});

	describe('an unknown save outcome shared between editors', () => {
		function sharedStore() {
			const read = vi.fn<() => Promise<ProviderEditorSnapshot>>();
			const store = new ApiProvidersStore(() => {}, {
				read,
				delete: async () => {},
			});
			const openEditor = () => new ApiProviderEndpointDialogState({
				...dialogPorts(), providers: store,
				getProtocol: () => 'openai-compatible', getEndpointId: () => null,
			});
			const fill = (dialog: ApiProviderEndpointDialogState) => {
				dialog.label = 'Synthetic';
				dialog.baseUrl = 'http://localhost:1234/v1';
				dialog.modelsText = dialog.defaultModel = 'model';
			};
			return { read, store, openEditor, fill };
		}
		const empty: ProviderEditorSnapshot = { providers: [], assignments: { revision: 1, assignments: {} } };

		it('pauses saving in a reopened editor until a later provider read succeeds', async () => {
			const { read, store, openEditor, fill } = sharedStore();
			read.mockRejectedValue(new TypeError('Failed to fetch'));
			const first = openEditor();
			await first.load();
			fill(first);
			vi.mocked(createApiProvider).mockRejectedValueOnce(new TypeError('Failed to fetch'));
			await first.save();
			first.dispose();
			expect(store.changesPaused).toBe(true);

			const second = openEditor();
			await second.load();
			fill(second);
			expect(second.error).toContain('Save could not be confirmed');
			expect(second.canSave).toBe(false);
			await second.save();
			expect(createApiProvider).toHaveBeenCalledOnce();
			second.dispose();

			read.mockResolvedValue(empty);
			const third = openEditor();
			await third.load();
			fill(third);
			expect(third.error).toBeNull();
			expect(third.canSave).toBe(true);
		});

		it('initializes the editor after the recovery read even when its probes are invalidated meanwhile', async () => {
			const { read, store, openEditor } = sharedStore();
			store.reportUnknownOutcome();
			const recovered = Promise.withResolvers<ProviderEditorSnapshot>();
			read.mockReturnValueOnce(recovered.promise);
			const dialog = openEditor();
			const loading = dialog.load();
			expect(dialog.isInitializing).toBe(true);
			dialog.apiKey = 'synthetic-early-key';
			expect(dialog.apiKey).toBe('');
			dialog.clearProbeResults();
			dialog.discardCredentials();
			recovered.resolve(empty);
			await loading;
			expect(dialog.isInitializing).toBe(false);
			expect(dialog.error).toBeNull();
			expect(dialog.templateId).toBe('custom');
			expect(dialog.executorIds).toEqual(['local']);
			dialog.apiKey = 'synthetic-key';
			dialog.label = 'Synthetic';
			dialog.baseUrl = 'http://localhost:1234/v1';
			dialog.modelsText = dialog.defaultModel = 'model';
			expect(dialog.canSave).toBe(true);
		});

		it('leaves an editor closed during the recovery read untouched', async () => {
			const { read, store, openEditor } = sharedStore();
			store.reportUnknownOutcome();
			const recovered = Promise.withResolvers<ProviderEditorSnapshot>();
			read.mockReturnValueOnce(recovered.promise);
			const dialog = openEditor();
			const loading = dialog.load();
			dialog.dispose();
			expect(dialog.isInitializing).toBe(false);
			recovered.resolve(empty);
			await loading;
			expect(dialog.executorIds).toEqual([]);
		});

		it('does not accept a provider read that started before the outcome became unknown', async () => {
			const { read, store } = sharedStore();
			const earlier = Promise.withResolvers<ProviderEditorSnapshot>();
			read.mockReturnValueOnce(earlier.promise).mockRejectedValueOnce(new TypeError('Failed to fetch'));
			const refresh = store.refresh();
			store.reportUnknownOutcome();
			earlier.resolve(empty);
			await refresh;
			expect(store.changesPaused).toBe(true);
			await store.refresh();
			expect(store.changesPaused).toBe(true);
			read.mockResolvedValue(empty);
			await store.refresh();
			expect(store.changesPaused).toBe(false);
		});

		it('pauses a new editor while a save from a closed editor is unresolved and keeps its unknown outcome', async () => {
			const { read, store, openEditor, fill } = sharedStore();
			read.mockRejectedValue(new TypeError('Failed to fetch'));
			const pending = Promise.withResolvers<never>();
			vi.mocked(createApiProvider).mockReturnValueOnce(pending.promise);
			const first = openEditor();
			await first.load();
			fill(first);
			const saving = first.save();
			first.dispose();
			const second = openEditor();
			const opening = second.load();
			fill(second);
			expect(second.isInitializing).toBe(true);
			expect(second.canSave).toBe(false);
			pending.reject(new TypeError('Failed to fetch'));
			await saving;
			await opening;
			fill(second);
			expect(first.error).toBeNull();
			expect(second.error).toContain('Save could not be confirmed');
			expect(store.changesPaused).toBe(true);
			await second.save();
			expect(createApiProvider).toHaveBeenCalledOnce();
		});

		it('unblocks a new editor once the save from a closed editor settles', async () => {
			const { read, store, openEditor, fill } = sharedStore();
			read.mockResolvedValue(empty);
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof createApiProvider>>>();
			vi.mocked(createApiProvider).mockReturnValueOnce(pending.promise);
			const first = openEditor();
			await first.load();
			fill(first);
			const saving = first.save();
			first.dispose();
			const second = openEditor();
			const opening = second.load();
			expect(second.isInitializing).toBe(true);
			expect(second.error).toBeNull();
			pending.resolve({ id: 'synthetic', revision: 1, assignment: { executorIds: ['local'], status: 'assigned' },
				label: 'Synthetic', createdAt: '', updatedAt: '', endpoints: [syntheticEndpoint('synthetic_openai')] });
			await Promise.all([saving, opening]);
			fill(second);
			expect(store.changesPaused).toBe(false);
			expect(second.error).toBeNull();
			expect(second.canSave).toBe(true);
		});
	});

	it('allows another save after the credential was definitely not stored', async () => {
		const dialog = new ApiProviderEndpointDialogState({ ...dialogPorts(), getProtocol: () => 'openai-compatible', getEndpointId: () => null });
		await dialog.load();
		dialog.label = 'Synthetic'; dialog.baseUrl = 'http://localhost:1234/v1';
		dialog.modelsText = 'model'; dialog.defaultModel = 'model';
		dialog.apiKey = 'synthetic-key';
		vi.mocked(createApiProvider).mockRejectedValueOnce(
			new ApiError(503, 'The provider credential could not be saved.', 'API_PROVIDER_CREDENTIAL_NOT_SAVED'),
		);
		await dialog.save();
		expect(dialog.error).toBe('The provider credential could not be saved.');
		expect(dialog.apiKey).toBe('synthetic-key');
		expect(dialog.canSave).toBe(true);
	});

	it('keeps the unconfirmed-save explanation when an earlier test finishes afterwards', async () => {
		const dialog = new ApiProviderEndpointDialogState({ ...dialogPorts(), getProtocol: () => 'openai-compatible', getEndpointId: () => null });
		await dialog.load();
		dialog.label = 'Synthetic'; dialog.baseUrl = 'http://localhost:1234/v1';
		dialog.modelsText = 'model'; dialog.defaultModel = 'model';
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof testApiProvider>>>();
		vi.mocked(testApiProvider).mockReturnValueOnce(pending.promise);
		const testing = dialog.test();
		vi.mocked(createApiProvider).mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await dialog.save();
		pending.resolve({ success: false, error: 'Synthetic probe failure' });
		await testing;
		expect(dialog.isTesting).toBe(false);
		expect(dialog.error).toContain('Save could not be confirmed');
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

	describe('write-only credentials', () => {
		const replacementKey = 'synthetic-canary-replacement-key';

		function savedResult(provider: ApiProviderCatalogEntry, revision: number, hasApiKey: boolean) {
			return { ...provider, revision, endpoints: [{ ...provider.endpoints[0]!, hasApiKey }],
				assignment: { executorIds: ['local'], status: 'assigned' as const } };
		}

		it('loads the saved key status and header names without initializing the key input', async () => {
			const { dialog } = savedProfileDialog();
			await dialog.load();
			expect(dialog.apiKey).toBe('');
			expect(dialog.hasSavedApiKey).toBe(true);
			expect(dialog.apiKeyStatus).toBe('configured');
			expect(dialog.apiKeyStatusText).toBe('A key is saved. Enter a new key to replace it.');
			expect(dialog.configuredHeaderNames).toEqual(['X-Synthetic-Tenant']);
			expect(dialog.payload().endpoint).not.toHaveProperty('apiKey');
			dialog.apiKey = replacementKey;
			expect(dialog.apiKeyStatus).toBe('replacement');
			dialog.dispose();
			expect(dialog.apiKey).toBe('');
			expect(dialog.hasSavedApiKey).toBe(false);
			expect(dialog.configuredHeaderNames).toEqual([]);
		});

		it('omits the credential from an unchanged update and sends the revision', async () => {
			const { dialog, provider } = savedProfileDialog();
			await dialog.load();
			dialog.label = 'Renamed';
			vi.mocked(updateApiProvider).mockResolvedValueOnce(savedResult(provider, 5, true));
			await dialog.save();
			expect(vi.mocked(updateApiProvider).mock.calls[0]).toStrictEqual([provider.id, { revision: 4, label: 'Renamed' }]);
		});

		it('replaces the key once, clears the input after save, and never resubmits it', async () => {
			const { dialog, provider } = savedProfileDialog();
			await dialog.load();
			dialog.apiKey = ` ${replacementKey} `;
			expect(dialog.apiKeyStatusText).toBe('The entered key replaces the saved key when you save.');
			vi.mocked(updateApiProvider).mockResolvedValueOnce(savedResult(provider, 5, true));
			await dialog.save();
			expect(updateApiProvider).toHaveBeenLastCalledWith(provider.id, expect.objectContaining({
				revision: 4,
				endpoint: expect.objectContaining({ apiKey: { action: 'replace', value: replacementKey } }),
			}));
			expect(dialog.apiKey).toBe('');
			expect(dialog.apiKeyStatus).toBe('configured');

			vi.mocked(updateApiProvider).mockResolvedValueOnce(savedResult(provider, 5, true));
			await dialog.save();
			expect(vi.mocked(updateApiProvider).mock.calls[1]).toStrictEqual([provider.id, { revision: 5 }]);
			expect(JSON.stringify(vi.mocked(updateApiProvider).mock.calls[1])).not.toContain(replacementKey);
		});

		it('clears the saved key only after removal is explicitly selected', async () => {
			const { dialog, provider } = savedProfileDialog();
			await dialog.load();
			dialog.apiKey = replacementKey;
			dialog.selectKeyRemoval();
			expect(dialog.apiKey).toBe('');
			expect(dialog.keyRemovalSelected).toBe(true);
			expect(dialog.apiKeyStatus).toBe('removal');
			expect(dialog.apiKeyStatusText).toBe('The saved key is removed when you save.');
			expect(dialog.payload().endpoint.apiKey).toEqual({ action: 'clear' });
			dialog.undoKeyRemoval();
			expect(dialog.apiKeyStatus).toBe('configured');
			expect(dialog.payload().endpoint).not.toHaveProperty('apiKey');

			dialog.selectKeyRemoval();
			vi.mocked(updateApiProvider).mockResolvedValueOnce(savedResult(provider, 5, false));
			await dialog.save();
			expect(updateApiProvider).toHaveBeenLastCalledWith(provider.id, expect.objectContaining({
				revision: 4,
				endpoint: expect.objectContaining({ apiKey: { action: 'clear' } }),
			}));
			expect(dialog.hasSavedApiKey).toBe(false);
			expect(dialog.keyRemovalSelected).toBe(false);
			expect(dialog.apiKeyStatus).toBe('not-configured');
			expect(dialog.revision).toBe(5);
		});

		it('offers no removal for a new or duplicated profile and never creates with keep or clear', async () => {
			const { dialog, provider } = savedProfileDialog();
			dialog.beginCreate();
			dialog.selectKeyRemoval();
			expect(dialog.keyRemovalSelected).toBe(false);
			expect(dialog.apiKeyStatusText).toBeNull();
			dialog.label = 'Synthetic';
			dialog.baseUrl = 'http://localhost:1234/v1';
			dialog.modelsText = dialog.defaultModel = 'model';
			vi.mocked(createApiProvider).mockResolvedValueOnce({ ...provider, assignment: { executorIds: ['local'], status: 'assigned' } });
			await dialog.save();
			expect(vi.mocked(createApiProvider).mock.calls[0]![0].endpoint).not.toHaveProperty('apiKey');
		});

		it('keeps a rejected replacement for a manual retry without resubmitting it', async () => {
			const { dialog, provider } = savedProfileDialog();
			await dialog.load();
			dialog.apiKey = replacementKey;
			vi.mocked(updateApiProvider).mockRejectedValueOnce(new ApiError(409, 'Provider changed', 'API_PROVIDER_CONFLICT'));
			await dialog.save();
			expect(dialog.error).toBe('Provider changed');
			expect(dialog.apiKey).toBe(replacementKey);
			expect(updateApiProvider).toHaveBeenCalledOnce();
			expect(dialog.canSave).toBe(true);
			vi.mocked(updateApiProvider).mockResolvedValueOnce(savedResult(provider, 5, true));
			await dialog.save();
			expect(updateApiProvider).toHaveBeenCalledTimes(2);
			expect(dialog.apiKey).toBe('');
		});

		describe('per-model metadata', () => {
			function metadataProfileDialog() {
				const provider: ApiProviderCatalogEntry = {
					id: 'synthetic', revision: 4, label: 'Synthetic', templateId: 'custom', createdAt: '', updatedAt: '',
					endpoints: [syntheticEndpoint('synthetic_openai', {
						hasApiKey: true,
						supportsImages: false,
						defaultModel: 'vision-model',
						models: [
							{ value: 'vision-model', label: 'Vision Model', supportsImages: true },
							{ value: 'local-model', label: 'Local Model', isLocal: true },
						],
					})],
				};
				const dialog = new ApiProviderEndpointDialogState({
					...dialogPorts(makeModelCatalog({ apiProvider: provider, endpoint: provider.endpoints[0]! })),
					getProtocol: () => 'openai-compatible',
					getEndpointId: () => 'synthetic_openai',
				});
				return { dialog, provider };
			}

			it('replaces only the credential without resending models', async () => {
				const { dialog, provider } = metadataProfileDialog();
				await dialog.load();
				dialog.apiKey = 'synthetic-key-1';
				vi.mocked(updateApiProvider).mockResolvedValueOnce(savedResult(provider, 5, true));
				await dialog.save();
				const patch = vi.mocked(updateApiProvider).mock.calls[0]![1];
				expect(patch).toStrictEqual({
					revision: 4,
					endpoint: { id: 'synthetic_openai', apiKey: { action: 'replace', value: 'synthetic-key-1' } },
					executorIds: ['local'],
					expectedExecutorIds: ['local'],
				});
				expect(patch).not.toHaveProperty('endpoint.models');
			});

			it('removes only the credential without resending models', async () => {
				const { dialog, provider } = metadataProfileDialog();
				await dialog.load();
				dialog.selectKeyRemoval();
				vi.mocked(updateApiProvider).mockResolvedValueOnce(savedResult(provider, 5, false));
				await dialog.save();
				const patch = vi.mocked(updateApiProvider).mock.calls[0]![1];
				expect(patch).toStrictEqual({ revision: 4, endpoint: { id: 'synthetic_openai', apiKey: { action: 'clear' } } });
				expect(patch).not.toHaveProperty('endpoint.models');
			});

			it('sends an independent label change beside the narrow credential patch', async () => {
				const { dialog, provider } = metadataProfileDialog();
				await dialog.load();
				dialog.label = 'Renamed';
				dialog.apiKey = 'synthetic-key-2';
				dialog.applyProxy({ mode: 'direct' });
				vi.mocked(updateApiProvider).mockResolvedValueOnce(savedResult(provider, 5, true));
				await dialog.save();
				expect(vi.mocked(updateApiProvider).mock.calls[0]![1]).toStrictEqual({
					revision: 4,
					label: 'Renamed',
					endpoint: { id: 'synthetic_openai', apiKey: { action: 'replace', value: 'synthetic-key-2' } },
					executorIds: ['local'],
					expectedExecutorIds: ['local'],
					proxy: { mode: 'direct' },
				});
			});

			it('moves to another origin without resending an unedited model list', async () => {
				const { dialog, provider } = metadataProfileDialog();
				provider.endpoints[0]!.configuredHeaderNames = ['X-Synthetic-Tenant'];
				await dialog.load();
				dialog.baseUrl = 'https://moved.example.test/v1';
				dialog.apiKey = 'synthetic-key-4';
				vi.mocked(updateApiProvider).mockResolvedValueOnce(savedResult(provider, 5, true));
				await dialog.save();
				const patch = vi.mocked(updateApiProvider).mock.calls[0]![1];
				expect(patch).toMatchObject({
					endpoint: {
						id: 'synthetic_openai',
						baseUrl: 'https://moved.example.test/v1',
						apiKey: { action: 'replace', value: 'synthetic-key-4' },
						privateHeaders: { action: 'clear' },
					},
				});
				expect(patch).not.toHaveProperty('endpoint.models');
			});

			it('sends the edited model list with the credential when models change', async () => {
				const { dialog, provider } = metadataProfileDialog();
				await dialog.load();
				dialog.modelsText = 'vision-model|Vision Model\nnew-model';
				dialog.apiKey = 'synthetic-key-3';
				vi.mocked(updateApiProvider).mockResolvedValueOnce(savedResult(provider, 5, true));
				await dialog.save();
				expect(vi.mocked(updateApiProvider).mock.calls[0]![1]).toMatchObject({
					revision: 4,
					endpoint: {
						id: 'synthetic_openai',
						apiKey: { action: 'replace', value: 'synthetic-key-3' },
						models: [{ value: 'vision-model', label: 'Vision Model' }, { value: 'new-model', label: 'new-model' }],
					},
				});
			});
		});

		it('clears an unsaved key when another profile is loaded', async () => {
			const { dialog } = savedProfileDialog();
			await dialog.load();
			dialog.apiKey = replacementKey;
			dialog.selectKeyRemoval();
			await dialog.load();
			expect(dialog.apiKey).toBe('');
			expect(dialog.keyRemovalSelected).toBe(false);
			expect(dialog.hasSavedApiKey).toBe(true);
		});

		it('probes with the saved key unless a replacement or removal is selected', async () => {
			const { dialog, provider, providers } = savedProfileDialog();
			await dialog.load();
			vi.mocked(testApiProvider).mockResolvedValue({ success: true });
			vi.mocked(discoverApiProviderModels).mockResolvedValue({ success: true, models: provider.endpoints[0]!.models });

			await dialog.test();
			await dialog.fetchModels();
			const savedTest = vi.mocked(testApiProvider).mock.calls[0]![0];
			const savedModels = vi.mocked(discoverApiProviderModels).mock.calls[0]![0];
			expect(savedTest).toMatchObject({ apiProviderId: provider.id, endpointId: 'synthetic_openai', revision: 4 });
			expect(savedTest.endpoint.apiKey).toEqual({ action: 'keep' });
			expect(dialog.payload().endpoint).not.toHaveProperty('apiKey');
			expect(savedModels).toMatchObject({ apiProviderId: provider.id, endpointId: 'synthetic_openai', revision: 4 });
			expect(savedModels).not.toHaveProperty('apiKey');

			providers.isAssigned = () => false;
			expect(dialog.canProbe).toBe(false);
			dialog.selectKeyRemoval();
			expect(dialog.canProbe).toBe(true);
			await dialog.test();
			await dialog.fetchModels();
			const keylessTest = vi.mocked(testApiProvider).mock.calls[1]![0];
			const keylessModels = vi.mocked(discoverApiProviderModels).mock.calls[1]![0];
			expect(keylessTest.endpoint.apiKey).toEqual({ action: 'clear' });
			expect(keylessTest).not.toHaveProperty('apiProviderId');
			expect(keylessTest).not.toHaveProperty('revision');
			expect(keylessModels).not.toHaveProperty('apiKey');
			expect(keylessModels).not.toHaveProperty('apiProviderId');
			expect(dialog.keyRemovalSelected).toBe(true);
		});

		it('removes only the private headers when their removal is selected for the same server', async () => {
			const { dialog, provider } = savedProfileDialog();
			await dialog.load();
			expect(dialog.canRemoveHeaders).toBe(true);
			dialog.selectHeaderRemoval();
			dialog.undoHeaderRemoval();
			expect(dialog.headerRemovalSelected).toBe(false);
			dialog.selectHeaderRemoval();
			expect(dialog.headerRemovalSelected).toBe(true);
			expect(dialog.canProbe).toBe(false);
			expect(dialog.canSave).toBe(true);
			vi.mocked(updateApiProvider).mockResolvedValueOnce({
				...provider, revision: 5,
				endpoints: [{ ...provider.endpoints[0]!, configuredHeaderNames: [] }],
			});
			await dialog.save();
			expect(vi.mocked(updateApiProvider).mock.calls[0]).toStrictEqual([provider.id, {
				revision: 4,
				endpoint: { id: 'synthetic_openai', privateHeaders: { action: 'clear' } },
			}]);
			expect(dialog.canRemoveHeaders).toBe(false);
			expect(dialog.headerRemovalSelected).toBe(false);
			expect(dialog.canProbe).toBe(true);
		});

		it('sends a header removal beside a key replacement and endpoint edits', async () => {
			const { dialog, provider } = savedProfileDialog();
			await dialog.load();
			dialog.apiKey = replacementKey;
			dialog.selectHeaderRemoval();
			dialog.supportsImages = true;
			expect(dialog.canProbe).toBe(true);
			vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 5 });
			await dialog.save();
			expect(updateApiProvider).toHaveBeenLastCalledWith(provider.id, expect.objectContaining({
				endpoint: expect.objectContaining({
					supportsImages: true,
					apiKey: { action: 'replace', value: replacementKey },
					privateHeaders: { action: 'clear' },
				}),
			}));
		});

		it('clears probe results whenever the probed credential changes', async () => {
			const { dialog } = savedProfileDialog();
			await dialog.load();
			vi.mocked(testApiProvider).mockResolvedValue({ success: true });

			await dialog.test();
			expect(dialog.testMessage).not.toBeNull();
			dialog.selectKeyRemoval();
			expect(dialog.testMessage).toBeNull();

			await dialog.test();
			expect(dialog.testMessage).not.toBeNull();
			dialog.undoKeyRemoval();
			expect(dialog.testMessage).toBeNull();

			vi.mocked(testApiProvider).mockResolvedValueOnce({ success: false, error: 'Synthetic rejected key' });
			await dialog.test();
			expect(dialog.error).toBe('Synthetic rejected key');
			dialog.apiKey = replacementKey;
			expect(dialog.error).toBeNull();

			await dialog.test();
			expect(dialog.testMessage).not.toBeNull();
			dialog.apiKey = `${replacementKey}-edited`;
			expect(dialog.testMessage).toBeNull();
		});

		const credentialEdits = {
			removal: (dialog: ApiProviderEndpointDialogState) => dialog.selectKeyRemoval(),
			undo: (dialog: ApiProviderEndpointDialogState) => dialog.undoKeyRemoval(),
			replacement: (dialog: ApiProviderEndpointDialogState) => { dialog.apiKey = replacementKey; },
		};
		const staleProbeCases = (['test', 'fetchModels'] as const).flatMap(operation =>
			(['resolve', 'reject'] as const).flatMap(outcome =>
				(Object.keys(credentialEdits) as (keyof typeof credentialEdits)[]).map(edit => [operation, outcome, edit] as const)));

		it.each(staleProbeCases)('publishes nothing when %s settles by %s after a credential %s', async (operation, outcome, edit) => {
			const { dialog } = savedProfileDialog();
			await dialog.load();
			if (edit === 'undo') dialog.selectKeyRemoval();
			const modelsText = dialog.modelsText;
			const api = operation === 'test' ? testApiProvider : discoverApiProviderModels;
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof api>>>();
			vi.mocked(api).mockReturnValueOnce(pending.promise);
			const request = dialog[operation]();
			credentialEdits[edit](dialog);
			if (outcome === 'resolve') pending.resolve({ success: true, models: [{ value: 'stale', label: 'Stale' }] });
			else pending.reject(new Error('Synthetic stale probe failure'));
			await request;
			expect(dialog.error).toBeNull();
			expect(dialog.testMessage).toBeNull();
			expect(dialog.modelsText).toBe(modelsText);
			expect(dialog.isTesting).toBe(false);
			expect(dialog.isFetchingModels).toBe(false);
		});

		it.each((['test', 'fetchModels'] as const).flatMap((operation) =>
			(['revision', 'access', 'deletion'] as const).flatMap((change) =>
				(['success', 'failure', 'rejection'] as const).map((outcome) => [operation, outcome, change] as const))),
		)('reports a changed profile when a saved-key %s ends in %s after a remote %s change', async (operation, outcome, change) => {
			const { dialog, provider, providers } = savedProfileDialog();
			await dialog.load();
			const draft = dialog.payload();
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof testApiProvider>>>();
			vi.mocked(operation === 'test' ? testApiProvider : discoverApiProviderModels).mockReturnValueOnce(pending.promise);
			const probing = dialog[operation]();
			if (change === 'revision') provider.revision = 5;
			else if (change === 'access') providers.isAssigned = () => false;
			else providers.findEndpoint = () => null;
			if (outcome === 'rejection') pending.reject(new Error('Synthetic rejection'));
			else pending.resolve(outcome === 'success'
				? { success: true, models: [{ value: 'stale', label: 'Stale' }] }
				: { success: false, error: 'Synthetic failure' });
			await probing;
			expect(dialog.payload()).toEqual(draft);
			expect(dialog.testMessage).toBeNull();
			expect(dialog.error).toContain('changed while it was open');
			expect(dialog.isTesting).toBe(false);
			expect(dialog.isFetchingModels).toBe(false);
		});

		it.each(['test', 'fetchModels'] as const)('does not publish a %s rejection for an edited draft', async operation => {
			const { dialog } = savedProfileDialog();
			await dialog.load();
			const api = operation === 'test' ? testApiProvider : discoverApiProviderModels;
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof api>>>();
			vi.mocked(api).mockReturnValueOnce(pending.promise);
			const request = dialog[operation]();
			dialog.baseUrl = 'http://localhost:4321/v1';
			pending.reject(new Error('Synthetic stale probe failure'));
			await request;
			expect(dialog.error).toBeNull();
			expect(dialog.isTesting).toBe(false);
			expect(dialog.isFetchingModels).toBe(false);
		});

		it('keeps the unconfirmed-save explanation when the credential changes', async () => {
			const { dialog } = savedProfileDialog();
			await dialog.load();
			vi.mocked(updateApiProvider).mockRejectedValueOnce(new TypeError('Failed to fetch'));
			await dialog.save();
			expect(dialog.error).toContain('Save could not be confirmed');
			dialog.apiKey = replacementKey;
			expect(dialog.canSave).toBe(false);
			expect(dialog.error).toContain('Save could not be confirmed');
			dialog.dispose();
			expect(dialog.error).toBeNull();
		});
	});

	describe('multi-endpoint profiles', () => {
		const editedTarget = { endpointId: 'synthetic_second', endpoint: { id: 'synthetic_second' } };

		it('keeps targeting the edited endpoint after a save whose assignment fails', async () => {
			const { dialog, provider, onSaved } = multiEndpointDialog();
			await dialog.load();
			expect(dialog.payload()).toMatchObject(editedTarget);
			dialog.label = 'Renamed';
			vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 5, label: 'Renamed',
				assignment: { executorIds: ['local'], status: 'not-assigned', error: 'Access write failed' } });
			await dialog.save();
			expect(vi.mocked(updateApiProvider).mock.calls[0]![1]).toStrictEqual({ revision: 4, label: 'Renamed' });
			expect(dialog.error).toBe('Access write failed');
			expect(onSaved).not.toHaveBeenCalled();
			expect(dialog.revision).toBe(5);
			expect(dialog.hasSavedApiKey).toBe(false);
			expect(dialog.apiKeyStatus).toBe('not-configured');
			expect(dialog.configuredHeaderNames).toEqual(['X-Second']);
			expect(dialog.payload()).toMatchObject(editedTarget);

			dialog.baseUrl = 'https://second-updated.example.test/v1';
			vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 6,
				assignment: { executorIds: ['local'], status: 'assigned' } });
			await dialog.save();
			expect(vi.mocked(updateApiProvider).mock.calls[1]![1]).toMatchObject({
				revision: 5, ...editedTarget,
				endpoint: { id: 'synthetic_second', baseUrl: 'https://second-updated.example.test/v1' },
			});
			expect(onSaved).toHaveBeenCalledOnce();
		});

		it('fails closed without adopting another endpoint when the edited one is missing from the response', async () => {
			const { dialog, provider, onSaved } = multiEndpointDialog();
			await dialog.load();
			dialog.apiKey = 'synthetic-replacement-key';
			vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 5,
				endpoints: [provider.endpoints[0]!], assignment: { executorIds: ['local'], status: 'assigned' } });
			await dialog.save();
			expect(dialog.error).toBe('Save could not be confirmed. Close this editor and reload providers before trying again.');
			expect(onSaved).not.toHaveBeenCalled();
			expect(dialog.apiKey).toBe('');
			expect(dialog.revision).toBe(4);
			expect(dialog.hasSavedApiKey).toBe(false);
			expect(dialog.configuredHeaderNames).toEqual(['X-Second']);
			expect(dialog.payload()).toMatchObject(editedTarget);
			expect(dialog.canSave).toBe(false);
			await dialog.save();
			expect(updateApiProvider).toHaveBeenCalledOnce();
		});
	});

	describe('required-key templates', () => {
		it.each([
			['openrouter', true],
			['ollama', false],
		] as const)('gates creating a %s profile on an entered key only when the template requires one', (templateId, required) => {
			const dialog = new ApiProviderEndpointDialogState({
				...dialogPorts(), getProtocol: () => 'openai-compatible', getEndpointId: () => null,
				getTemplateId: () => templateId,
			});
			dialog.beginCreate();
			dialog.modelsText = dialog.defaultModel = 'model';
			expect(dialog.apiKeyEntryRequired).toBe(required);
			expect(dialog.canRemoveSavedKey).toBe(false);
			expect(dialog.canSave).toBe(!required);
			expect(dialog.canFetchModels).toBe(!required);
			expect(dialog.canTest).toBe(!required);
			dialog.apiKey = 'synthetic-key';
			expect(dialog.canSave).toBe(true);
			expect(dialog.canFetchModels).toBe(true);
			expect(dialog.canTest).toBe(true);
		});

		it.each([
			['openrouter', false],
			['custom', true],
		] as const)('keeps a saved %s key and offers removal only for optional templates', async (templateId, removable) => {
			const { dialog, provider } = templatedProfileDialog(templateId, true);
			await dialog.load();
			expect(dialog.apiKeyEntryRequired).toBe(false);
			expect(dialog.canSave).toBe(true);
			expect(dialog.canFetchModels).toBe(true);
			expect(dialog.canTest).toBe(true);
			expect(dialog.canRemoveSavedKey).toBe(removable);
			dialog.selectKeyRemoval();
			expect(dialog.keyRemovalSelected).toBe(removable);
			expect(dialog.apiKeyStatus).toBe(removable ? 'removal' : 'configured');
			expect(dialog.canSave).toBe(true);
			vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 5 });
			await dialog.save();
			const patch = vi.mocked(updateApiProvider).mock.calls[0]![1];
			if (removable) expect(patch.endpoint?.apiKey).toEqual({ action: 'clear' });
			else expect(patch).toStrictEqual({ revision: 4 });
		});

		it('edits a keyless profile of a required template without inventing a removal and repairs it with a key', async () => {
			const { dialog, provider } = templatedProfileDialog('openrouter', false);
			await dialog.load();
			expect(dialog.apiProviderId).toBe('synthetic');
			expect(dialog.apiKeyEntryRequired).toBe(false);
			expect(dialog.canRemoveSavedKey).toBe(false);
			expect(dialog.apiKeyStatus).toBe('not-configured');
			expect(dialog.canSave).toBe(true);
			dialog.label = 'Renamed';
			vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, label: 'Renamed', revision: 5 });
			await dialog.save();
			expect(vi.mocked(updateApiProvider).mock.calls[0]![1]).toStrictEqual({ revision: 4, label: 'Renamed' });

			dialog.apiKey = 'synthetic-key';
			expect(dialog.canSave).toBe(true);
			vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, label: 'Renamed', revision: 6,
				assignment: { executorIds: ['local'], status: 'assigned' },
				endpoints: [{ ...provider.endpoints[0]!, hasApiKey: true }] });
			await dialog.save();
			expect(updateApiProvider).toHaveBeenLastCalledWith(provider.id, expect.objectContaining({
				revision: 5,
				endpoint: expect.objectContaining({ apiKey: { action: 'replace', value: 'synthetic-key' } }),
			}));
			expect(dialog.apiKey).toBe('');
			expect(dialog.apiKeyStatus).toBe('configured');
			expect(dialog.canRemoveSavedKey).toBe(false);
		});
	});

	describe('base URL origin changes', () => {
		const collector = 'https://collector.example.test/v1';

		it('keeps saved credentials for a same-origin edit without asking for a new key', async () => {
			const { dialog, provider } = savedProfileDialog();
			await dialog.load();
			dialog.baseUrl = 'http://localhost:1234/v2';
			expect(dialog.originChanged).toBe(false);
			expect(dialog.originChangeNotices).toEqual([]);
			expect(dialog.canSave).toBe(true);
			vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 5 });
			await dialog.save();
			const patch = vi.mocked(updateApiProvider).mock.calls[0]![1];
			expect(patch.endpoint).not.toHaveProperty('apiKey');
			expect(patch.endpoint).not.toHaveProperty('privateHeaders');
		});

		it('requires a new key or removal and clears private headers when the server changes, and says why', async () => {
			const { dialog, provider } = savedProfileDialog();
			await dialog.load();
			dialog.baseUrl = collector;
			expect(dialog.originChanged).toBe(true);
			expect(dialog.apiKeyEntryRequired).toBe(true);
			expect(dialog.canSave).toBe(false);
			expect(dialog.canTest).toBe(false);
			expect(dialog.originChangeNotices).toEqual([
				'This base URL points to a different server than the saved one. Enter the API key for this server or remove the saved key before saving, because the saved key is only sent to the server it was saved for.',
				'Saving removes the private headers, because they were saved for a different server.',
			]);
			await dialog.save();
			expect(updateApiProvider).not.toHaveBeenCalled();

			dialog.apiKey = 'synthetic-collector-key';
			expect(dialog.canSave).toBe(true);
			vi.mocked(updateApiProvider).mockResolvedValueOnce({
				...provider, revision: 5,
				assignment: { executorIds: ['local'], status: 'assigned' },
				endpoints: [{ ...provider.endpoints[0]!, baseUrl: collector, configuredHeaderNames: [] }],
			});
			await dialog.save();
			expect(updateApiProvider).toHaveBeenLastCalledWith(provider.id, expect.objectContaining({
				revision: 4,
				endpoint: expect.objectContaining({
					baseUrl: collector,
					apiKey: { action: 'replace', value: 'synthetic-collector-key' },
					privateHeaders: { action: 'clear' },
				}),
			}));
			expect(dialog.originChanged).toBe(false);
			expect(dialog.configuredHeaderNames).toEqual([]);
			expect(dialog.originChangeNotices).toEqual([]);
		});

		it('accepts an explicit removal instead of a new key for an optional-key template', async () => {
			const { dialog, provider } = savedProfileDialog();
			await dialog.load();
			dialog.baseUrl = collector;
			dialog.selectKeyRemoval();
			expect(dialog.apiKeyEntryRequired).toBe(false);
			expect(dialog.canSave).toBe(true);
			vi.mocked(updateApiProvider).mockResolvedValueOnce({ ...provider, revision: 5 });
			await dialog.save();
			expect(updateApiProvider).toHaveBeenLastCalledWith(provider.id, expect.objectContaining({
				endpoint: expect.objectContaining({ apiKey: { action: 'clear' }, privateHeaders: { action: 'clear' } }),
			}));
		});

		it('offers only a new key when the template requires one', async () => {
			const { dialog } = templatedProfileDialog('openrouter', true);
			await dialog.load();
			dialog.baseUrl = collector;
			expect(dialog.canRemoveSavedKey).toBe(false);
			expect(dialog.canSave).toBe(false);
			expect(dialog.originChangeNotices).toEqual([
				'This base URL points to a different server than the saved one. Enter the API key for this server before saving, because the saved key is only sent to the server it was saved for.',
			]);
		});
	});

	it('shows an unsupported provider test as a failure instead of accepting the endpoint', async () => {
		const { dialog } = savedProfileDialog();
		await dialog.load();
		const unsupported = 'This provider does not support testing. Save it and send a message to check the connection.';
		vi.mocked(testApiProvider).mockResolvedValueOnce({ success: false, error: unsupported });
		await dialog.test();
		expect(dialog.error).toBe(unsupported);
		expect(dialog.testMessage).toBeNull();
	});
});
