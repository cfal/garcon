import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import type {
	WorkflowBundle,
	WorkflowDefinition,
	WorkflowSidebarRun,
} from '$shared/workflow-types';
import type { EditorPresentationSettings } from '$lib/files/editor/code-editor-controller.svelte.js';
import {
	rendererThemeIdFor,
	type RendererThemeId,
	type ThemeRendererPresentation,
} from '$lib/theme/themes.js';
import { createRandomId } from '$lib/utils/random-id.js';
import {
	isWorkflowRunSurface,
	workflowEditorSurface,
	workflowRunSurface,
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
	type WorkflowDecisionDraft,
	type WorkflowRunApi,
	type WorkflowRunViewStorage,
} from './runs/workflow-run-session.svelte.js';
import { WorkflowRunReceipts, type WorkflowRunReceiptStorage } from './runs/workflow-run-receipts.js';
import { isTerminalRunStatus } from './runs/workflow-run-status.js';
import { WorkflowSaveHeads } from './triggers/workflow-save-heads.svelte.js';

export interface WorkflowWorkspaceDeps
	extends Omit<WorkflowDraftSessionDeps, 'editorSettings' | 'storage' | 'isCurrent' | 'onDefinitionSaved'> {
	draftStorage: WorkflowDraftStorage;
	runViewStorage: WorkflowRunViewStorage;
	runReceiptStorage: WorkflowRunReceiptStorage;
	runApi: WorkflowRunApi;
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
	ownerReady = $state(false);
	storedDrafts = $state.raw<readonly { id: string; title: string; edited: boolean }[]>([]);
	#owner: string | null = null;
	#ownerEpoch = $state(0);
	#saveEpoch = $state(0);
	#destroyed = false;
	#saveHeads = $state.raw(new WorkflowSaveHeads());
	readonly #pendingRestore = new Map<string, WorkflowSurfaceDescriptor>();
	readonly #retainedDecisions = new Map<string, ReadonlyMap<string, WorkflowDecisionDraft>>();
	#editorThemeId = $state<RendererThemeId>('standard-light');
	readonly #receipts: WorkflowRunReceipts;

	readonly #publishedStartReceipts = new Map<string, WorkflowStartReceipt>();

	constructor(private readonly deps: WorkflowWorkspaceDeps) {
		this.#receipts = new WorkflowRunReceipts(deps.runReceiptStorage, () => this.#owner);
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
				return;
			}
			if (this.#owner !== null) this.#purge();
			this.#owner = ownerKey;
			this.ownerReady = true;
			this.#ownerEpoch += 1;
			this.#resetSaveHeads();
			this.#saveEpoch += 1;
			this.#restorePending();
			return;
		}
		if (options.verifiedLogout) {
			this.#owner = null;
			this.ownerReady = false;
			this.#ownerEpoch += 1;
			this.#purge();
			this.#resetSaveHeads();
			this.#saveEpoch += 1;
			return;
		}
		if (!this.ownerReady) return;
		this.ownerReady = false;
		this.#ownerEpoch += 1;
	}

	invalidate(): void {
		if (this.#destroyed) return;
		this.#saveHeads.markStale();
	}

	#restorePending(): void {
		const pending = [...this.#pendingRestore.values()];
		this.#pendingRestore.clear();
		if (pending.length > 0) this.restoreSurfaces(pending);
	}

	#resetSaveHeads(): void {
		const previous = this.#saveHeads;
		this.#saveHeads = new WorkflowSaveHeads();
		previous.dispose();
	}

	restoreSurfaces(surfaces: readonly WorkflowSurfaceDescriptor[]): void {
		if (this.#destroyed) return;
		if (!this.ownerReady) {
			for (const surface of surfaces) this.#pendingRestore.set(surface.id, surface);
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

	reconcileRunSessions(placedRunIds: ReadonlySet<string>): void {
		if (this.#destroyed) return;
		this.#releaseDisplacedRuns(placedRunIds);
		for (const [surfaceId, surface] of this.#pendingRestore) {
			if (isWorkflowRunSurface(surface) && !placedRunIds.has(surface.runId)) {
				this.#pendingRestore.delete(surfaceId);
			}
		}
		const unplaced = [...placedRunIds].filter((runId) => !this.runs[runId]);
		if (unplaced.length > 0) this.restoreSurfaces(unplaced.map((runId) => workflowRunSurface(runId)));
	}

	#releaseDisplacedRuns(placedRunIds: ReadonlySet<string>): void {
		const displaced = Object.entries(this.runs).filter(([runId]) => !placedRunIds.has(runId));
		if (displaced.length === 0) return;
		const runs = { ...this.runs };
		for (const [runId, session] of displaced) {
			delete runs[runId];
			this.#retainDecisions(runId, session.unsentDecisions());
			session.dispose();
		}
		this.runs = runs;
	}

	#retainDecisions(runId: string, decisions: ReadonlyMap<string, WorkflowDecisionDraft> | null): void {
		this.#retainedDecisions.delete(runId);
		if (decisions) this.#retainedDecisions.set(runId, decisions);
	}

	retainedDecisionRunIds(): ReadonlySet<string> {
		return new Set(this.#retainedDecisions.keys());
	}

	pruneRetainedDecisions(
		retainedAtFetchStart: ReadonlySet<string>,
		runs: readonly Pick<WorkflowSidebarRun, 'runId' | 'status'>[],
	): void {
		if (this.#destroyed || retainedAtFetchStart.size === 0) return;
		const statuses = new Map(runs.map((run) => [run.runId, run.status]));
		for (const runId of retainedAtFetchStart) {
			const status = statuses.get(runId);
			if (status === undefined || isTerminalRunStatus(status)) this.#retainedDecisions.delete(runId);
		}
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
		this.#retainedDecisions.delete(surface.runId);
		const session = this.runs[surface.runId];
		if (session) {
			const next = { ...this.runs };
			delete next[surface.runId];
			this.runs = next;
			session.dispose();
		}
		this.deps.runViewStorage.remove(surface.runId);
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

	#purge(): void {
		this.libraryOpen = false;
		this.editorDraftId = null;
		for (const session of Object.values(this.drafts)) session.dispose();
		for (const session of Object.values(this.runs)) session.dispose();
		this.drafts = {};
		this.storedDrafts = [];
		this.runs = {};
		this.#pendingRestore.clear();
		this.#retainedDecisions.clear();
		this.deps.draftStorage.removeAll();
		this.deps.runViewStorage.removeAll();
		this.#publishedStartReceipts.clear();
		this.deps.receiptStorage.removeAll();
		this.#receipts.removeAll();
	}

	suspendRequests(): void {
		if (this.#destroyed) return;
		for (const session of Object.values(this.drafts)) {
			session.validation.suspend();
			session.simulation.cancel();
		}
	}

	resumeRequests(): void {
		if (this.#destroyed) return;
		for (const session of Object.values(this.drafts)) session.validation.resume();
		this.invalidateDefinitionCatalog();
	}

	persistAll(): void {
		if (this.#destroyed) return;
		for (const session of Object.values(this.drafts)) session.persistNow();
	}

	destroy(): void {
		if (this.#destroyed) return;
		this.#destroyed = true;
		this.ownerReady = false;
		for (const session of Object.values(this.drafts)) session.dispose();
		for (const session of Object.values(this.runs)) session.dispose();
		this.drafts = {};
		this.runs = {};
		this.#pendingRestore.clear();
		this.#retainedDecisions.clear();
		this.#saveHeads.dispose();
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
		const decisionDrafts = this.#retainedDecisions.get(runId);
		this.#retainedDecisions.delete(runId);
		return new WorkflowRunSession(
			runId,
			this.deps.runApi,
			this.deps.runViewStorage,
			{
				loadEditorRuntime: this.deps.loadEditorRuntime,
				editorSettings: () => this.#editorSettings(),
			},
			{ receipts: this.#receipts, decisionDrafts },
		);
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
