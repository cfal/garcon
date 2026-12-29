import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ModelCatalogStore, type AgentMetadata } from '$lib/agents/model-catalog-store.svelte';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { ModelSelectorState } from '../model-selector-state.svelte.ts';
import { buildModelSelectorRecents } from '../model-selector-recents';

function metadata(id: string): AgentMetadata {
	return {
		executionPolicy: 'conversation',
		selectionLabel: 'Model', inputFormatByModel: {},
		id, label: id, supportsCompact: false, supportsFork: false, supportsForkAtMessage: false,
		supportsForkWhileRunning: false, supportsUpdateProjectPath: true, supportsSteering: true, supportsSingleQuery: true,
		supportsImages: false, fileAttachmentMimeTypes: [], acceptsApiProviderEndpoints: false,
		supportedProtocols: [], authLoginSupported: false, supportedPermissionModes: ['default'],
		supportedThinkingModes: ['none'], settings: [],
		defaultSettings: { ownerId: id, schemaVersion: 1, values: {} }, defaultModel: 'same',
	};
}

function fixture(remoteAgent = 'sample', executor: 'fixed' | 'select' = 'select', effort?: 'select') {
	const executors = new ExecutorsStore();
	executors.applySnapshot([localExecutor, remoteExecutor]);
	const catalog = new ModelCatalogStore();
	const remote = catalog.forExecutor(remoteExecutor.id);
	catalog.agentMetadata = { sample: metadata('sample') };
	catalog.agentModels = { sample: [{ value: 'same', label: 'Local model' }] };
	remote.agentMetadata = { [remoteAgent]: metadata(remoteAgent) };
	remote.agentModels = { [remoteAgent]: [{ value: 'same', label: 'Worker model' }] };
	vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
	vi.spyOn(remote, 'refreshIfStale').mockResolvedValue();
	const onChange = vi.fn();
	const selector = new ModelSelectorState({
		modelCatalog: catalog, executors, value: { executorId: 'local', agentId: 'sample', model: 'same' },
		mode: { executor, agent: 'select', source: 'select', surface: 'composer', ...(effort ? { effort } : {}) },
		getRecents: (executorId) => buildModelSelectorRecents(catalog.forExecutor(executorId), [
			{ agentId: 'sample', model: 'same', apiProviderId: null, modelEndpointId: null, modelProtocol: null },
			{ executorId: remoteExecutor.id, agentId: remoteAgent, model: 'same', apiProviderId: null, modelEndpointId: null, modelProtocol: null },
		]),
		preferRecentsOnOpen: false, onChange,
		getSelectableAgentIds: (executorId) => catalog.forExecutor(executorId).getSelectableAgents(),
	});
	return { selector, executors, catalog, remote, onChange };
}

describe('model selector executor selection', () => {
	beforeEach(() => localStorage.clear());

	it('only retains the most recent filter result for a stable set of rows', () => {
		const { selector } = fixture();
		selector.query = 'local';
		const first = selector.filteredModelRows;
		expect(selector.filteredModelRows).toBe(first);
		for (let i = 0; i < 32; i += 1) {
			selector.query = `query-${i}`;
			void selector.filteredModelRows;
		}
		selector.query = 'local';
		expect(selector.filteredModelRows).toEqual(first);
		expect(selector.filteredModelRows).not.toBe(first);
	});

	it.each(['local', remoteExecutor.id])(
		'hides executor selection for a Local-only inventory with %s selected',
		(executorId) => {
			const { executors, catalog, onChange } = fixture();
			const selector = new ModelSelectorState({
				modelCatalog: catalog,
				executors,
				value: { executorId, agentId: 'sample', model: 'same' },
				mode: { executor: 'select', agent: 'select', source: 'select', surface: 'settings' },
				getRecents: () => [],
				preferRecentsOnOpen: false,
				onChange,
			});
			expect(selector.showExecutorPicker).toBe(true);
			executors.applySnapshot([localExecutor]);
			expect(selector.showExecutorPicker).toBe(false);
			expect(selector.committedExecutorId).toBe(executorId);
			expect(onChange).not.toHaveBeenCalled();
			executors.applySnapshot([localExecutor, { ...remoteExecutor, availability: 'offline' }]);
			expect(selector.showExecutorPicker).toBe(true);
		},
	);

	it('fixed-executor selection and recents cannot change hosts', async () => {
		const { selector, catalog, onChange } = fixture('sample', 'fixed');
		selector.openDraft();
		expect(selector.showExecutorPicker).toBe(false);
		await selector.selectExecutor(remoteExecutor.id);
		expect(selector.executorId).toBe('local');
		const recent = buildModelSelectorRecents(catalog.forExecutor(remoteExecutor.id), [{
			executorId: remoteExecutor.id, agentId: 'sample', model: 'same', apiProviderId: null, modelEndpointId: null, modelProtocol: null,
		}])[0]!;
		selector.selectRecent(recent);
		expect(onChange).not.toHaveBeenCalled();
	});

	it('keeps executor browsing draft-only and commits the same model name on another executor', async () => {
		const { selector, onChange } = fixture();
		selector.openDraft();
		expect(selector.filteredModelRows.items[0]?.label).toBe('Local model');
		expect(selector.recentOptions.map((recent) => recent.modelLabel)).toEqual(['Local model']);
		await selector.selectExecutor(remoteExecutor.id);
		expect(onChange).not.toHaveBeenCalled();
		expect(selector.committedExecutorId).toBe('local');
		expect(selector.executorId).toBe(remoteExecutor.id);
		expect(selector.triggerTitle).toContain('Local');
		expect(selector.triggerTitle).toContain('Local model');
		expect(selector.filteredModelRows.items[0]?.label).toBe('Worker model');
		expect(selector.recentOptions.map((recent) => recent.modelLabel)).toEqual(['Worker model']);
		selector.selectModel('same');
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ executorId: remoteExecutor.id, agentId: 'sample', model: 'same' }));
	});

	it('uses destination inventory rather than filtering it through the source inventory', async () => {
		const { selector, onChange } = fixture('remote-only');
		selector.openDraft();
		await selector.selectExecutor(remoteExecutor.id);
		expect(selector.selectableAgentIds).toEqual(['remote-only']);
		expect(selector.agentId).toBe('remote-only');
		selector.selectModel('same');
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ executorId: remoteExecutor.id, agentId: 'remote-only' }));
	});

	it('retains the preferred agent when an empty first refresh is followed by a populated catalog', async () => {
		const { selector, remote } = fixture();
		selector.openDraft();
		remote.agentMetadata = {};
		remote.agentModels = {};
		await selector.selectExecutor(remoteExecutor.id);
		expect(selector.agentId).toBe('sample');
		vi.mocked(remote.refreshIfStale).mockImplementationOnce(async () => {
			remote.agentMetadata = { sample: metadata('sample') };
			remote.agentModels = { sample: [{ value: 'same', label: 'Recovered worker model' }] };
			remote.lastValidatedAt = Date.now();
			remote.version += 1;
		});
		await remote.refreshIfStale();
		expect(selector.agentId).toBe('sample');
		expect(selector.filteredModelRows.items.map(row => row.label)).toContain('Recovered worker model');
	});

	it('clears a disappearing agent and its pending model during refresh reconciliation', async () => {
		const { selector, remote, onChange } = fixture('sample', 'select', 'select');
		selector.openDraft();
		const response = Promise.withResolvers<void>();
		remote.agentMetadata = {
			sample: metadata('sample'),
			other: { ...metadata('other'), supportedThinkingModes: ['none', 'high'] },
		};
		remote.agentModels = {
			sample: [{ value: 'same', label: 'Worker model' }],
			other: [{ value: 'other', label: 'Other model' }],
		};
		vi.mocked(remote.refreshIfStale).mockReturnValue(response.promise);
		const pending = selector.selectExecutor(remoteExecutor.id);
		selector.selectAgent('other');
		selector.selectModel('other');
		remote.agentMetadata = { sample: metadata('sample') };
		remote.agentModels = { sample: [{ value: 'same', label: 'Worker model' }] };
		remote.version += 1;
		response.resolve();
		await pending;
		expect(selector.agentId).toBe('sample');
		expect(selector.currentModelValue).toBe('');
		expect(selector.filteredModelRows.items.map(row => row.label)).toContain('Worker model');
		selector.commitAndClose();
		expect(onChange).not.toHaveBeenCalled();
	});

	it('preserves the active row across an unchanged warm executor refresh', async () => {
		const { selector, remote, onChange } = fixture();
		selector.openDraft();
		remote.agentMetadata = { sample: metadata('sample') };
		remote.agentModels = {
			sample: [
				{ value: 'same', label: 'Worker model 0' },
				{ value: 'second', label: 'Worker model 1' },
			],
		};
		remote.lastValidatedAt = Date.now();
		const response = Promise.withResolvers<void>();
		vi.mocked(remote.refreshIfStale).mockReturnValue(response.promise);
		const pending = selector.selectExecutor(remoteExecutor.id);
		selector.handleModelKeydown(new KeyboardEvent('keydown', { key: 'ArrowDown' }), 6);
		expect(selector.activeModelIndex).toBe(1);
		response.resolve();
		await pending;
		expect(selector.activeModelIndex).toBe(1);
		selector.handleModelKeydown(new KeyboardEvent('keydown', { key: 'Enter' }), 6);
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({
			executorId: remoteExecutor.id, agentId: 'sample', model: 'second',
		}));
	});

	it.each([
		{ name: 'shifts the highlighted model', initial: ['A', 'B', 'C'], replacement: ['B', 'C'], expected: 'B' },
		{ name: 'shrinks the highlighted model list', initial: ['A', 'B'], replacement: ['B'], expected: 'B' },
	])('remaps the active row by value when a warm refresh $name', async ({ initial, replacement, expected }) => {
		const { selector, remote, onChange } = fixture();
		selector.openDraft();
		remote.agentMetadata = { sample: metadata('sample') };
		remote.agentModels = {
			sample: initial.map(value => ({ value, label: value })),
		};
		remote.lastValidatedAt = Date.now();
		const response = Promise.withResolvers<void>();
		vi.mocked(remote.refreshIfStale).mockReturnValue(response.promise);
		const pending = selector.selectExecutor(remoteExecutor.id);
		selector.handleModelKeydown(new KeyboardEvent('keydown', { key: 'ArrowDown' }), 6);
		expect(selector.activeModelIndex).toBe(1);
		remote.agentModels = { sample: replacement.map(value => ({ value, label: value })) };
		remote.version += 1;
		response.resolve();
		await pending;
		expect(selector.activeModelIndex).toBe(0);
		selector.handleModelKeydown(new KeyboardEvent('keydown', { key: 'Enter' }), 6);
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({
			executorId: remoteExecutor.id, agentId: 'sample', model: expected,
		}));
	});

	it('discards a pending executor selection on close and rejects offline commits', async () => {
		const { selector, executors, remote, onChange } = fixture();
		selector.openDraft();
		const response = Promise.withResolvers<void>();
		vi.mocked(remote.refreshIfStale).mockReturnValue(response.promise);
		const pending = selector.selectExecutor(remoteExecutor.id);
		selector.discardAndClose();
		response.resolve();
		await pending;
		expect(selector.executorId).toBe('local');
		expect(onChange).not.toHaveBeenCalled();
		selector.openDraft();
		await selector.selectExecutor(remoteExecutor.id);
		executors.applySnapshot([localExecutor, { ...remoteExecutor, availability: 'offline' }]);
		selector.selectModel('same');
		expect(onChange).not.toHaveBeenCalled();
	});
});
