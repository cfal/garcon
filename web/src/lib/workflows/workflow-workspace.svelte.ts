import type {
	WorkflowBundle,
	WorkflowDefinition,
	WorkflowRun,
	WorkflowRunsResponse,
} from '$shared/workflow-types';
import type { EditorPresentationSettings } from '$lib/files/editor/code-editor-controller.svelte.js';
import {
	rendererThemeIdFor,
	type RendererThemeId,
	type ThemeRendererPresentation,
} from '$lib/theme/themes.js';
import { isAbortError } from '$lib/utils/is-abort-error.js';
import { createRandomId } from '$lib/utils/random-id.js';
import type {
	WorkflowSurfaceDescriptor,
} from '$lib/workspace/surface-types.js';
import {
	WorkflowDraftSession,
	type WorkflowDraftSessionDeps,
} from './drafts/workflow-draft-session.svelte.js';
import type { PersistedWorkflowDraft, WorkflowDraftStorage } from './drafts/workflow-draft-storage.js';
import {
	WORKFLOW_REVIEW_STARTER,
	WORKFLOW_UNTITLED_ENTRY,
	workflowPreset,
	type WorkflowPresetId,
} from './simulation/workflow-presets.js';
import { WorkflowIntentReceipt } from './launch/workflow-intent-receipt.svelte.js';
import { parseStartIntent, type WorkflowStartReceipt } from './launch/workflow-launch.svelte.js';
import {
	WorkflowRunSession,
	type WorkflowRunApi,
	type WorkflowRunViewStorage,
} from './runs/workflow-run-session.svelte.js';
import { WorkflowRunReceipts, type WorkflowRunReceiptStorage } from './runs/workflow-run-receipts.js';

const STARTER_PRESET: WorkflowPresetId = 'approve-immediately';

export interface WorkflowWorkspaceDeps
	extends Omit<WorkflowDraftSessionDeps, 'editorSettings' | 'storage'> {
	draftStorage: WorkflowDraftStorage;
	runViewStorage: WorkflowRunViewStorage;
	runReceiptStorage: WorkflowRunReceiptStorage;
	runApi: WorkflowRunApi;
	listRuns(cursor: string | undefined, signal: AbortSignal): Promise<WorkflowRunsResponse>;
	editorSettings(): Omit<EditorPresentationSettings, 'editorThemeId'>;
}

export class WorkflowWorkspace {
	drafts = $state.raw<Readonly<Record<string, WorkflowDraftSession>>>({});
	runs = $state.raw<Readonly<Record<string, WorkflowRunSession>>>({});
	runList = $state.raw<readonly WorkflowRun[]>([]);
	runListError = $state<string | null>(null);
	runListLoading = $state(false);
	ownerReady = $state(false);
	#owner: string | null = null;
	#pendingRestore: WorkflowSurfaceDescriptor[] = [];
	#editorThemeId = $state<RendererThemeId>('standard-light');
	#runListController: AbortController | null = null;
	#runPageStarts = $state.raw<readonly (string | undefined)[]>([undefined]);
	#shownRunPageStarts = $state.raw<readonly (string | undefined)[] | null>(null);
	#olderRunsCursor = $state<string | null>(null);
	readonly #receipts: WorkflowRunReceipts;

	readonly #publishedStartReceipts = new Map<string, WorkflowStartReceipt>();

	constructor(private readonly deps: WorkflowWorkspaceDeps) {
		this.#receipts = new WorkflowRunReceipts(deps.runReceiptStorage, () => this.#owner);
	}

	publishedStartReceipt(definitionId: string, revision: number): WorkflowStartReceipt {
		const scope = JSON.stringify([this.#owner, 'published', definitionId, revision]);
		const existing = this.#publishedStartReceipts.get(scope);
		if (existing) return existing;
		const receipt = new WorkflowIntentReceipt(this.deps.receiptStorage, scope, parseStartIntent);
		this.#publishedStartReceipts.set(scope, receipt);
		return receipt;
	}

	draft(draftId: string): WorkflowDraftSession | null {
		return this.drafts[draftId] ?? null;
	}

	run(runId: string): WorkflowRunSession | null {
		return this.runs[runId] ?? null;
	}

	get draftCount(): number {
		return Object.keys(this.drafts).length;
	}

	createDraft(): WorkflowDraftSession {
		const preset = workflowPreset(STARTER_PRESET);
		const record: PersistedWorkflowDraft = {
			version: 1,
			draftId: createRandomId(),
			ownerKey: this.#owner,
			title: '',
			entry: WORKFLOW_UNTITLED_ENTRY,
			helpers: {},
			content: WORKFLOW_REVIEW_STARTER,
			baseline: WORKFLOW_REVIEW_STARTER,
			scenario: {
				presetId: preset?.id ?? null,
				inputs: preset?.inputs ?? {},
				fixtures: preset?.fixtures ?? [],
			},
			trace: { view: 'graph', selectedId: null, camera: null },
			pane: 'source',
			sourceRatio: 0.5,
			published: null,
			manifest: null,
		};
		const session = this.#createDraftSession(record);
		session.persistNow();
		return session;
	}

	createManifestDraft(manifest: {
		executorId: string;
		projectPath: string;
		entry: string;
		helpers: readonly string[];
	}): WorkflowDraftSession {
		const session = this.#createDraftSession({
			version: 1,
			draftId: createRandomId(),
			ownerKey: this.#owner,
			title: '',
			entry: manifest.entry,
			helpers: {},
			content: '',
			baseline: '',
			scenario: { presetId: null, inputs: {}, fixtures: [] },
			trace: { view: 'graph', selectedId: null, camera: null },
			pane: 'source',
			sourceRatio: 0.5,
			published: null,
			manifest: { ...manifest, rootPath: null, captured: null },
		});
		session.persistNow();
		void session.manifest?.capture();
		return session;
	}

	createDraftFromDefinition(definition: WorkflowDefinition, bundle: WorkflowBundle): WorkflowDraftSession {
		return this.#createBundleDraft(bundle, definition.name, {
			definitionId: definition.definitionId,
			revision: definition.revision,
		});
	}

	importDraft(bundle: WorkflowBundle): WorkflowDraftSession {
		return this.#createBundleDraft(bundle, '', null);
	}

	#createBundleDraft(
		bundle: WorkflowBundle,
		title: string,
		published: PersistedWorkflowDraft['published'],
	): WorkflowDraftSession {
		const content = bundle.files[bundle.entry] ?? '';
		const helpers = { ...bundle.files };
		delete helpers[bundle.entry];
		const session = this.#createDraftSession({
			version: 1,
			draftId: createRandomId(),
			ownerKey: this.#owner,
			title,
			entry: bundle.entry,
			...(bundle.semanticsVersion === undefined ? {} : { semanticsVersion: bundle.semanticsVersion }),
			helpers,
			content,
			baseline: content,
			scenario: { presetId: null, inputs: {}, fixtures: [] },
			trace: { view: 'graph', selectedId: null, camera: null },
			pane: 'source',
			sourceRatio: 0.5,
			published,
			manifest: null,
		});
		session.persistNow();
		return session;
	}

	setOwner(ownerKey: string | null): void {
		if (ownerKey === null || ownerKey === this.#owner) return;
		if (this.#owner !== null) this.#purge();
		this.#owner = ownerKey;
		this.ownerReady = true;
		const pending = this.#pendingRestore;
		this.#pendingRestore = [];
		this.restoreSurfaces(pending);
	}

	restoreSurfaces(surfaces: readonly WorkflowSurfaceDescriptor[]): void {
		if (!this.ownerReady) {
			this.#pendingRestore.push(...surfaces);
			return;
		}
		const drafts = { ...this.drafts };
		const runs = { ...this.runs };
		for (const surface of surfaces) {
			if (surface.type === 'workflow-editor' && !drafts[surface.draftId]) {
				const record = this.deps.draftStorage.read(surface.draftId);
				if (record && record.ownerKey === this.#owner) {
					drafts[surface.draftId] = this.#newDraftSession(record);
				} else if (record) {
					this.deps.draftStorage.remove(surface.draftId);
				}
			}
			if (surface.type === 'workflow-run' && !runs[surface.runId]) {
				runs[surface.runId] = this.#newRunSession(surface.runId);
			}
		}
		this.drafts = drafts;
		this.runs = runs;
	}

	openRun(runId: string): WorkflowRunSession {
		const existing = this.runs[runId];
		if (existing) return existing;
		const session = this.#newRunSession(runId);
		this.runs = { ...this.runs, [runId]: session };
		return session;
	}

	disposeSurface(surface: WorkflowSurfaceDescriptor): void {
		if (surface.type === 'workflow-editor') {
			const session = this.drafts[surface.draftId];
			if (session) session.discard();
			else this.deps.draftStorage.remove(surface.draftId);
			const next = { ...this.drafts };
			delete next[surface.draftId];
			this.drafts = next;
			return;
		}
		const session = this.runs[surface.runId];
		session?.forget();
		const next = { ...this.runs };
		delete next[surface.runId];
		this.runs = next;
	}

	needsCloseConfirmation(surface: WorkflowSurfaceDescriptor): boolean {
		if (surface.type !== 'workflow-editor') return false;
		return this.drafts[surface.draftId]?.dirty ?? false;
	}

	setThemePresentation(presentation: ThemeRendererPresentation): void {
		const editorThemeId = rendererThemeIdFor(presentation);
		if (this.#editorThemeId === editorThemeId) return;
		this.#editorThemeId = editorThemeId;
		for (const session of Object.values(this.drafts)) session.editor?.reconfigure();
		for (const session of Object.values(this.runs)) session.sourceView?.editor?.reconfigure();
	}

	get hasOlderRuns(): boolean {
		return this.#runListSettled && this.#olderRunsCursor !== null;
	}

	get hasNewerRuns(): boolean {
		return this.#runListSettled && this.#runPageStarts.length > 1;
	}

	get #runListSettled(): boolean {
		return this.#shownRunPageStarts === this.#runPageStarts;
	}

	showOlderRuns(): Promise<void> {
		const cursor = this.#olderRunsCursor;
		if (!this.hasOlderRuns || cursor === null) return Promise.resolve();
		this.#runPageStarts = [...this.#runPageStarts, cursor];
		return this.refreshRunList();
	}

	showNewerRuns(): Promise<void> {
		if (!this.hasNewerRuns) return Promise.resolve();
		this.#runPageStarts = this.#runPageStarts.slice(0, -1);
		return this.refreshRunList();
	}

	showLatestRuns(): Promise<void> {
		if (this.#runPageStarts.length > 1) this.#runPageStarts = [undefined];
		return this.refreshRunList();
	}

	async refreshRunList(): Promise<void> {
		this.#runListController?.abort();
		const controller = new AbortController();
		this.#runListController = controller;
		const starts = this.#runPageStarts;
		this.runListLoading = true;
		try {
			const page = await this.deps.listRuns(starts.at(-1), controller.signal);
			if (controller.signal.aborted || starts !== this.#runPageStarts) return;
			this.runList = page.runs.filter((run) => !run.archived);
			this.#olderRunsCursor = page.nextCursor ?? null;
			this.#shownRunPageStarts = starts;
			this.runListError = null;
		} catch (error) {
			if (controller.signal.aborted || isAbortError(error)) return;
			this.runListError = error instanceof Error ? error.message : String(error);
		} finally {
			if (this.#runListController === controller) {
				this.#runListController = null;
				this.runListLoading = false;
			}
		}
	}

	#purge(): void {
		for (const session of Object.values(this.drafts)) session.dispose();
		for (const session of Object.values(this.runs)) session.dispose();
		this.drafts = {};
		this.runs = {};
		this.runList = [];
		this.#runPageStarts = [undefined];
		this.#shownRunPageStarts = null;
		this.#olderRunsCursor = null;
		this.#pendingRestore = [];
		this.deps.draftStorage.removeAll();
		this.deps.runViewStorage.removeAll();
		this.#publishedStartReceipts.clear();
		this.deps.receiptStorage.removeAll();
		this.#receipts.removeAll();
	}

	suspendRequests(): void {
		this.#runListController?.abort();
		for (const session of Object.values(this.drafts)) {
			session.validation.suspend();
			session.simulation.cancel();
		}
	}

	resumeRequests(): void {
		for (const session of Object.values(this.drafts)) session.validation.resume();
	}

	persistAll(): void {
		for (const session of Object.values(this.drafts)) session.persistNow();
	}

	destroy(): void {
		this.#runListController?.abort();
		for (const session of Object.values(this.drafts)) session.dispose();
		for (const session of Object.values(this.runs)) session.dispose();
		this.drafts = {};
		this.runs = {};
	}

	#createDraftSession(record: PersistedWorkflowDraft): WorkflowDraftSession {
		const session = this.#newDraftSession(record);
		this.drafts = { ...this.drafts, [session.id]: session };
		return session;
	}

	#newDraftSession(record: PersistedWorkflowDraft): WorkflowDraftSession {
		return new WorkflowDraftSession(record, {
			...this.deps,
			storage: this.deps.draftStorage,
			editorSettings: () => this.#editorSettings(),
		});
	}

	#newRunSession(runId: string): WorkflowRunSession {
		return new WorkflowRunSession(
			runId,
			this.deps.runApi,
			this.deps.runViewStorage,
			{
				loadEditorRuntime: this.deps.loadEditorRuntime,
				editorSettings: () => this.#editorSettings(),
			},
			{ receipts: this.#receipts, onRunCommitted: (run) => this.#applyCommittedRun(run) },
		);
	}

	#applyCommittedRun(run: WorkflowRun): void {
		if (this.#runListController) void this.refreshRunList();
		const index = this.runList.findIndex((entry) => entry.runId === run.runId);
		if (index < 0 || this.runList[index].journalVersion > run.journalVersion) return;
		this.runList = run.archived
			? this.runList.filter((entry) => entry.runId !== run.runId)
			: this.runList.with(index, run);
	}

	#editorSettings(): EditorPresentationSettings {
		const getThemeId = () => this.#editorThemeId;
		const settings = this.deps.editorSettings();
		return {
			get editorThemeId() {
				return getThemeId();
			},
			get wordWrap() {
				return settings.wordWrap;
			},
			get vimMode() {
				return settings.vimMode;
			},
			get showLineNumbers() {
				return settings.showLineNumbers;
			},
			get fontSize() {
				return settings.fontSize;
			},
		};
	}
}
