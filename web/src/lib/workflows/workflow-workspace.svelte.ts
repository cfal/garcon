import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import type {
	WorkflowBundle,
	WorkflowDefinition,
	WorkflowRun,
	WorkflowRunOriginKind,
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
	draftReceiptScope,
	type WorkflowDraftSessionDeps,
} from './drafts/workflow-draft-session.svelte.js';
import type { PersistedWorkflowDraft, WorkflowDraftStorage } from './drafts/workflow-draft-storage.js';
import { WORKFLOW_TEMPLATES, type WorkflowTemplate } from './simulation/workflow-templates.js';
import { WorkflowIntentReceipt } from './launch/workflow-intent-receipt.svelte.js';
import { parseStartIntent, type WorkflowStartReceipt } from './launch/workflow-launch.svelte.js';
import {
	WorkflowRunSession,
	type WorkflowRunApi,
	type WorkflowRunViewStorage,
} from './runs/workflow-run-session.svelte.js';
import { WorkflowRunReceipts, type WorkflowRunReceiptStorage } from './runs/workflow-run-receipts.js';

export interface WorkflowWorkspaceDeps
	extends Omit<WorkflowDraftSessionDeps, 'editorSettings' | 'storage'> {
	draftStorage: WorkflowDraftStorage;
	runViewStorage: WorkflowRunViewStorage;
	runReceiptStorage: WorkflowRunReceiptStorage;
	runApi: WorkflowRunApi;
	listRuns(cursor: string | undefined, signal: AbortSignal, origin?: WorkflowRunOriginKind): Promise<WorkflowRunsResponse>;
	editorSettings(): Omit<EditorPresentationSettings, 'editorThemeId'>;
}

export class WorkflowWorkspace {
	drafts = $state.raw<Readonly<Record<string, WorkflowDraftSession>>>({});
	runs = $state.raw<Readonly<Record<string, WorkflowRunSession>>>({});
	runList = $state.raw<readonly WorkflowRun[]>([]);
	runListError = $state<string | null>(null);
	runListLoading = $state(false);
	runOrigin = $state<WorkflowRunOriginKind | undefined>(undefined);
	ownerReady = $state(false);
	storedDrafts = $state.raw<readonly { id: string; title: string; edited: boolean }[]>([]);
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

	refreshStoredDrafts(): void {
		if (!this.ownerReady) return;
		const active = this.drafts;
		this.storedDrafts = (this.deps.draftStorage.listIds?.() ?? []).flatMap((id) => {
			if (active[id]) return [];
			const record = this.deps.draftStorage.read(id);
			return record?.ownerKey === this.#owner
				? [{ id, title: record.title, edited: record.content !== record.baseline }]
				: [];
		});
	}

	openDraft(draftId: string): WorkflowDraftSession | null {
		const existing = this.draft(draftId);
		if (existing) return existing;
		const record = this.ownerReady ? this.deps.draftStorage.read(draftId) : null;
		if (!record || record.ownerKey !== this.#owner) return null;
		return this.#createDraftSession(record, record);
	}

	duplicateDraft(draftId: string): WorkflowDraftSession | null {
		const active = this.draft(draftId);
		if (active) {
			return active.canCheck ? this.#createBundleDraft(active.bundle, active.displayName, null, active.scenario.snapshot()) : null;
		}
		const record = this.ownerReady ? this.deps.draftStorage.read(draftId) : null;
		if (!record || record.ownerKey !== this.#owner) return null;
		const copy = this.#createDraftSession({ ...record, draftId: createRandomId(), published: null });
		copy.persistNow();
		return copy;
	}

	removeClosedDraft(draftId: string): boolean {
		if (!this.ownerReady || this.draft(draftId)) return false;
		const record = this.deps.draftStorage.read(draftId);
		if (!record || record.ownerKey !== this.#owner) return false;
		this.deps.draftStorage.remove(draftId);
		if (this.deps.draftStorage.read(draftId)) return false;
		this.#forgetDraftReceipts(record);
		this.refreshStoredDrafts();
		return true;
	}

	run(runId: string): WorkflowRunSession | null {
		return this.runs[runId] ?? null;
	}

	get draftCount(): number {
		return Object.keys(this.drafts).length;
	}

	createDraft(template: WorkflowTemplate = WORKFLOW_TEMPLATES[0]): WorkflowDraftSession {
		return this.#createBundleDraft(template.bundle, '', null, template.scenario);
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
			semanticsVersion: WORKFLOW_SEMANTICS,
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
			bundleDigest: definition.bundleDigest,
		});
	}

	importDraft(bundle: WorkflowBundle): WorkflowDraftSession {
		return this.#createBundleDraft(bundle, '', null);
	}

	#createBundleDraft(
		bundle: WorkflowBundle,
		title: string,
		published: PersistedWorkflowDraft['published'],
		scenario: PersistedWorkflowDraft['scenario'] = { presetId: null, inputs: {}, fixtures: [] },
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
			semanticsVersion: bundle.semanticsVersion,
			helpers,
			content,
			baseline: content,
			scenario,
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
					drafts[surface.draftId] = this.#newDraftSession(record, record);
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
			session?.dispose();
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

	captureDraftClose(draftId: string) {
		const draft = this.draft(draftId);
		if (!draft) return null;
		const snapshot = JSON.stringify(draft.record());
		return {
			displayName: draft.displayName,
			isCurrent: () => this.draft(draftId) === draft && JSON.stringify(draft.record()) === snapshot,
		};
	}

	needsCloseConfirmation(surface: WorkflowSurfaceDescriptor): boolean {
		if (surface.type !== 'workflow-editor') return false;
		const draft = this.draft(surface.draftId);
		if (!draft) return false;
		draft.persistNow();
		return draft.persistFailed;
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

	setRunOrigin(origin: WorkflowRunOriginKind | undefined): Promise<void> {
		if (origin === this.runOrigin) return Promise.resolve();
		this.runOrigin = origin;
		this.runList = [];
		this.runListError = null;
		this.#runPageStarts = [undefined];
		this.#shownRunPageStarts = null;
		this.#olderRunsCursor = null;
		return this.refreshRunList();
	}

	async refreshRunList(): Promise<void> {
		this.#runListController?.abort();
		const controller = new AbortController();
		this.#runListController = controller;
		const starts = this.#runPageStarts;
		this.runListLoading = true;
		try {
			const page = await this.deps.listRuns(starts.at(-1), controller.signal, this.runOrigin);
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
		this.#runListController?.abort();
		for (const session of Object.values(this.drafts)) session.dispose();
		for (const session of Object.values(this.runs)) session.dispose();
		this.drafts = {};
		this.storedDrafts = [];
		this.runs = {};
		this.runList = [];
		this.runOrigin = undefined;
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

	#forgetDraftReceipts(record: Pick<PersistedWorkflowDraft, 'ownerKey' | 'draftId'>): void {
		for (const kind of ['start', 'publish'] as const) {
			this.deps.receiptStorage.remove(draftReceiptScope(record.ownerKey, record.draftId, kind));
		}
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

	#createDraftSession(record: PersistedWorkflowDraft, lastSaved: PersistedWorkflowDraft | null = null): WorkflowDraftSession {
		const session = this.#newDraftSession(record, lastSaved);
		this.drafts = { ...this.drafts, [session.id]: session };
		return session;
	}

	#newDraftSession(record: PersistedWorkflowDraft, lastSaved: PersistedWorkflowDraft | null): WorkflowDraftSession {
		return new WorkflowDraftSession(record, {
			...this.deps,
			storage: this.deps.draftStorage,
			editorSettings: () => this.#editorSettings(),
		}, lastSaved);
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
