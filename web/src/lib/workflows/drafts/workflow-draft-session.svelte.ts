import { stableJsonStringify } from '$shared/json';
import type {
	WorkflowBundle,
	WorkflowDefinition,
	WorkflowPublishRequest,
	WorkflowSimulateRequest,
	WorkflowSimulateResponse,
	WorkflowSourceRef,
	WorkflowValidateRequest,
	WorkflowValidateResponse,
} from '$shared/workflow-types';
import type {
	CodeEditorController,
	EditorPresentationSettings,
} from '$lib/files/editor/code-editor-controller.svelte.js';
import { WorkflowSourceView } from '../source/workflow-source-view.svelte.js';
import {
	WorkflowIntentReceipt,
	type WorkflowIntentReceiptStorage,
	type WorkflowIntentRefusal,
} from '../launch/workflow-intent-receipt.svelte.js';
import {
	parseStartIntent,
	type WorkflowIntentRecovery,
	type WorkflowStartReceipt,
} from '../launch/workflow-launch.svelte.js';
import { createRandomId } from '$lib/utils/random-id.js';
import {
	WorkflowManifestState,
	type WorkflowManifestDeps,
} from '../manifest/workflow-manifest.svelte.js';
import type { PresentationHostId } from '$lib/workspace/surface-types.js';
import { WorkflowScenarioState } from '../simulation/workflow-scenario.svelte.js';
import { WorkflowSimulationState } from '../simulation/workflow-simulation.svelte.js';
import type {
	WorkflowEditorMarker,
	WorkflowEditorRuntimeModule,
} from '../source/workflow-editor-runtime.js';
import { WorkflowSourceBuffer } from '../source/workflow-source-buffer.svelte.js';
import { canonicalLfText, columnOf, sourceRefRange } from '../source/workflow-source-offsets.js';
import { WorkflowTraceViewState } from '../trace/workflow-trace-view-state.svelte.js';
import { WorkflowValidationState } from '../validation/workflow-validation.svelte.js';
import {
	boundedDraft,
	sameDraftSnapshot,
	type PersistedWorkflowDraft,
	type WorkflowDraftStorage,
	type WorkflowDraftWriteResult,
	type WorkflowEditorPane,
	type WorkflowPublishedLink,
} from './workflow-draft-storage.js';

export const WORKFLOW_DRAFT_PERSIST_DELAY_MS = 300;

export interface WorkflowManifestFileRequest {
	readonly executorId: string;
	readonly projectPath: string;
	readonly relativePath: string;
	readonly origin: PresentationHostId;
	readonly line?: number;
	readonly column?: number;
}

const EMPTY_BUNDLE: WorkflowBundle = { entry: '', files: {} };

export interface WorkflowPublishIntent {
	readonly definitionId: string;
	readonly expectedRevision: number | null;
	readonly name: string;
	readonly bundleDigest: string;
}

export type WorkflowPublishResult =
	| { readonly ok: true; readonly definition: WorkflowDefinition }
	| {
			readonly ok: false;
			readonly message: string;
			readonly refusal: WorkflowIntentRefusal | null;
	  };

function parsePublishIntent(value: unknown): WorkflowPublishIntent | null {
	if (typeof value !== 'object' || value === null) return null;
	const source = value as Record<string, unknown>;
	const expectedRevision = source.expectedRevision;
	if (
		typeof source.definitionId !== 'string' ||
		typeof source.name !== 'string' ||
		typeof source.bundleDigest !== 'string' ||
		(expectedRevision !== null &&
			(typeof expectedRevision !== 'number' || !Number.isSafeInteger(expectedRevision)))
	) {
		return null;
	}
	return {
		definitionId: source.definitionId,
		expectedRevision,
		name: source.name,
		bundleDigest: source.bundleDigest,
	};
}

export function draftReceiptScope(ownerKey: string | null, draftId: string, intent: 'start' | 'publish'): string {
	return JSON.stringify([ownerKey, 'draft', draftId, intent]);
}

export interface WorkflowDraftSessionDeps {
	publishDefinition?(request: WorkflowPublishRequest): Promise<WorkflowDefinition>;
	manifest?: Omit<WorkflowManifestDeps, 'onCaptured' | 'onChange'>;
	openFile?(request: WorkflowManifestFileRequest): void;
	validate(request: WorkflowValidateRequest, signal: AbortSignal): Promise<WorkflowValidateResponse>;
	simulate(request: WorkflowSimulateRequest, signal: AbortSignal): Promise<WorkflowSimulateResponse>;
	storage: WorkflowDraftStorage;
	receiptStorage: WorkflowIntentReceiptStorage;
	editorSettings(): EditorPresentationSettings;
	loadEditorRuntime(): Promise<WorkflowEditorRuntimeModule>;
	validationDelayMs?: number;
	persistDelayMs?: number;
}

export class WorkflowDraftSession {
	readonly id: string;
	readonly ownerKey: string | null;
	readonly entry: string;
	readonly semanticsVersion: WorkflowBundle['semanticsVersion'];
	readonly helpers: Readonly<Record<string, string>>;
	title = $state('');
	pane = $state<WorkflowEditorPane>('source');
	sourceRatio = $state(0.5);
	published = $state.raw<WorkflowPublishedLink | null>(null);
	persistResult = $state<WorkflowDraftWriteResult>('saved');
	publishing = $state(false);
	readonly startReceipt: WorkflowStartReceipt;
	readonly publishReceipt: WorkflowIntentReceipt<WorkflowPublishIntent>;
	readonly source: WorkflowSourceBuffer;
	readonly view: WorkflowSourceView;
	readonly manifest: WorkflowManifestState | null;
	readonly scenario: WorkflowScenarioState;
	readonly validation: WorkflowValidationState;
	readonly simulation: WorkflowSimulationState;
	readonly traceView: WorkflowTraceViewState;
	#persistTimer: ReturnType<typeof setTimeout> | null = null;
	#lastSaved: PersistedWorkflowDraft | null;
	#lastLocalSnapshot: PersistedWorkflowDraft | null;
	#disposed = false;
	readonly #unsubscribeSource: () => void;

	constructor(
		record: PersistedWorkflowDraft,
		private readonly deps: WorkflowDraftSessionDeps,
		lastSaved: PersistedWorkflowDraft | null = null,
	) {
		this.id = record.draftId;
		this.ownerKey = record.ownerKey;
		this.entry = record.entry;
		this.semanticsVersion = record.semanticsVersion;
		this.helpers = record.helpers;
		this.title = record.title;
		this.pane = record.pane;
		this.sourceRatio = record.sourceRatio;
		this.published = record.published;
		this.source = new WorkflowSourceBuffer(record.entry, record.content);
		this.source.baseline = record.baseline;
		this.source.dirty = record.baseline !== record.content;
		this.startReceipt = new WorkflowIntentReceipt(
			deps.receiptStorage,
			draftReceiptScope(this.ownerKey, this.id, 'start'),
			parseStartIntent,
		);
		this.publishReceipt = new WorkflowIntentReceipt(
			deps.receiptStorage,
			draftReceiptScope(this.ownerKey, this.id, 'publish'),
			parsePublishIntent,
		);
		this.manifest =
			record.manifest && deps.manifest
				? new WorkflowManifestState(record.manifest, {
						...deps.manifest,
						onCaptured: () => void this.validation.flush(),
						onChange: () => this.schedulePersist(),
					})
				: null;
		this.view = new WorkflowSourceView(this.source, {
			loadEditorRuntime: deps.loadEditorRuntime,
			editorSettings: deps.editorSettings,
			onSave: () => this.save(),
			markers: () => this.#markers(),
		});
		const persist = () => this.schedulePersist();
		this.scenario = new WorkflowScenarioState(record.scenario, persist);
		this.traceView = new WorkflowTraceViewState(record.trace, () => {
			this.#syncMarkers();
			persist();
		});
		this.validation = new WorkflowValidationState({
			validate: deps.validate,
			currentBundle: () => this.bundle,
			currentRevision: () => this.revision,
			onResult: () => this.#syncMarkers(),
			delayMs: deps.validationDelayMs,
		});
		this.simulation = new WorkflowSimulationState(this.scenario, {
			simulate: deps.simulate,
			currentBundle: () => this.bundle,
			currentRevision: () => this.revision,
			inputSchema: () => this.validation.result?.response.program?.inputs ?? null,
			onResult: () => this.#syncMarkers(),
		});
		this.#unsubscribeSource = this.source.onChange(() => {
			this.validation.schedule();
			this.schedulePersist();
		});
		this.#lastSaved = lastSaved;
		this.#lastLocalSnapshot = lastSaved ? boundedDraft(this.record()) : null;
		if (this.hasBundle) this.validation.schedule();
	}

	get revision(): number {
		return this.manifest ? this.manifest.revision : this.source.bufferVersion;
	}

	get hasBundle(): boolean {
		return this.manifest ? this.manifest.bundle !== null : true;
	}

	get bundle(): WorkflowBundle {
		if (this.manifest) return this.manifest.bundle ?? EMPTY_BUNDLE;
		return {
			entry: this.entry,
			files: { ...this.helpers, [this.entry]: this.#entryText() },
			...(this.semanticsVersion === undefined ? {} : { semanticsVersion: this.semanticsVersion }),
		};
	}

	#entryText(): string {
		const content = this.source.content;
		const baseline = this.source.baseline;
		if (content === baseline || canonicalLfText(content) === canonicalLfText(baseline)) return baseline;
		return content;
	}

	get dirty(): boolean {
		return this.source.dirty;
	}

	get displayName(): string {
		return this.title || this.validation.result?.response.program?.name || '';
	}

	get canSimulate(): boolean {
		const manifest = this.manifest;
		return (
			this.simulation.activity !== 'running' &&
			(!manifest || (manifest.bundle !== null && !manifest.capturing && !manifest.stale))
		);
	}

	get canCheck(): boolean {
		const manifest = this.manifest;
		return !manifest || (manifest.bundle !== null && !manifest.capturing && !manifest.stale);
	}

	checkNow(): void {
		if (this.canCheck) void this.validation.flush();
	}

	simulate(options: { pinned?: boolean } = {}): void {
		if (this.canSimulate) void this.simulation.run(options);
	}

	get canLaunch(): boolean {
		const result = this.validation.result;
		if (this.manifest && (!this.manifest.bundle || this.manifest.capturing || this.manifest.stale)) {
			return false;
		}
		return (
			result !== null &&
			this.validation.status === 'idle' &&
			this.validation.isCurrent(this.bundle) &&
			result.response.program !== undefined &&
			this.validation.errorCount === 0
		);
	}

	get editor(): CodeEditorController | null {
		return this.view.editor;
	}

	setPane(pane: WorkflowEditorPane): void {
		if (this.pane === pane) return;
		this.pane = pane;
		this.schedulePersist();
	}

	setSourceRatio(ratio: number): void {
		const next = Math.min(0.8, Math.max(0.2, ratio));
		if (next === this.sourceRatio) return;
		this.sourceRatio = next;
		this.schedulePersist();
	}

	setTitle(title: string): void {
		if (this.title === title) return;
		this.title = title;
		this.schedulePersist();
	}

	#publishKey(name: string, asNew: boolean): string | null {
		const digest = this.validation.result?.response.bundleDigest;
		if (!digest || !this.canLaunch || !name) return null;
		const target = asNew ? null : this.published;
		return stableJsonStringify([name, target && { definitionId: target.definitionId, revision: target.revision }, digest]);
	}

	publishRecovery(name: string, asNew: boolean): WorkflowIntentRecovery {
		if (!this.publishReceipt.pending) return 'none';
		return this.publishReceipt.matches(this.#publishKey(name, asNew)) ? 'retry' : 'blocked';
	}

	async publish(name: string, asNew: boolean): Promise<WorkflowPublishResult> {
		const publishDefinition = this.deps.publishDefinition;
		const digest = this.validation.result?.response.bundleDigest;
		const key = this.#publishKey(name, asNew);
		if (this.publishing || !publishDefinition || !digest || key === null) {
			return { ok: false, message: '', refusal: null };
		}
		const existing = asNew ? null : this.published;
		const bundle = this.bundle;
		const shown = this.publishReceipt.pending?.requestId ?? null;
		const claim = this.publishReceipt.claim(key, shown, () => ({
			definitionId: existing?.definitionId ?? createRandomId(),
			expectedRevision: existing?.revision ?? null,
			name,
			bundleDigest: digest,
		}));
		if (!claim.ok) return { ok: false, message: '', refusal: claim.refusal };
		const { receipt } = claim;
		this.publishing = true;
		try {
			const definition = await publishDefinition({
				requestId: receipt.requestId,
				definitionId: receipt.intent.definitionId,
				...(receipt.intent.expectedRevision === null
					? {}
					: { expectedRevision: receipt.intent.expectedRevision }),
				name: receipt.intent.name,
				bundle,
			});
			this.publishReceipt.settle(receipt);
			this.setTitle(name);
			this.setPublished({ definitionId: definition.definitionId, revision: definition.revision, bundleDigest: definition.bundleDigest });
			return { ok: true, definition };
		} catch (error) {
			this.publishReceipt.settle(receipt, error);
			return {
				ok: false,
				message: error instanceof Error ? error.message : String(error),
				refusal: null,
			};
		} finally {
			this.publishing = false;
		}
	}

	setPublished(link: WorkflowPublishedLink): void {
		this.published = link;
		this.source.markBaseline();
		this.persistNow();
	}

	save(): void {
		this.persistNow();
	}

	showSource(ref: WorkflowSourceRef, origin: PresentationHostId): boolean {
		const manifest = this.manifest;
		if (manifest) {
			if (!manifest.paths.includes(ref.relativeFile) || !this.deps.openFile) return false;
			const document = manifest.documentFor(ref.relativeFile);
			this.deps.openFile({
				executorId: manifest.executorId,
				projectPath: document?.canonicalFileRootPath ?? manifest.rootPath ?? manifest.projectPath,
				relativePath: document?.relativePath ?? ref.relativeFile,
				origin,
				line: ref.line,
			});
			return true;
		}
		if (ref.relativeFile !== this.entry) return false;
		const text = canonicalLfText(this.source.content);
		const range = sourceRefRange(text, ref);
		const column = range ? columnOf(text, range.from) : 1;
		this.setPane('source');
		this.view.revealLine(ref.line, column);
		this.editor?.focus();
		return true;
	}

	schedulePersist(): void {
		if (this.#disposed) return;
		if (this.#persistTimer) clearTimeout(this.#persistTimer);
		this.#persistTimer = setTimeout(() => {
			this.#persistTimer = null;
			this.persistNow();
		}, this.deps.persistDelayMs ?? WORKFLOW_DRAFT_PERSIST_DELAY_MS);
	}

	persistNow(): void {
		if (this.#disposed) return;
		if (this.#persistTimer) clearTimeout(this.#persistTimer);
		this.#persistTimer = null;
		const snapshot = boundedDraft(this.record());
		if (sameDraftSnapshot(snapshot, this.#lastLocalSnapshot)) {
			this.persistResult = 'saved';
			return;
		}
		this.persistResult = this.deps.storage.write(snapshot, this.#lastSaved);
		if (this.persistResult === 'saved') this.#lastSaved = this.#lastLocalSnapshot = snapshot;
	}

	get persistFailed(): boolean {
		return this.persistResult !== 'saved';
	}

	record(): PersistedWorkflowDraft {
		return {
			version: 1,
			draftId: this.id,
			ownerKey: this.ownerKey,
			title: this.title,
			entry: this.entry,
			...(this.semanticsVersion === undefined ? {} : { semanticsVersion: this.semanticsVersion }),
			helpers: this.helpers,
			content: this.source.content,
			baseline: this.source.baseline,
			scenario: this.scenario.snapshot(),
			trace: this.traceView.snapshot(),
			pane: this.pane,
			sourceRatio: this.sourceRatio,
			published: this.published,
			manifest: this.manifest?.snapshot() ?? null,
		};
	}

	dispose(): void {
		if (this.#disposed) return;
		this.persistNow();
		this.#disposed = true;
		this.#unsubscribeSource();
		this.validation.dispose();
		this.simulation.dispose();
		this.manifest?.dispose();
		this.view.dispose();
	}

	discard(): void {
		this.dispose();
		this.deps.storage.remove(this.id);
		this.deps.receiptStorage.remove(draftReceiptScope(this.ownerKey, this.id, 'start'));
		this.deps.receiptStorage.remove(draftReceiptScope(this.ownerKey, this.id, 'publish'));
	}

	#syncMarkers(): void {
		if (!this.#disposed) this.view.syncMarkers();
	}

	#markers(): WorkflowEditorMarker[] {
		const result = this.validation.result;
		const bundle = this.bundle;
		if (this.manifest || !result || !this.validation.isCurrent(bundle)) return [];
		const text = bundle.files[this.entry];
		const markers: WorkflowEditorMarker[] = [];
		for (const diagnostic of result.response.diagnostics) {
			const ref = diagnostic.source;
			if (!ref || ref.relativeFile !== this.entry) continue;
			if (ref.bundleDigest !== result.response.bundleDigest) continue;
			const range = sourceRefRange(text, ref);
			if (range) markers.push({ ...range, kind: diagnostic.severity, message: diagnostic.message });
		}
		const selected = this.traceView.selectedId
			? this.simulation.model.byId.get(this.traceView.selectedId)
			: null;
		const traceRef = selected?.source;
		if (
			traceRef &&
			traceRef.relativeFile === this.entry &&
			traceRef.bundleDigest === result.response.bundleDigest
		) {
			const range = sourceRefRange(text, traceRef);
			if (range) markers.push({ ...range, kind: 'trace', message: '' });
		}
		return markers;
	}
}
