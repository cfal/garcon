import { expect, it } from 'vitest';
import {
	changeIntent,
	permissionDestination,
	permissionSource,
} from '../permission-review.svelte.js';

const chat = {
	id: 'chat',
	agentOwnershipEpoch: 'epoch',
	agentId: 'first',
	projectPath: '/before',
	model: 'one',
	permissionMode: 'manualBypass' as const,
};

it('retains the original route across an optimistic model patch and fences provider changes', () => {
	const patch = {
		apiProviderId: 'provider',
		modelEndpointId: 'endpoint',
		modelProtocol: 'openai-compatible' as const,
		model: 'two',
	};
	let revision = 1;
	const intent = changeIntent(
		'settings',
		chat,
		patch,
		() => ({
			isValidated: true,
			selectionFor: () => patch,
			apiProviderCatalog: [{ id: 'provider', revision }],
		}),
		() => ({ ...chat, ...patch }),
	);
	expect(intent?.expected.source.model).toBe('one');
	expect(intent?.expected.target.providerRevision).toBe(1);
	expect(intent?.current()).toBe(true);
	revision++;
	expect(intent?.current()).toBe(false);
});

it('keeps the project source until commit and rejects a changed source mode', () => {
	let current = true;
	const intent = changeIntent('project', chat, { projectPath: '/after' }, undefined, () =>
		current ? chat : { ...chat, permissionMode: 'default' },
	);
	expect(intent?.expected.requestId).toBeNull();
	expect(intent?.expected.target.projectPath).toBe('/after');
	expect(intent?.current()).toBe(true);
	current = false;
	expect(intent?.current()).toBe(false);
});

it('restricts deliberate selection to the displayed permission-only change and provider revision', () => {
	const selected = {
		...chat,
		apiProviderId: 'provider',
		modelEndpointId: 'endpoint',
		modelProtocol: 'openai-compatible' as const,
	};
	const patch = { permissionMode: 'bypassPermissions' as const };
	let revision = 1;
	const catalog = () => ({
		isValidated: true,
		selectionFor: () => selected,
		apiProviderCatalog: [{ id: 'provider', revision }],
	});
	const current = () => ({ ...selected, ...patch });
	const intent = changeIntent('permission', selected, patch, catalog, current);
	expect(intent?.deliberate).toBe(true);
	expect(intent?.expected.operation).toBe('settings');
	expect(intent?.current()).toBe(true);
	expect(
		changeIntent('permission', selected, { ...patch, modelEndpointId: 'other' }, catalog, current),
	).toBeNull();
	revision++;
	expect(intent?.current()).toBe(false);
});

it('requires the exact provider route in a validated destination catalog', () => {
	const selection = {
		...chat,
		apiProviderId: 'provider',
		modelEndpointId: 'endpoint',
		modelProtocol: 'openai-compatible' as const,
	};
	const catalog = { isValidated: true, apiProviderCatalog: [{ id: 'provider', revision: 8 }] };
	for (const route of [
		null,
		{ ...selection, model: 'other' },
		{ ...selection, modelEndpointId: 'other' },
		{ ...selection, apiProviderId: 'other' },
		{ ...selection, modelProtocol: 'anthropic-messages' as const },
	]) {
		expect(
			permissionDestination(selection, () => ({ ...catalog, selectionFor: () => route })),
		).toBeNull();
	}
	const offline = () => ({ ...catalog, isValidated: false, selectionFor: () => selection });
	expect(permissionDestination(selection, offline)).toBeNull();
	expect(permissionSource(selection, offline)?.providerRevision).toBeNull();
});

it('normalizes an empty stored model and rejects missing data or empty API targets', () => {
	const empty = { ...chat, model: null };
	expect(permissionSource(empty)?.model).toBe('');
	expect(permissionSource({ ...chat, model: undefined })).toBeNull();
	const route = {
		...empty,
		apiProviderId: 'provider',
		modelEndpointId: 'endpoint',
		modelProtocol: 'openai-compatible' as const,
	};
	const catalog = () => ({ isValidated: true, apiProviderCatalog: [], selectionFor: () => null });
	expect(permissionDestination(route, catalog)).toBeNull();
	const saved = { ...route, permissionMode: 'default' as const };
	expect(
		changeIntent('project', saved, { projectPath: '/new' }, catalog, () => saved)?.current(),
	).toBe(true);
	expect(changeIntent('project', route, { projectPath: '/new' }, catalog, () => route)).toBeNull();
});

it.each([true, false])('retains the outgoing model when provider assignment is %s', (assigned) => {
	const previous = {
		...chat,
		apiProviderId: 'old',
		modelEndpointId: 'endpoint',
		modelProtocol: 'openai-compatible' as const,
	};
	const patch = { model: 'new', apiProviderId: null, modelEndpointId: null, modelProtocol: null };
	const catalog = () => ({
		isValidated: true,
		apiProviderCatalog: assigned ? [{ id: 'old', revision: 2 }] : [],
		selectionFor: () => null,
	});
	const intent = changeIntent('settings', previous, patch, catalog, () => ({
		...previous,
		...patch,
	}));
	expect(intent?.unavailableSource).toBe(!assigned);
	expect(intent?.expected.source.providerRevision).toBe(assigned ? 2 : null);
	expect(intent?.current()).toBe(true);
});
