import { expect, it, vi } from 'vitest';
import { roleModelAvailable, roleModelSelection } from '../workflow-role-model.js';

const selection = {
	kind: 'model',
	executorId: 'remote',
	agentId: 'agent',
	model: 'example',
	apiProviderId: 'provider',
	modelEndpointId: 'endpoint',
	thinkingMode: 'high',
} as const;

it('keeps the selected route and rejects results from a previous executor', () => {
	const change = {
		...selection,
		executorId: 'remote',
		modelValue: 'endpoint:example',
		modelProtocol: null,
	};
	expect(roleModelSelection(change, 'remote')).toEqual(selection);
	expect(roleModelSelection(change, 'other')).toBeUndefined();
});

it('checks the constrained agent, exact endpoint and provider without substitution', () => {
	const getModelForSelection = vi.fn(() => ({
		value: 'endpoint:example',
		label: 'Example',
		apiProviderId: 'provider',
	}));
	const catalog = { getModelForSelection };
	expect(roleModelAvailable(catalog, ['other'], selection)).toBe(false);
	expect(roleModelAvailable(catalog, ['agent'], selection)).toBe(true);
	expect(getModelForSelection).toHaveBeenCalledWith('agent', 'example', 'endpoint');
	expect(roleModelAvailable(catalog, ['agent'], { ...selection, apiProviderId: 'other' })).toBe(
		false,
	);
	expect(roleModelAvailable({ getModelForSelection: () => null }, ['agent'], selection)).toBe(
		false,
	);
});

it('resolves named routes through the selected endpoint when the model omits its provider', () => {
	const model = {
		value: 'endpoint:example',
		rawModel: 'example',
		label: 'Example',
		endpointId: 'endpoint',
	};
	const catalog = {
		getModelForSelection: () => model,
		findEndpoint: (id: string) => (id === 'endpoint' ? { apiProvider: { id: 'provider' } } : null),
	};
	const change = {
		...selection,
		executorId: 'remote',
		modelValue: model.value,
		modelProtocol: null,
		apiProviderId: null,
	};
	expect(roleModelSelection(change, 'remote', catalog)).toEqual(selection);
	expect(roleModelAvailable(catalog, ['agent'], selection)).toBe(true);
	expect(roleModelAvailable(catalog, ['agent'], { ...selection, apiProviderId: 'other' })).toBe(
		false,
	);
	const stale = { ...catalog, findEndpoint: () => null };
	expect(roleModelSelection(change, 'remote', stale)).toBeUndefined();
	expect(roleModelAvailable(stale, ['agent'], selection)).toBe(false);
});

it('matches provider-only routes by provider and raw model without replacing explicit endpoints', () => {
	const catalog = {
		getModelForSelection: () => null,
		getModels: () => [
			{
				value: 'endpoint:example',
				label: 'Example',
				rawModel: 'example',
				apiProviderId: 'provider',
				endpointId: 'endpoint',
			},
		],
	};
	const route = { ...selection, modelEndpointId: null };
	expect(roleModelAvailable(catalog, ['agent'], route)).toBe(true);
	expect(roleModelAvailable(catalog, ['agent'], { ...route, model: 'missing' })).toBe(false);
	expect(roleModelAvailable(catalog, ['agent'], { ...route, apiProviderId: 'other' })).toBe(false);
	expect(roleModelAvailable(catalog, ['agent'], { ...route, modelEndpointId: 'other' })).toBe(
		false,
	);
	expect(roleModelAvailable(catalog, ['agent'], { ...route, apiProviderId: null })).toBe(false);
});

it('rejects Shell and unsupported reasoning effort even when the model route exists', () => {
	const catalog = {
		getThinkingModes: () => ['none'] as const,
		getModelForSelection: () => ({ value: 'example', label: 'Example', apiProviderId: 'provider' }),
	};
	expect(roleModelAvailable(catalog, ['agent'], selection)).toBe(false);
	expect(
		roleModelAvailable(catalog, ['shell'], { ...selection, agentId: 'shell', thinkingMode: null }),
	).toBe(false);
});
