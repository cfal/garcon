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
import {
	workflowEditorSurface,
	type WorkflowSurfaceDescriptor,
} from '$lib/workspace/surface-types.js';
import {
	WorkflowDraftSession,
	draftReceiptScope,
	type WorkflowDraftSessionDeps,
} from './drafts/workflow-draft-session.svelte.js';
import type { PersistedWorkflowDraft, WorkflowDraftStorage } from './drafts/workflow-draft-storage.js';
import { WORKFLOW_REVIEW_STARTER, WORKFLOW_UNTITLED_ENTRY, workflowPreset } from './simulation/workflow-presets.js';
import { WorkflowIntentReceipt } from './launch/workflow-intent-receipt.svelte.js';
import { parseStartIntent, type WorkflowStartReceipt } from './launch/workflow-launch.svelte.js';
import {
	WorkflowRunSession,
	type WorkflowRunApi,
	type WorkflowRunViewStorage,
} from './runs/workflow-run-session.svelte.js';
import { WorkflowRunReceipts, type WorkflowRunReceiptStorage } from './runs/workflow-run-receipts.js';
import {
	WorkflowSidebar,
	type WorkflowSidebarRead,
} from './runs/workflow-sidebar.svelte.js';
import { WorkflowSaveHeads } from './triggers/workflow-save-heads.svelte.js';

const RUN_LIST_INVALIDATION_COALESCE_MS = 100;

export interface WorkflowWorkspaceDeps
	extends Omit<WorkflowDraftSessionDeps, 'editorSettings' | 'storage' | 'isCurrent' | 'onDefinitionSaved'> {
	draftStorage: WorkflowDraftStorage;
	runViewStorage: WorkflowRunViewStorage;
	runReceiptStorage: WorkflowRunReceiptStorage;
	runApi: WorkflowRunApi;
	listRuns(cursor: string | undefined, signal: AbortSignal, origin?: WorkflowRunOriginKind): Promise<WorkflowRunsResponse>;
	readSidebar?: WorkflowSidebarRead;
	editorSettings(): Omit<EditorPresentationSettings, 'editorThemeId'>;
}

export class WorkflowWorkspace {
	libraryOpen = $state(false);
	editorDraftId = $state<string | null>(null);

	showLibrary(): void {
		this.#leaveEditor();
		this.libraryOpen = true;
	}

	showEditor(draftId: string): void {
		if (!this.ownerReady || !this.draft(draftId)) return;
		if (this.editorDraftId !== draftId) this.#leaveEditor();
		this.editorDraftId = draftId;
		this.libraryOpen = true;
	}

	closeLibrary(): void {
		this.#leaveEditor();
		this.libraryOpen = false;
	}

	#leaveEditor(): void {
		const draftId = this.editorDraftId;
		this.editorDraftId = null;
		if (!draftId) return;
		const session = this.draft(draftId);
		session?.persistNow();
		if (session && !session.persistFailed && !session.publishing) {
			this.disposeSurface(workflowEditorSurface(draftId));
		}
	}

	drafts = $state.raw<Readonly<Record<string, WorkflowDraftSession>>>({});
	runs = $state.raw<Readonly<Record<string, WorkflowRunSession>>>({});
	runList = $state.raw<readonly WorkflowRun[]>([]);
	runListError = $state<string | null>(null);
	runListLoading = $state(false);
	runOrigin = $state<WorkflowRunOriginKind | undefined>(undefined);
	ownerReady = $state(false);
	storedDrafts = $state.raw<readonly { id: string; title: string; edited: boolean }[]>([]);
	readonly sidebar: WorkflowSidebar;
	#owner: string | null = null;
	#ownerEpoch = $state(0);
	#saveEpoch = $state(0);
	#destroyed = false;
	#saveHeads = $state.raw(new WorkflowSaveHeads());
	#pendingRestore: WorkflowSurfaceDescriptor[] = [];
	#editorThemeId = $state<RendererThemeId>('standard-light');
	#runListController: AbortController | null = null;
	#runPageStarts = $state.raw<readonly (string | undefined)[]>([undefined]);
	#shownRunPageStarts = $state.raw<readonly (string | undefined)[] | null>(null);
	#olderRunsCursor = $state<string | null>(null);
	#libraryVisible = false;
	#runListInvalidated = false;
	#runListInvalidationTimer: ReturnType<typeof setTimeout> | null = null;
	#runListInFlight: Promise<void> | null = null;
	#invalidationGeneration: number | null = null;
	#invalidationRevision: number | null = null;
	readonly #receipts: WorkflowRunReceipts;

	readonly #publishedStartReceipts = new Map<string, WorkflowStartReceipt>();

	constructor(private readonly deps: WorkflowWorkspaceDeps) {
		this.#receipts = new WorkflowRunReceipts(deps.runReceiptStorage, () => this.#owner);
		this.sidebar = new WorkflowSidebar(deps.readSidebar);
	}

	get ownerEpoch(): number {
		return this.#ownerEpoch;
	}

	get saveEpoch(): number {
		return this.#saveEpoch;
	}

	get saveHeads(): WorkflowSaveHeads {
		return this.#saveHeads;
	}

	invalidateDefinitionCatalog(): void {
		if (this.#destroyed || !this.ownerReady) return;
		this.#saveHeads.invalidate();
		this.#saveEpoch += 1;
	}

	noteDefinitionSaved(definition: WorkflowDefinition): void {
		if (this.#destroyed || !this.ownerReady) return;
		this.#saveEpoch += 1;
		this.#saveHeads.prime([definition]);
		void this.#saveHeads.refresh(definition.definitionId);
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
		if (this.#destroyed || !this.ownerReady) return;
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
		if (this.#destroyed || !this.ownerReady) return null;
		const existing = this.draft(draftId);
		if (existing) return existing;
		const record = this.deps.draftStorage.read(draftId);
		if (!record || record.ownerKey !== this.#owner) return null;
		return this.#createDraftSession(record, record);
	}

	duplicateDraft(draftId: string): WorkflowDraftSession | null {
		if (this.#destroyed || !this.ownerReady) return null;
		const active = this.draft(draftId);
		if (active) {
			return active.canCheck ? this.#createBundleDraft(active.bundle, active.displayName, null, active.scenario.snapshot()) : null;
		}
		const record = this.deps.draftStorage.read(draftId);
		if (!record || record.ownerKey !== this.#owner) return null;
		const copy = this.#createDraftSession({ ...record, draftId: createRandomId(), published: null });
		copy.persistNow();
		return copy;
	}

	removeClosedDraft(draftId: string): boolean {
		if (this.#destroyed || !this.ownerReady || this.draft(draftId)) return false;
		const record = this.deps.draftStorage.read(draftId);
		if (!record || record.ownerKey !== this.#owner) return false;
		this.deps.draftStorage.remove(draftId);
		if (this.deps.draftStorage.read(draftId)) return false;
		this.deps.receiptStorage.remove(draftReceiptScope(record.ownerKey, record.draftId, 'publish'));
		this.refreshStoredDrafts();
		return true;
	}

	run(runId: string): WorkflowRunSession | null {
		return this.runs[runId] ?? null;
	}

	get draftCount(): number {
		return Object.keys(this.drafts).length;
	}

	createDraft(): WorkflowDraftSession {
		this.#requireOwner();
		const preset = workflowPreset('approve-immediately');
		return this.#createBundleDraft({
			semanticsVersion: WORKFLOW_SEMANTICS,
			entry: WORKFLOW_UNTITLED_ENTRY,
			files: { [WORKFLOW_UNTITLED_ENTRY]: WORKFLOW_REVIEW_STARTER },
		}, '', null, {
			presetId: preset?.id ?? null,
			inputs: preset?.inputs ?? {},
			fixtures: preset?.fixtures ?? [],
		});
	}

	createManifestDraft(manifest: {
		executorId: string;
		projectPath: string;
		entry: string;
		helpers: readonly string[];
	}): WorkflowDraftSession {
		this.#requireOwner();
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

	createDraftFromDefinition(
		definition: WorkflowDefinition,
		bundle: WorkflowBundle,
		asCopy = false,
	): WorkflowDraftSession {
		this.#requireOwner();
		return this.#createBundleDraft(
			bundle,
			definition.name,
			asCopy
				? null
				: {
						definitionId: definition.definitionId,
						revision: definition.revision,
						bundleDigest: definition.bundleDigest,
					},
		);
	}

	createRestoreDraft(latest: WorkflowDefinition, earlierBundle: WorkflowBundle): WorkflowDraftSession {
		this.#requireOwner();
		const content = earlierBundle.files[earlierBundle.entry] ?? '';
		return this.#createBundleDraft(
			earlierBundle,
			latest.name,
			{
				definitionId: latest.definitionId,
				revision: latest.revision,
				bundleDigest: latest.bundleDigest,
			},
			undefined,
			content === '' ? '\n' : '',
		);
	}

	importDraft(bundle: WorkflowBundle): WorkflowDraftSession {
		this.#requireOwner();
		return this.#createBundleDraft(bundle, '', null);
	}

	#requireOwner(): void {
		if (this.#destroyed || !this.ownerReady || this.#owner === null) {
			throw new Error('Workflow workspace owner is not ready.');
		}
	}

	#createBundleDraft(
		bundle: WorkflowBundle,
		title: string,
		published: PersistedWorkflowDraft['published'],
		scenario: PersistedWorkflowDraft['scenario'] = { presetId: null, inputs: {}, fixtures: [] },
		baseline?: string,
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
			runDefaults: bundle.runDefaults,
			helpers,
			content,
			baseline: baseline ?? content,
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

	setOwner(ownerKey: string | null, options: { verifiedLogout?: boolean } = {}): void {
		if (this.#destroyed) return;
		if (ownerKey !== null) {
			if (ownerKey === this.#owner) {
				if (this.ownerReady) return;
				this.ownerReady = true;
				this.#ownerEpoch += 1;
				this.#saveHeads.invalidate();
				this.#saveEpoch += 1;
				this.#restorePending();
				this.#schedulePendingRunListInvalidation();
				return;
			}
			if (this.#owner !== null) this.#purge();
			this.#owner = ownerKey;
			this.ownerReady = true;
			this.#ownerEpoch += 1;
			this.#resetSaveHeads();
			this.#saveEpoch += 1;
			this.sidebar.setOwner(ownerKey);
			this.#restorePending();
			return;
		}
		if (options.verifiedLogout) {
			this.#owner = null;
			this.ownerReady = false;
			this.#ownerEpoch += 1;
			this.sidebar.setOwner(null);
			this.#purge();
			this.#resetSaveHeads();
			this.#saveEpoch += 1;
			return;
		}
		if (!this.ownerReady) return;
		this.ownerReady = false;
		this.#ownerEpoch += 1;
		this.#fenceTransientLoss();
		this.sidebar.setConnected(false);
	}

	invalidate(revision: number): void {
		if (this.#destroyed) return;
		if (!Number.isSafeInteger(revision) || revision < 0) return;
		const generation = this.sidebar.generation;
		if (this.#invalidationGeneration !== generation) {
			this.#invalidationGeneration = generation;
			this.#invalidationRevision = null;
		}
		if (this.#invalidationRevision !== null && revision <= this.#invalidationRevision) return;
		this.#invalidationRevision = revision;
		this.sidebar.invalidate(revision);
		this.#saveHeads.markStale();
		this.invalidateRunList();
	}

	invalidateRunList(): void {
		if (this.#destroyed) return;
		this.#runListInvalidated = true;
		this.#schedulePendingRunListInvalidation();
	}

	setLibraryVisible(visible: boolean): void {
		if (this.#destroyed || this.#libraryVisible === visible) return;
		this.#libraryVisible = visible;
		if (!visible) {
			this.#cancelRunListInvalidation();
			return;
		}
		this.#schedulePendingRunListInvalidation();
	}

	#schedulePendingRunListInvalidation(): void {
		if (!this.#runListInvalidated || !this.ownerReady || !this.#libraryVisible) return;
		this.#scheduleRunListInvalidation();
	}

	#scheduleRunListInvalidation(): void {
		if (this.#destroyed || this.#runListInvalidationTimer !== null) return;
		this.#runListInvalidationTimer = setTimeout(() => {
			this.#runListInvalidationTimer = null;
			void this.#flushRunListInvalidation();
		}, RUN_LIST_INVALIDATION_COALESCE_MS);
	}

	#cancelRunListInvalidation(): void {
		if (this.#runListInvalidationTimer !== null) {
			clearTimeout(this.#runListInvalidationTimer);
			this.#runListInvalidationTimer = null;
		}
	}

	async #flushRunListInvalidation(): Promise<void> {
		if (
			this.#destroyed ||
			!this.ownerReady ||
			!this.#libraryVisible ||
			!this.#runListInvalidated
		)
			return;
		const inFlight = this.#runListInFlight;
		if (inFlight) await inFlight;
		if (
			this.#destroyed ||
			!this.ownerReady ||
			!this.#libraryVisible ||
			!this.#runListInvalidated
		)
			return;
		await this.refreshRunList();
		if (
			this.#destroyed ||
			!this.ownerReady ||
			!this.#libraryVisible ||
			!this.#runListInvalidated
		)
			return;
		this.#scheduleRunListInvalidation();
	}

	#restorePending(): void {
		const pending = this.#pendingRestore;
		this.#pendingRestore = [];
		if (pending.length > 0) this.restoreSurfaces(pending);
	}

	#fenceTransientLoss(): void {
		const hadPendingRefresh =
			this.#runListInvalidationTimer !== null || this.#runListInFlight !== null;
		this.#cancelRunListInvalidation();
		this.#runListController?.abort();
		this.#runListController = null;
		this.runListLoading = false;
		if (hadPendingRefresh) this.#runListInvalidated = true;
	}

	#resetSaveHeads(): void {
		const previous = this.#saveHeads;
		this.#saveHeads = new WorkflowSaveHeads();
		previous.dispose();
	}

	restoreSurfaces(surfaces: readonly WorkflowSurfaceDescriptor[]): void {
		if (this.#destroyed) return;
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
		if (this.#destroyed) return null;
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
		if (this.#destroyed || !this.ownerReady) return Promise.resolve();
		const cursor = this.#olderRunsCursor;
		if (!this.hasOlderRuns || cursor === null) return Promise.resolve();
		this.#runPageStarts = [...this.#runPageStarts, cursor];
		return this.refreshRunList();
	}

	showNewerRuns(): Promise<void> {
		if (this.#destroyed || !this.ownerReady || !this.hasNewerRuns) return Promise.resolve();
		this.#runPageStarts = this.#runPageStarts.slice(0, -1);
		return this.refreshRunList();
	}

	showLatestRuns(): Promise<void> {
		if (this.#destroyed || !this.ownerReady) return Promise.resolve();
		if (this.#runPageStarts.length > 1) this.#runPageStarts = [undefined];
		return this.refreshRunList();
	}

	setRunOrigin(origin: WorkflowRunOriginKind | undefined): Promise<void> {
		if (this.#destroyed || !this.ownerReady || origin === this.runOrigin) return Promise.resolve();
		this.runOrigin = origin;
		this.runList = [];
		this.runListError = null;
		this.#runPageStarts = [undefined];
		this.#shownRunPageStarts = null;
		this.#olderRunsCursor = null;
		return this.refreshRunList();
	}

	refreshRunList(): Promise<void> {
		if (this.#destroyed || !this.ownerReady) return Promise.resolve();
		this.#cancelRunListInvalidation();
		this.#runListInvalidated = false;
		const inFlight = this.#refreshRunListNow();
		this.#runListInFlight = inFlight;
		void inFlight.finally(() => {
			if (this.#runListInFlight === inFlight) this.#runListInFlight = null;
		});
		return inFlight;
	}

	async #refreshRunListNow(): Promise<void> {
		this.#runListController?.abort();
		const controller = new AbortController();
		this.#runListController = controller;
		const starts = this.#runPageStarts;
		const ownerEpoch = this.#ownerEpoch;
		const owner = this.#owner;
		this.runListLoading = true;
		try {
			const page = await this.deps.listRuns(starts.at(-1), controller.signal, this.runOrigin);
			if (
				this.#destroyed ||
				controller.signal.aborted ||
				starts !== this.#runPageStarts ||
				ownerEpoch !== this.#ownerEpoch ||
				owner !== this.#owner ||
				!this.ownerReady
			) return;
			this.runList = page.runs.filter((run) => !run.archived);
			this.#olderRunsCursor = page.nextCursor ?? null;
			this.#shownRunPageStarts = starts;
			this.runListError = null;
		} catch (error) {
			if (
				this.#destroyed ||
				controller.signal.aborted ||
				isAbortError(error) ||
				ownerEpoch !== this.#ownerEpoch ||
				owner !== this.#owner ||
				!this.ownerReady
			) return;
			this.runListError = error instanceof Error ? error.message : String(error);
		} finally {
			if (this.#runListController === controller) {
				this.#runListController = null;
				this.runListLoading = false;
			}
		}
	}

	#purge(): void {
		this.libraryOpen = false;
		this.editorDraftId = null;
		this.#cancelRunListInvalidation();
		this.#runListInvalidated = false;
		this.#runListInFlight = null;
		this.#invalidationGeneration = null;
		this.#invalidationRevision = null;
		this.#runListController?.abort();
		this.#runListController = null;
		for (const session of Object.values(this.drafts)) session.dispose();
		for (const session of Object.values(this.runs)) session.dispose();
		this.drafts = {};
		this.storedDrafts = [];
		this.runs = {};
		this.runList = [];
		this.runListError = null;
		this.runListLoading = false;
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

	suspendRequests(): void {
		if (this.#destroyed) return;
		this.#cancelRunListInvalidation();
		this.#runListController?.abort();
		this.#runListController = null;
		this.runListLoading = false;
		for (const session of Object.values(this.drafts)) {
			session.validation.suspend();
			session.simulation.cancel();
		}
	}

	resumeRequests(): void {
		if (this.#destroyed) return;
		for (const session of Object.values(this.drafts)) session.validation.resume();
		this.invalidateDefinitionCatalog();
		this.#schedulePendingRunListInvalidation();
	}

	persistAll(): void {
		if (this.#destroyed) return;
		for (const session of Object.values(this.drafts)) session.persistNow();
	}

	destroy(): void {
		if (this.#destroyed) return;
		this.#destroyed = true;
		this.ownerReady = false;
		this.#cancelRunListInvalidation();
		this.#runListInvalidated = false;
		this.#runListInFlight = null;
		this.#invalidationGeneration = null;
		this.#invalidationRevision = null;
		this.#runListController?.abort();
		this.#runListController = null;
		this.runListLoading = false;
		for (const session of Object.values(this.drafts)) session.dispose();
		for (const session of Object.values(this.runs)) session.dispose();
		this.drafts = {};
		this.runs = {};
		this.#pendingRestore = [];
		this.#saveHeads.dispose();
		this.sidebar.dispose();
	}

	#createDraftSession(record: PersistedWorkflowDraft, lastSaved: PersistedWorkflowDraft | null = null): WorkflowDraftSession {
		const session = this.#newDraftSession(record, lastSaved);
		this.drafts = { ...this.drafts, [session.id]: session };
		return session;
	}

	#newDraftSession(record: PersistedWorkflowDraft, lastSaved: PersistedWorkflowDraft | null): WorkflowDraftSession {
		const owner = this.#owner;
		let session: WorkflowDraftSession | null = null;
		const isCurrent = () =>
			!this.#destroyed &&
			this.ownerReady &&
			this.#owner === owner &&
			session !== null &&
			this.drafts[record.draftId] === session;
		session = new WorkflowDraftSession(record, {
			...this.deps,
			storage: this.deps.draftStorage,
			editorSettings: () => this.#editorSettings(),
			isCurrent,
			onDefinitionSaved: (definition) => {
				if (!isCurrent()) return;
				this.noteDefinitionSaved(definition);
			},
		}, lastSaved);
		return session;
	}

	#newRunSession(runId: string): WorkflowRunSession {
		let session: WorkflowRunSession | null = null;
		session = new WorkflowRunSession(
			runId,
			this.deps.runApi,
			this.deps.runViewStorage,
			{
				loadEditorRuntime: this.deps.loadEditorRuntime,
				editorSettings: () => this.#editorSettings(),
			},
			{
				receipts: this.#receipts,
				onRunCommitted: (run) => {
					if (
						this.#destroyed ||
						!this.ownerReady ||
						session === null ||
						this.runs[runId] !== session
					) return;
					this.#applyCommittedRun(run);
				},
			},
		);
		return session;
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
