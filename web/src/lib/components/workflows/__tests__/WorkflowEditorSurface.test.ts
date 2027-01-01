import { remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
import { CATALOG_INSTANCE_HEADER } from '$shared/model-catalog';
import * as modelApi from '$lib/api/model-catalog.js';
import { nativeCatalogAgent } from '../../../../test/model-catalog';
import { workflowSnippet } from '$lib/workflows/source/workflow-source-snippets.js';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
import type { WorkflowSimulateRequest, WorkflowValidateRequest } from '$shared/workflow-types';
import {
	pendingDecision,
	reviewLoopTrace,
	simulateResponse,
} from '$lib/workflows/__tests__/workflow-fixtures.js';
import { stubNarrowLayout } from './workflow-narrow-layout-stub.js';

const scrollRegions = vi.hoisted(() => ({ registered: 0, released: 0 }));
vi.mock('$lib/workspace/workspace-scroll-region.js', () => ({
	registerNativeWorkspaceScrollRegion: () => {
		scrollRegions.registered += 1;
		return () => {
			scrollRegions.released += 1;
		};
	},
}));
vi.mock('../WorkflowRunDefaults.svelte', async () => ({
	default: (await import('./WorkflowEditorRunDefaultsStub.svelte')).default,
}));
import { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { SurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
import { WORKFLOW_MAX_BUNDLE_BYTES } from '$shared/workflow-types';
import { workflowDraftStorageKey } from '$lib/utils/local-persistence.js';
import {
	browserWorkflowDraftStorage,
	parsePersistedWorkflowDraft,
	type WorkflowDraftStorage,
} from '$lib/workflows/drafts/workflow-draft-storage.js';
import { memoryRunReceiptStorage } from '$lib/workflows/runs/workflow-run-receipts.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import { validateResponse, SYNTHETIC_DIGEST } from '$lib/workflows/__tests__/workflow-fixtures.js';
import { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import { workflowEditorSurface } from '$lib/workspace/surface-types.js';
import WorkflowEditorSurfaceTestHost from './WorkflowEditorSurfaceTestHost.svelte';

afterEach(cleanup);

function workspace(
	loadEditorRuntime: () => Promise<
		typeof import('$lib/workflows/source/workflow-editor-runtime.js')
	> = () => import('$lib/workflows/source/workflow-editor-runtime.js'),
	storage?: WorkflowDraftStorage,
	overrides: Partial<ConstructorParameters<typeof WorkflowWorkspace>[0]> = {},
): WorkflowWorkspace {
	const drafts = new Map<string, string>();
	const draftStorage: WorkflowDraftStorage = storage ?? {
		read: (id) => parsePersistedWorkflowDraft(id, drafts.get(id) ?? null),
		write: (draft) => {
			drafts.set(draft.draftId, JSON.stringify(draft));
			return 'saved';
		},
		remove: (id) => drafts.delete(id),
		removeAll: () => drafts.clear(),
	};
	const never = () => new Promise<never>(() => undefined);
	const result = new WorkflowWorkspace({
		validate: never,
		simulate: never,
		loadEditorRuntime,
		draftStorage,
		runViewStorage: {
			read: () => null,
			write: () => undefined,
			remove: () => undefined,
			removeAll: () => undefined,
		},
		receiptStorage: new MemoryIntentReceiptStorage(),
		runReceiptStorage: memoryRunReceiptStorage(),
		runApi: {
			getRun: never,
			getBundle: never,
			decide: never,
			addItem: never,
			addOperation: never,
			stop: never,
			retry: never,
			abandon: never,
			archive: never,
			previewBudget: never,
			extendBudget: never,
		},
		editorSettings: () => ({ wordWrap: false, showLineNumbers: true, fontSize: 12 }),
		...overrides,
	});
	result.setOwner('owner');
	return result;
}

beforeAll(async () => {
	await import('$lib/workflows/source/workflow-editor-runtime.js');
});

describe('WorkflowEditorSurface', () => {
	it('inserts editable Python at the caret and undoes it in one step', async () => {
		const workflows = workspace();
		const draft = workflows.createDraft();
		const original = draft.source.content;
		const bridge = new SurfaceFrameBridge();
		render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings: createLocalSettingsStore(),
			bridge,
			draftId: draft.id,
		});
		await waitFor(() => expect(draft.editor?.isAttached).toBe(true), { timeout: 3000 });
		expect(draft.editor?.insertAtSelection(workflowSnippet('agent') + '\n')).toBe(true);
		expect(draft.source.content).toBe(
			`step = await wf.start_chat_blocking("Write a summary.")\n${original}`,
		);
		expect(draft.editor?.run('undo')).toBe(true);
		expect(draft.source.content).toBe(original);
		workflows.destroy();
	});

	it('keeps the source editor keyboard save local to this device', async () => {
		const publishDefinition = vi.fn(async () => {
			throw new Error('Synthetic workspace save must not run');
		});
		const workflows = workspace(undefined, undefined, {
			validate: async (request) => validateResponse({ draftRevision: request.draftRevision }),
			publishDefinition,
		});
		const draft = workflows.createDraft();
		draft.setTitle('Synthetic draft');
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings: createLocalSettingsStore(),
			bridge: new SurfaceFrameBridge(),
			draftId: draft.id,
		});
		await waitFor(() => expect(draft.editor?.isAttached).toBe(true), { timeout: 3000 });
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		const persist = vi.spyOn(draft, 'persistNow');
		const saveDefinition = vi.spyOn(draft, 'saveDefinition');
		const content = rendered.container.querySelector('.cm-content');
		if (!content) throw new Error('missing editor content');
		draft.editor?.focus();
		await fireEvent.keyDown(content, { key: 's', code: 'KeyS', keyCode: 83, ctrlKey: true });
		await waitFor(() => expect(persist).toHaveBeenCalled());
		expect(saveDefinition).not.toHaveBeenCalled();
		expect(publishDefinition).not.toHaveBeenCalled();
		workflows.destroy();
	});

	it.each([true, false])(
		'attaches the source editor through the frame bridge (activate first: %s)',
		async (activateFirst) => {
			const workflows = workspace();
			const draft = workflows.createDraft();
			const bridge = new SurfaceFrameBridge();
			if (activateFirst) await bridge.activate(false);
			const rendered = render(WorkflowEditorSurfaceTestHost, {
				workflows,
				settings: createLocalSettingsStore(),
				bridge,
				draftId: draft.id,
			});
			const detach = vi.spyOn(CompositeRendererProvider.prototype, 'detach');
			if (!activateFirst) await bridge.activate(false);
			await waitFor(() => expect(rendered.container.querySelector('.cm-content')).not.toBeNull(), {
				timeout: 3000,
			});
			await new Promise((resolve) => setTimeout(resolve, 50));
			expect(detach).not.toHaveBeenCalled();
			expect(draft.editor?.isAttached).toBe(true);
			bridge.deactivate();
			expect(detach).toHaveBeenCalledTimes(1);
			detach.mockRestore();
			expect(draft.editor?.isAttached).toBe(false);
			workflows.destroy();
		},
	);
});

describe('workflow draft browser storage', () => {
	afterEach(() => localStorage.clear());

	it('isolates Python draft reads, writes and cleanup from previously stored drafts', () => {
		const storage = browserWorkflowDraftStorage;
		const workflows = workspace(undefined, storage);
		const draft = workflows.createDraft();
		workflows.persistAll();
		const saved = storage.read(draft.id);
		if (!saved) throw new Error('Expected a saved draft');
		workflows.destroy();
		const priorKey = 'workflow_draft_v1_' + draft.id;
		const priorValue = JSON.stringify({ ...saved, title: 'Previous draft' });
		storage.remove(draft.id);
		localStorage.setItem(priorKey, priorValue);
		expect(storage.listIds?.()).toEqual([]);
		expect(storage.read(draft.id)).toBeNull();
		expect(storage.write(saved, null)).toBe('saved');
		expect(storage.read(draft.id)).toEqual(saved);
		expect(localStorage.getItem(priorKey)).toBe(priorValue);
		storage.removeAll();
		expect(storage.read(draft.id)).toBeNull();
		expect(localStorage.getItem(priorKey)).toBe(priorValue);
	});

	it('does not write from a stale unedited tab on close', () => {
		const first = workspace(undefined, browserWorkflowDraftStorage);
		const second = workspace(undefined, browserWorkflowDraftStorage);
		const draft = first.createDraft();
		const surface = workflowEditorSurface(draft.id);
		second.restoreSurfaces([surface]);
		expect(second.draft(draft.id)?.source.content).toBe(draft.source.content);
		draft.source.replaceContent('latest = True');
		first.persistAll();
		const key = workflowDraftStorageKey(draft.id);
		const latest = localStorage.getItem(key);
		const write = vi.spyOn(Storage.prototype, 'setItem');
		try {
			expect(second.needsCloseConfirmation(surface)).toBe(false);
			second.disposeSurface(surface);
			expect(write).not.toHaveBeenCalled();
		} finally {
			write.mockRestore();
		}
		expect(localStorage.getItem(key)).toBe(latest);
		expect(browserWorkflowDraftStorage.read(draft.id)?.content).toBe('latest = True');
		first.destroy();
		second.destroy();
	});

	it('keeps conflicting edits in both tabs and permits an explicit independent copy', () => {
		const first = workspace(undefined, browserWorkflowDraftStorage);
		const second = workspace(undefined, browserWorkflowDraftStorage);
		const draft = first.createDraft();
		const surface = workflowEditorSurface(draft.id);
		const stale = second.openDraft(draft.id)!;
		draft.scenario.setInput('topic', 'first tab');
		first.persistAll();
		stale.source.replaceContent('other = True');
		expect(second.needsCloseConfirmation(surface)).toBe(true);
		expect(stale.persistResult).toBe('conflict');
		expect(stale.source.content).toBe('other = True');
		const copy = second.duplicateDraft(draft.id)!;
		expect(browserWorkflowDraftStorage.read(copy.id)?.content).toBe(stale.source.content);
		second.disposeSurface(surface);
		expect(browserWorkflowDraftStorage.read(draft.id)?.scenario.inputs.topic).toBe('first tab');
		expect(browserWorkflowDraftStorage.read(draft.id)?.content).toBe(draft.source.content);
		first.destroy();
		second.destroy();
	});

	it('preserves the last restorable draft and asks before closing a MAX+1 edit', () => {
		const workflows = workspace(undefined, browserWorkflowDraftStorage);
		const draft = workflows.createDraft();
		const latest = 'x'.repeat(WORKFLOW_MAX_BUNDLE_BYTES);
		draft.source.replaceContent(latest);
		workflows.persistAll();
		expect(draft.persistFailed).toBe(false);
		expect(browserWorkflowDraftStorage.read(draft.id)?.content.length).toBe(
			WORKFLOW_MAX_BUNDLE_BYTES,
		);
		draft.source.replaceContent(`${latest}x`);
		const surface = workflowEditorSurface(draft.id);
		expect(workflows.needsCloseConfirmation(surface)).toBe(true);
		expect(draft.persistResult).toBe('failed');
		workflows.disposeSurface(surface);
		expect(browserWorkflowDraftStorage.read(draft.id)?.content).toBe(latest);
		workflows.destroy();
	});
});

describe('WorkflowEditorSurface restored presentation', () => {
	it('attaches a visible restored editor even when the frame bridge is never activated', async () => {
		const workflows = workspace();
		const draft = workflows.createDraft();
		const bridge = new SurfaceFrameBridge();
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings: createLocalSettingsStore(),
			bridge,
			draftId: draft.id,
		});
		await waitFor(() => expect(rendered.container.querySelector('.cm-content')).not.toBeNull(), {
			timeout: 3000,
		});
		expect(draft.editor?.isAttached).toBe(true);
		expect(bridge.active).toBe(true);
		expect(bridge.focusPrimary()).toBe(true);
		await waitFor(() =>
			expect(rendered.container.querySelector('.cm-editor')?.contains(document.activeElement)).toBe(
				true,
			),
		);
		workflows.destroy();
	});

	it('keeps a hidden restored editor detached', async () => {
		const workflows = workspace();
		const draft = workflows.createDraft();
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings: createLocalSettingsStore(),
			bridge: new SurfaceFrameBridge(),
			draftId: draft.id,
			visible: false,
		});
		await new Promise((resolve) => setTimeout(resolve, 100));
		expect(rendered.container.querySelector('.cm-content')).toBeNull();
		expect(draft.editor?.isAttached ?? false).toBe(false);
		workflows.destroy();
	});
});

describe('WorkflowEditorSurface occlusion', () => {
	it('does not attach a late editor while occluded and attaches with focus when shown again', async () => {
		const runtime =
			Promise.withResolvers<typeof import('$lib/workflows/source/workflow-editor-runtime.js')>();
		const workflows = workspace(() => runtime.promise);
		const draft = workflows.createDraft();
		const bridge = new SurfaceFrameBridge();
		const settings = createLocalSettingsStore();
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings,
			bridge,
			draftId: draft.id,
		});
		await waitFor(() => expect(bridge.active).toBe(true));
		await rendered.rerender({ workflows, settings, bridge, draftId: draft.id, visible: false });
		expect(bridge.active).toBe(false);
		runtime.resolve(await import('$lib/workflows/source/workflow-editor-runtime.js'));
		await waitFor(() => expect(draft.editor).not.toBeNull());
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(draft.editor?.isAttached).toBe(false);
		expect(rendered.container.querySelector('.cm-editor')).toBeNull();
		await rendered.rerender({ workflows, settings, bridge, draftId: draft.id, visible: true });
		await waitFor(() => expect(draft.editor?.isAttached).toBe(true));
		expect(bridge.focusPrimary()).toBe(true);
		await waitFor(() =>
			expect(rendered.container.querySelector('.cm-editor')?.contains(document.activeElement)).toBe(
				true,
			),
		);
		workflows.destroy();
	});

	it('detaches the editor and releases its scroll region exactly once when occluded', async () => {
		const workflows = workspace();
		const draft = workflows.createDraft();
		const bridge = new SurfaceFrameBridge();
		const settings = createLocalSettingsStore();
		const before = { ...scrollRegions };
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings,
			bridge,
			draftId: draft.id,
		});
		await waitFor(() => expect(draft.editor?.isAttached).toBe(true));
		expect(scrollRegions.registered - before.registered).toBe(1);
		await rendered.rerender({ workflows, settings, bridge, draftId: draft.id, visible: false });
		expect(draft.editor?.isAttached).toBe(false);
		expect(scrollRegions.released - before.released).toBe(1);
		rendered.unmount();
		expect(scrollRegions.released - before.released).toBe(1);
		workflows.destroy();
	});

	it('does not reattach a late editor load after a renderer transfer', async () => {
		const runtime =
			Promise.withResolvers<typeof import('$lib/workflows/source/workflow-editor-runtime.js')>();
		const workflows = workspace(() => runtime.promise);
		const draft = workflows.createDraft();
		const bridge = new SurfaceFrameBridge();
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings: createLocalSettingsStore(),
			bridge,
			draftId: draft.id,
		});
		await waitFor(() => expect(bridge.active).toBe(true));
		draft.view.prepareRendererTransfer();
		runtime.resolve(await import('$lib/workflows/source/workflow-editor-runtime.js'));
		await waitFor(() => expect(draft.editor).not.toBeNull());
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(draft.editor?.isAttached).toBe(false);
		rendered.unmount();
		workflows.destroy();
	});
});

describe('WorkflowEditorSurface authoring layout', () => {
	afterEach(() => {
		vi.restoreAllMocks();
	});

	const resolving = {
		validate: async (request: WorkflowValidateRequest) =>
			validateResponse({ draftRevision: request.draftRevision }),
		simulate: async (request: WorkflowSimulateRequest) =>
			simulateResponse({ draftRevision: request.draftRevision }),
	};
	const pane = (container: HTMLElement, name: 'source' | 'simulation') =>
		container.querySelector<HTMLElement>(`[data-workflow-editor-pane="${name}"]`);

	function surfaceOptions(
		workflows: WorkflowWorkspace,
		draft: WorkflowDraftSession,
		extra: { presentation?: 'window-main' | 'mobile'; heading?: 'inline' | 'external' } = {},
	) {
		return {
			workflows,
			settings: createLocalSettingsStore(),
			bridge: new SurfaceFrameBridge(),
			draftId: draft.id,
			...extra,
		};
	}

	async function openEditor(
		workflows: WorkflowWorkspace,
		draft: WorkflowDraftSession,
		extra: { presentation?: 'window-main' | 'mobile'; heading?: 'inline' | 'external' } = {},
	) {
		const rendered = render(WorkflowEditorSurfaceTestHost, surfaceOptions(workflows, draft, extra));
		await waitFor(() => expect(draft.editor?.isAttached).toBe(true), { timeout: 3000 });
		return rendered;
	}

	async function showSimulation(rendered: { container: HTMLElement }, draft: WorkflowDraftSession) {
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		await fireEvent.click(screen.getByRole('tab', { name: 'Simulate' }));
		const simulate = rendered.container.querySelector<HTMLElement>('[data-workflow-simulate]');
		if (!simulate) throw new Error('missing simulate action');
		await fireEvent.click(simulate);
		await waitFor(() => expect(draft.simulation.result).not.toBeNull());
		return rendered.container.querySelector<HTMLElement>('[data-workflow-simulation]')!;
	}

	const simulationLayouts = {
		stacked: {
			layout: 'stacked',
			column: true,
			boardStacked: true,
			boardFlex: '',
			controlsTopBorder: true,
			splitter: false,
		},
		split: {
			layout: 'split',
			column: false,
			boardStacked: false,
			boardFlex: '0 1 50%',
			controlsTopBorder: false,
			splitter: true,
		},
	} as const;

	function simulationLayout(simulation: HTMLElement) {
		const board = simulation.querySelector<HTMLElement>('[data-workflow-simulation-graph]')!;
		const controls = simulation.querySelector<HTMLElement>('[data-workflow-simulation-controls]')!;
		return {
			layout: simulation.dataset.workflowSimulationLayout,
			column: simulation.classList.contains('flex-col'),
			boardStacked: board.classList.contains('simulation-board-stacked'),
			boardFlex: board.style.flex,
			controlsTopBorder: controls.classList.contains('border-t'),
			splitter: screen.queryByRole('separator', { name: 'Resize graph and scenario' }) !== null,
		};
	}

	it('offers Editor and Simulate as tabs and swaps the visible pane', async () => {
		const workflows = workspace();
		const draft = workflows.createDraft();
		const rendered = await openEditor(workflows, draft);
		const tabs = screen.getByRole('tablist', { name: 'Workflow authoring views' });
		expect(
			within(tabs)
				.getAllByRole('tab')
				.map((tab) => tab.textContent?.trim()),
		).toEqual(['Editor', 'Simulate']);
		expect(within(tabs).getByRole('tab', { name: 'Editor' }).getAttribute('aria-selected')).toBe(
			'true',
		);
		expect(
			pane(rendered.container, 'source')?.querySelector('[data-workflow-source-editor]'),
		).not.toBeNull();
		expect(rendered.container.querySelector('[data-workflow-simulation]')).toBeNull();
		expect(
			rendered.container.querySelector('[data-workflow-editor-tools] [data-workflow-run]'),
		).not.toBeNull();

		await fireEvent.click(within(tabs).getByRole('tab', { name: 'Simulate' }));

		expect(draft.pane).toBe('simulation');
		expect(within(tabs).getByRole('tab', { name: 'Simulate' }).getAttribute('aria-selected')).toBe(
			'true',
		);
		expect(
			pane(rendered.container, 'simulation')?.querySelector('[data-workflow-simulation]'),
		).not.toBeNull();
		expect(rendered.container.querySelector('[data-workflow-source-editor]')).toBeNull();
		expect(
			rendered.container.querySelector('[data-workflow-editor-tools] [data-workflow-run]'),
		).not.toBeNull();
		workflows.destroy();
	});

	it('stacks the graph above the scenario without a splitter on phones and narrow panes', async () => {
		for (const presentation of ['mobile', 'window-main'] as const) {
			vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(
				presentation === 'mobile' ? 1100 : 500,
			);
			const workflows = workspace(undefined, undefined, resolving);
			const draft = workflows.createDraft();
			const rendered = await openEditor(workflows, draft, { presentation });
			const simulation = await showSimulation(rendered, draft);
			expect(simulation.dataset.workflowSimulationLayout).toBe('stacked');
			expect(screen.queryByRole('separator')).toBeNull();
			expect(
				simulation.querySelector('[data-workflow-simulation-graph] [data-workflow-node]'),
			).not.toBeNull();
			expect(
				simulation.querySelector('[data-workflow-simulation-controls] [data-workflow-scenario]'),
			).not.toBeNull();
			rendered.unmount();
			workflows.destroy();
			cleanup();
		}
	});

	it('splits the graph from the scenario with an accessible splitter on wide surfaces', async () => {
		vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1100);
		vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(700);
		const workflows = workspace(undefined, undefined, resolving);
		const draft = workflows.createDraft();
		const rendered = await openEditor(workflows, draft, { presentation: 'window-main' });
		const simulation = await showSimulation(rendered, draft);
		expect(simulation.dataset.workflowSimulationLayout).toBe('split');
		const graph = simulation.querySelector<HTMLElement>('[data-workflow-simulation-graph]')!;
		const splitter = screen.getByRole('separator', { name: 'Resize graph and scenario' });
		expect(splitter.getAttribute('aria-orientation')).toBe('vertical');
		expect(splitter.getAttribute('aria-controls')).toBe(graph.id);
		expect(splitter.getAttribute('aria-valuenow')).toBe('50');

		await fireEvent.keyDown(splitter, { key: 'ArrowRight' });
		expect(draft.sourceRatio).toBe(0.55);
		expect(splitter.getAttribute('aria-valuenow')).toBe('55');

		vi.spyOn(simulation, 'getBoundingClientRect').mockReturnValue({
			left: 0,
			right: 1100,
			width: 1100,
			top: 0,
			bottom: 700,
			height: 700,
			x: 0,
			y: 0,
			toJSON: () => ({}),
		} as DOMRect);
		await fireEvent.pointerDown(splitter, { pointerId: 1, button: 0, isPrimary: true });
		await fireEvent.pointerMove(splitter, { pointerId: 1, clientX: 770 });
		expect(draft.sourceRatio).toBeCloseTo(0.7, 10);
		await fireEvent.pointerUp(splitter, { pointerId: 1 });
		expect(
			simulation.querySelector('[data-workflow-simulation-controls] [data-workflow-scenario]'),
		).not.toBeNull();
		workflows.destroy();
	});

	it('stacks the whole simulation pane when only the pane is narrower than the split minimum', async () => {
		vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(function (
			this: HTMLElement,
		) {
			return this.hasAttribute('data-workflow-editor-surface') ? 1100 : 500;
		});
		const workflows = workspace(undefined, undefined, resolving);
		const draft = workflows.createDraft();
		const rendered = await openEditor(workflows, draft, { presentation: 'window-main' });
		const simulation = await showSimulation(rendered, draft);
		expect(simulationLayout(simulation)).toEqual(simulationLayouts.stacked);
		workflows.destroy();
	});

	it('renders the name and save state inline unless the shell owns the heading', async () => {
		const workflows = workspace(undefined, undefined, resolving);
		const draft = workflows.createDraft();
		const rendered = await openEditor(workflows, draft);
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		const heading = rendered.container.querySelector<HTMLElement>(
			'[data-workflow-editor-heading]',
		)!;
		const name = within(heading).getByLabelText('Workflow name');
		const saveStatus = heading.querySelector<HTMLElement>('[data-workflow-save-status]')!;
		expect(saveStatus.dataset.saveState).toBe('unsaved');
		expect(saveStatus.textContent).toContain('Unsaved');

		name.focus();
		await fireEvent.input(name, { target: { value: 'Renamed workflow' } });

		expect(draft.title).toBe('Renamed workflow');
		expect(document.activeElement).toBe(name);

		draft.setPublished({
			definitionId: 'definition-synthetic',
			revision: 1,
			bundleDigest: SYNTHETIC_DIGEST,
		});
		await waitFor(() => expect(saveStatus.dataset.saveState).toBe('saved'));
		expect(saveStatus.textContent).toContain('Saved');
		await fireEvent.input(name, { target: { value: 'Renamed again' } });
		expect(saveStatus.dataset.saveState).toBe('unsaved');

		await rendered.rerender(surfaceOptions(workflows, draft, { heading: 'external' }));

		expect(rendered.container.querySelector('[data-workflow-editor-heading]')).toBeNull();
		expect(rendered.container.querySelector('[data-workflow-editor-tools]')).not.toBeNull();
		workflows.destroy();
	});

	it('reports a draft that cannot be stored in this browser next to the save state', async () => {
		const workflows = workspace(
			undefined,
			{
				read: () => null,
				write: () => 'failed',
				remove: () => undefined,
				removeAll: () => undefined,
			},
			resolving,
		);
		const draft = workflows.createDraft();
		const rendered = await openEditor(workflows, draft);
		const heading = rendered.container.querySelector<HTMLElement>(
			'[data-workflow-editor-heading]',
		)!;
		expect(heading.querySelector('[data-workflow-draft-status]')).toBeNull();
		expect(heading.querySelector('[data-workflow-persist-failed]')).not.toBeNull();
		expect(heading.querySelector('[data-workflow-persist-failed]')?.textContent).toContain(
			'could not be saved',
		);
		workflows.destroy();
	});

	it('summarizes validation in the status bar and keeps problems collapsible', async () => {
		const validate = vi.fn(async (request: WorkflowValidateRequest) =>
			validateResponse({
				draftRevision: request.draftRevision,
				diagnostics: [
					{
						severity: 'warning',
						code: 'synthetic',
						message: 'Synthetic warning',
						source: { bundleDigest: SYNTHETIC_DIGEST, relativeFile: 'workflow.py', line: 2 },
					},
				],
			}),
		);
		const workflows = workspace(undefined, undefined, { ...resolving, validate });
		const draft = workflows.createDraft();
		const rendered = await openEditor(workflows, draft);
		const status = rendered.container.querySelector<HTMLElement>('[data-workflow-editor-status]')!;
		const text = status.querySelector<HTMLElement>('[data-workflow-validation-status]')!;
		await waitFor(() => expect(text.textContent).toContain('1 warnings'));
		expect(text.dataset.status).toBe('warnings');
		expect(within(status).getByText('Synthetic warning')).toBeTruthy();

		const toggle = status.querySelector<HTMLElement>('[data-workflow-problems-toggle]')!;
		expect(toggle.getAttribute('aria-expanded')).toBe('true');
		await fireEvent.click(toggle);

		expect(toggle.getAttribute('aria-expanded')).toBe('false');
		expect(screen.queryByText('Synthetic warning')).toBeNull();
		expect(text.textContent).toContain('1 warnings');
		expect(status.querySelector('[data-workflow-check]')).toBeNull();
		workflows.destroy();
	});

	it('offers a check retry after a failed validation request', async () => {
		const validate = vi
			.fn<(request: WorkflowValidateRequest) => Promise<ReturnType<typeof validateResponse>>>()
			.mockRejectedValueOnce(new Error('Synthetic executor offline'))
			.mockImplementation(async (request) =>
				validateResponse({ draftRevision: request.draftRevision }),
			);
		const workflows = workspace(undefined, undefined, { ...resolving, validate });
		const draft = workflows.createDraft();
		const rendered = await openEditor(workflows, draft);
		const status = rendered.container.querySelector<HTMLElement>('[data-workflow-editor-status]')!;
		await waitFor(() => expect(status.textContent).toContain('Check failed'));
		const retry = status.querySelector<HTMLButtonElement>('[data-workflow-check]')!;
		expect(retry.disabled).toBe(false);
		const calls = validate.mock.calls.length;

		await fireEvent.click(retry);

		await waitFor(() => expect(status.textContent).toContain('No problems'));
		expect(validate.mock.calls.length).toBeGreaterThan(calls);
		expect(status.querySelector('[data-workflow-check]')).toBeNull();
		workflows.destroy();
	});

	it('opens the file and action outline from the source bar', async () => {
		const workflows = workspace(undefined, undefined, resolving);
		const draft = workflows.createDraft();
		const rendered = await openEditor(workflows, draft);
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		const tools = rendered.container.querySelector<HTMLElement>('[data-workflow-source-tools]')!;
		expect(tools.textContent).toContain('workflow.py');
		const toggle = tools.querySelector<HTMLElement>('[data-workflow-outline-toggle]')!;
		expect(toggle.getAttribute('aria-expanded')).toBe('false');
		expect(tools.querySelector('[data-workflow-outline]')).toBeNull();

		await fireEvent.click(toggle);

		expect(toggle.getAttribute('aria-expanded')).toBe('true');
		const outline = tools.querySelector<HTMLElement>('[data-workflow-outline]')!;
		expect(outline.id).toBe(toggle.getAttribute('aria-controls'));
		expect(outline.textContent).toContain('review · Decision');
		workflows.destroy();
	});

	it.each([remoteExecutor.id, 'offline'])(
		'keeps mocks usable during discovery and respects the role agent on %s',
		async (executorId) => {
			const reply = Promise.withResolvers<Response>();
			const discover = vi.spyOn(modelApi, 'fetchModelCatalogResponse').mockReturnValue(reply.promise);
			const workflows = workspace(undefined, undefined, {
				...resolving,
				validate: async ({ draftRevision }) => validateResponse({
					draftRevision,
					program: {
						name: 'Review',
						inputs: { reviewer: 'model' },
						actions: [{
							id: 'review', kind: 'agent',
							settings: { dynamicModel: true }, choices: [], signals: {},
						}],
					},
				}),
			});
			const draft = workflows.createDraft();
			const rendered = await openEditor(workflows, draft);
			const panel = await showSimulation(rendered, draft);
			const mock = panel.querySelector<HTMLTextAreaElement>('textarea[aria-label="reviewer (JSON)"]')!;
			const value = JSON.stringify({ kind: 'model', executorId, agentId: 'claude', model: 'example', apiProviderId: null, modelEndpointId: null, thinkingMode: null });
			await fireEvent.input(mock, { target: { value } });
			expect(draft.scenario.inputs.reviewer).toBe(value);
			const picker = panel.querySelector<HTMLElement>('[data-workflow-model-input="reviewer"]')!;
			const trigger = within(picker).getAllByRole('button')[0];
			expect(trigger).toHaveProperty('disabled', true);
			if (executorId === 'offline') {
				expect(discover).not.toHaveBeenCalled();
				expect(mock.value).toBe(value);
				return;
			}
			expect(discover.mock.calls[0][0]).toBe(remoteExecutor.id);
			reply.resolve(Response.json({
				catalog: { agents: [nativeCatalogAgent('claude', [{ value: 'example', label: 'Worker model' }])] },
			}, { headers: { [CATALOG_INSTANCE_HEADER]: remoteExecutor.instanceId } }));
			await waitFor(() => expect(trigger).toHaveProperty('disabled', false));
			expect(trigger.textContent).toContain('Worker model');
			expect(mock.value).toBe(value);
			expect(discover).toHaveBeenCalledTimes(1);
		},
	);

	it('keeps multiline scenario text and synchronizes the role picker with optional mock JSON', async () => {
		const workflows = workspace(undefined, undefined, {
			...resolving,
			validate: async ({ draftRevision }) => validateResponse({
				draftRevision,
				program: {
					name: 'Review',
					inputs: { topic: 'text', reviewer: 'model' },
					actions: [{
						id: 'review', kind: 'agent',
						settings: { dynamicModel: true }, choices: [], signals: {},
					}],
				},
			}),
		});
		const draft = workflows.createDraft();
		const rendered = await openEditor(workflows, draft);
		const panel = await showSimulation(rendered, draft);
		const text = panel.querySelector<HTMLTextAreaElement>('textarea[data-workflow-launch-input="topic"]')!;
		await fireEvent.input(text, { target: { value: 'one\ntwo' } });
		expect(draft.scenario.inputs.topic).toBe('one\ntwo');
		const mock = panel.querySelector<HTMLTextAreaElement>('textarea[aria-label="reviewer (JSON)"]')!;
		const fallback = { kind: 'model', executorId: 'local', agentId: 'mock', model: 'mock', apiProviderId: null, modelEndpointId: null, thinkingMode: null };
		expect(JSON.parse(mock.value)).toEqual(fallback);
		expect(draft.simulation.result?.request.inputs.reviewer).toEqual(fallback);
		expect(mock.closest('details')?.open).toBe(false);
		const picker = panel.querySelector<HTMLElement>('[data-workflow-model-input="reviewer"]')!;
		await fireEvent.click(within(panel).getByText('reviewer (JSON)'));
		await fireEvent.input(mock, { target: { value: JSON.stringify({ ...fallback, agentId: 'claude', model: 'example' }) } });
		expect(picker.textContent).toContain('Example');
		await fireEvent.input(mock, { target: { value: '{' } });
		expect(draft.scenario.inputsFor(draft.validation.result?.response.program).ok).toBe(false);
		expect(picker.textContent).not.toContain('Example');
		await fireEvent.click(within(picker).getByRole('button', { name: 'Choose a model' }));
		await fireEvent.click(await screen.findByRole('option', { name: /Example/ }));
		expect(JSON.parse(mock.value)).toMatchObject({ agentId: 'claude', model: 'example' });
		expect(draft.scenario.inputsFor(draft.validation.result?.response.program).ok).toBe(true);
	});

	it('summarizes a simulated trace next to the scenario controls', async () => {
		vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1100);
		vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(700);
		const workflows = workspace(undefined, undefined, resolving);
		const draft = workflows.createDraft();
		const rendered = await openEditor(workflows, draft, { presentation: 'window-main' });
		const simulation = await showSimulation(rendered, draft);
		const scenario = simulation.querySelector<HTMLElement>('[data-workflow-scenario]')!;
		expect(within(scenario).getByRole('heading', { name: 'Scenario' })).toBeTruthy();
		expect(scenario.querySelector<HTMLSelectElement>('[data-workflow-preset]')?.value).toBe(
			'approve-immediately',
		);
		expect(within(scenario).getByLabelText('topic (text)')).toHaveProperty(
			'value',
			'Synthetic release topic',
		);
		expect(scenario.querySelector('[data-workflow-scenario-responses]')?.textContent).toContain(
			'Simulated responses',
		);
		const result = simulation.querySelector<HTMLElement>('[data-workflow-simulation-result]')!;
		expect(result.querySelector('[data-workflow-simulation-status-text]')?.textContent).toContain(
			'Complete ·',
		);
		expect(result.querySelector('[data-workflow-simulation-status-text]')?.textContent).toContain(
			'steps',
		);
		expect(
			simulation.querySelector('[data-workflow-simulation-graph] [data-workflow-node]'),
		).not.toBeNull();
		workflows.destroy();
	});

	it('retains a panned graph viewport and the edited source with its undo history across tab switches', async () => {
		const width = vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1100);
		const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(700);
		try {
			const workflows = workspace(undefined, undefined, resolving);
			const draft = workflows.createDraft();
			const rendered = await openEditor(workflows, draft, { presentation: 'window-main' });
			expect(draft.editor?.insertAtSelection('marker = True\n')).toBe(true);
			await waitFor(() => expect(draft.editor?.currentContent()).toContain('marker = True'));
			const camera = { x: 300, y: 60, zoom: 0.9 };
			draft.traceView.setCamera(camera);
			const simulation = await showSimulation(rendered, draft);
			const viewport = () =>
				rendered.container.querySelector<HTMLElement>(
					'[data-workflow-simulation] .svelte-flow__viewport',
				)!;
			await waitFor(() => expect(viewport().style.transform).toContain('translate(300px, 60px)'));

			vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
			const paneElement = simulation.querySelector('.svelte-flow__pane')!;
			const start = { view: window, clientX: 100, clientY: 100, buttons: 1 };
			await fireEvent.mouseDown(paneElement, start);
			await fireEvent.mouseUp(window, { ...start, buttons: 0 });
			await fireEvent.mouseDown(paneElement, start);
			await fireEvent.mouseMove(window, { ...start, clientX: 60, clientY: 125 });
			vi.advanceTimersToNextTimer();
			await fireEvent.mouseUp(window, { view: window, clientX: 60, clientY: 125 });
			vi.runOnlyPendingTimers();
			vi.useRealTimers();

			expect(draft.traceView.camera).toEqual({ x: 260, y: 85, zoom: 0.9 });
			const panned = viewport().style.transform;
			expect(panned).toContain('translate(260px, 85px)');

			await fireEvent.click(screen.getByRole('tab', { name: 'Editor' }));

			expect(rendered.container.querySelector('[data-workflow-simulation]')).toBeNull();
			await waitFor(() => expect(draft.editor?.isAttached).toBe(true));
			expect(draft.editor?.currentContent()).toContain('marker = True');

			await fireEvent.click(screen.getByRole('tab', { name: 'Simulate' }));

			await waitFor(() => expect(viewport().style.transform).toBe(panned));

			await fireEvent.click(screen.getByRole('tab', { name: 'Editor' }));
			await waitFor(() => expect(draft.editor?.isAttached).toBe(true));
			expect(draft.editor?.run('undo')).toBe(true);
			expect(draft.editor?.currentContent()).not.toContain('marker = True');
			workflows.destroy();
		} finally {
			if (vi.isFakeTimers()) vi.runOnlyPendingTimers();
			vi.useRealTimers();
			width.mockRestore();
			height.mockRestore();
		}
	});

	it('sizes the toolbar actions by content and hides their icons only when the row is narrow', async () => {
		for (const [viewport, compact] of [
			[390, false],
			[320, true],
		] as const) {
			vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(viewport);
			vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(700);
			const workflows = workspace();
			const draft = workflows.createDraft();
			const rendered = await openEditor(workflows, draft, { presentation: 'mobile' });
			const tools = rendered.container.querySelector<HTMLElement>('[data-workflow-editor-tools]')!;
			expect(tools.dataset.workflowToolsCompact).toBe(String(compact));
			expect(tools.querySelector('.flex-1')).toBeNull();
			expect(tools.querySelector('svg') !== null).toBe(!compact);
			expect(tools.querySelector('[data-workflow-run]')?.classList.contains('shrink-0')).toBe(true);
			expect(within(tools).getByRole('button', { name: 'Run defaults' })).toBeTruthy();
			expect(within(tools).getByRole('button', { name: 'Save and run' })).toBeTruthy();
			rendered.unmount();
			workflows.destroy();
			cleanup();
		}
	});

	it('respects disabled wrapping on a narrow layout', async () => {
		stubNarrowLayout(true);
		const workflows = workspace();
		const draft = workflows.createDraft();
		const rendered = await openEditor(workflows, draft, { presentation: 'mobile' });
		expect(
			rendered.container.querySelector('.cm-content')?.classList.contains('cm-lineWrapping'),
		).toBe(false);
		workflows.destroy();
	});

	it('puts a pending simulation response before the scenario controls and history', async () => {
		const trace = reviewLoopTrace();
		const awaiting = {
			...resolving,
			simulate: async (request: WorkflowSimulateRequest) =>
				simulateResponse({
					draftRevision: request.draftRevision,
					status: 'awaiting-fixture',
					trace: [trace[0], { ...trace[1], status: 'pending' as const }],
					pending: [pendingDecision('op-review-1', 1)],
				}),
		};
		for (const withHistory of [false, true]) {
			const workflows = workspace(undefined, undefined, awaiting);
			const draft = workflows.createDraft();
			if (!withHistory) draft.scenario.clear();
			const rendered = await openEditor(workflows, draft);
			const simulation = await showSimulation(rendered, draft);
			const scenario = simulation.querySelector<HTMLElement>('[data-workflow-scenario]')!;
			const pending = scenario.querySelector('[data-workflow-pending]');
			const preset = scenario.querySelector('[data-workflow-preset]');
			const history = scenario.querySelector('[data-workflow-scenario-responses]');
			const precedes = (later: Element | null, earlier: Element | null) =>
				Boolean(
					later &&
					earlier &&
					later.compareDocumentPosition(earlier) & Node.DOCUMENT_POSITION_PRECEDING,
				);
			expect(pending).not.toBeNull();
			expect(history !== null).toBe(withHistory);
			expect(precedes(preset, pending)).toBe(true);
			if (history) expect(precedes(history, pending)).toBe(true);
			expect(scenario.dataset.workflowScenarioAwaiting).toBe('true');
			expect(
				simulation
					.querySelector('[data-workflow-simulation-graph]')
					?.classList.contains('simulation-board-awaiting'),
			).toBe(true);
			rendered.unmount();
			workflows.destroy();
			cleanup();
		}
	});

	it('uses a singular step count for a one-step trace', async () => {
		const single = {
			...resolving,
			simulate: async (request: WorkflowSimulateRequest) =>
				simulateResponse({ draftRevision: request.draftRevision, trace: [reviewLoopTrace()[0]] }),
		};
		for (const [overrides, expected] of [
			[single, 'Complete · 1 step'],
			[resolving, `Complete · ${reviewLoopTrace().length} steps`],
		] as const) {
			const workflows = workspace(undefined, undefined, overrides);
			const draft = workflows.createDraft();
			const rendered = await openEditor(workflows, draft);
			const simulation = await showSimulation(rendered, draft);
			await waitFor(() =>
				expect(
					simulation.querySelector('[data-workflow-simulation-status-text]')?.textContent?.trim(),
				).toBe(expected),
			);
			rendered.unmount();
			workflows.destroy();
			cleanup();
		}
	});
});
