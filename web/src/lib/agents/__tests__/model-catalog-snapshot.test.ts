import { afterEach, beforeEach, expect, it } from 'vitest';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import {
	clearPersistedCatalogs,
	emptySnapshot,
	parseCatalogResponse,
	persist,
	readExecutorSnapshots,
	readPersisted,
	writeExecutorSnapshots,
} from '../model-catalog-snapshot';

const agent = {
	id: 'sample',
	executionPolicy: 'conversation',
	selectionLabel: 'Model',
	inputFormatByModel: {},
};
const local = { ...emptySnapshot(), instanceId: 'local-instance', etag: 'one' };
const remote = { ...emptySnapshot(), instanceId: 'worker-instance', etag: 'two' };

beforeEach(clearPersistedCatalogs);
afterEach(clearPersistedCatalogs);

it('distinguishes an empty inventory from a missing inventory', () => {
	expect(parseCatalogResponse({ catalog: {} })).toBeNull();
	expect(parseCatalogResponse({ catalog: { agents: [] } })).toEqual({
		agentModels: {},
		agentMetadata: {},
		apiProviderCatalog: [],
	});
});

it('rejects an entire response if one recognized agent lacks execution metadata', () => {
	const agents = [agent, { id: 'another' }];
	expect(parseCatalogResponse({ catalog: { agents } })).toBeNull();
});

it('drops foreign defaults and invalid model entries without losing explicit false capabilities', () => {
	const agents = [
		{
			...agent,
			defaultSettings: { ownerId: 'other', schemaVersion: 1, values: { mode: 'fast' } },
			supportedProtocols: ['unsupported', 'anthropic-messages'],
			models: [null, { label: 'missing value' }, { label: 'A', value: 'a', supportsImages: false }],
		},
	];
	const parsed = parseCatalogResponse({ catalog: { agents } });
	expect(parsed?.agentMetadata.sample).toMatchObject({
		defaultSettings: { ownerId: 'sample', values: {} },
		supportedProtocols: ['anthropic-messages'],
	});
	expect(parsed?.agentModels.sample).toEqual([{ value: 'a', label: 'A', supportsImages: false }]);
});

it('keeps only safe positive provider revisions with a usable endpoint', () => {
	const endpoint = {
		id: 'text',
		protocol: 'openai-compatible',
		baseUrl: 'https://example.invalid',
		defaultModel: 'a',
		supportsImages: false,
		hasApiKey: true,
	};
	const provider = {
		id: 'provider',
		label: 'Example',
		revision: 1,
		createdAt: '',
		updatedAt: '',
		endpoints: [endpoint, { ...endpoint, protocol: 'other' }],
	};
	const apiProviders = [
		provider,
		{ ...provider, revision: 0 },
		{ ...provider, revision: 1.5 },
		{ ...provider, revision: Number.MAX_SAFE_INTEGER + 1 },
		{ ...provider, endpoints: [null] },
	];
	const parsed = parseCatalogResponse({ catalog: { agents: [], apiProviders } });
	expect(parsed?.apiProviderCatalog).toMatchObject([{ revision: 1, endpoints: [endpoint] }]);
});

it.each(['local', 'worker'])(
	'rejects a different owner on %s without evicting the original',
	(id) => {
		persist(id, remote, 'alice');
		expect(readPersisted(id, 'bob')).toEqual(emptySnapshot());
		expect(readPersisted(id, 'alice')).toEqual(remote);
	},
);

it('isolates corrupt local storage from the remote inventory and vice versa', () => {
	writeExecutorSnapshots('alice', { worker: remote });
	localStorage.setItem(LOCAL_STORAGE_KEYS.modelCatalog, '{');
	expect(readPersisted('local', 'alice')).toEqual(emptySnapshot());
	expect(readPersisted('worker', 'alice')).toEqual(remote);
	persist('local', local, 'alice');
	localStorage.setItem(LOCAL_STORAGE_KEYS.modelCatalogExecutors, '{');
	expect(readExecutorSnapshots('alice')).toEqual({});
	expect(readPersisted('local', 'alice')).toEqual(local);
});

it('treats inherited object names as absent unless explicitly persisted', () => {
	expect(readPersisted('constructor', 'alice')).toEqual(emptySnapshot());
	persist('constructor', remote, 'alice');
	persist('worker', local, 'alice');
	expect(readPersisted('constructor', 'alice')).toEqual(remote);
	expect(readPersisted('worker', 'alice')).toEqual(local);
});

it('uses fetch time when validation time is absent and clears both inventories', () => {
	persist('local', { ...local, lastFetchedAt: 42 }, 'alice');
	persist('worker', remote, 'alice');
	expect(readPersisted('local', 'alice').lastValidatedAt).toBe(42);
	clearPersistedCatalogs();
	expect(readPersisted('local', 'alice')).toEqual(emptySnapshot());
	expect(readExecutorSnapshots('alice')).toEqual({});
});

it.each(['local', 'worker'])('retains reconnect freshness independently on %s', id => {
	const snapshot = { ...remote, reconnectStale: true };
	persist(id, snapshot, 'alice');
	expect(readPersisted(id, 'alice')).toEqual(snapshot);
});
