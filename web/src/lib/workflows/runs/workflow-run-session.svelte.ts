import { stableJsonStringify, type JsonObject } from '$shared/json';
import type {
	WorkflowAbandonRequest,
	WorkflowAddOperationRequest,
	WorkflowBudgetPreviewRequest,
	WorkflowBundle,
	WorkflowBundleResponse,
	WorkflowDecideRequest,
	WorkflowExtendBudgetRequest,
	WorkflowItemRequest,
	WorkflowPreviewResponse,
	WorkflowRetryRequest,
	WorkflowRunAdditions,
	WorkflowRun,
	WorkflowRunCommand,
	WorkflowRunDetail,
	WorkflowRunResponse,
	WorkflowRunStatus,
	WorkflowSourceRef,
} from '$shared/workflow-types';
import { isAbortError } from '$lib/utils/is-abort-error.js';
import { createRandomId } from '$lib/utils/random-id.js';
import type { EditorPresentationSettings } from '$lib/files/editor/code-editor-controller.svelte.js';
import { isDefiniteWorkflowRejection } from '../launch/workflow-intent-receipt.svelte.js';
import type { WorkflowEditorRuntimeModule } from '../source/workflow-editor-runtime.js';
import { WorkflowSourceBuffer } from '../source/workflow-source-buffer.svelte.js';
import { canonicalLfText, columnOf, sourceRefRange } from '../source/workflow-source-offsets.js';
import { WorkflowSourceView } from '../source/workflow-source-view.svelte.js';
import { buildWorkflowTraceModel, type WorkflowTraceModel } from '../trace/workflow-trace-model.js';
import {
	parseTraceViewSnapshot,
	WorkflowTraceViewState,
	type WorkflowTraceViewSnapshot,
} from '../trace/workflow-trace-view-state.svelte.js';

export const WORKFLOW_RUN_POLL_INTERVAL_MS = 4_000;
export const WORKFLOW_RUN_MAX_TRACE_PAGES = 10;
const TRACE_CHAIN_ATTEMPTS = 3;

export type WorkflowRunAction =
	| 'decide'
	| 'add-item'
	| 'add-operation'
	| 'stop'
	| 'retry'
	| 'abandon'
	| 'archive'
	| 'extend-budget';

export interface WorkflowRunActionError {
	readonly action: WorkflowRunAction;
	readonly message: string;
	readonly outcomeUnknown: boolean;
}

export type WorkflowRunPane = 'trace' | 'source';

export interface WorkflowDecisionDraft {
	readonly choice: string;
	readonly fields: Readonly<Record<string, string>>;
}

export interface WorkflowRunViewSnapshot {
	readonly trace: WorkflowTraceViewSnapshot;
	readonly pane: WorkflowRunPane;
	readonly selectedFile: string | null;
}

export interface WorkflowRunViewStorage {
	read(runId: string): WorkflowRunViewSnapshot | null;
	write(runId: string, snapshot: WorkflowRunViewSnapshot): void;
	remove(runId: string): void;
	removeAll(): void;
}

export interface WorkflowRunApi {
	getRun(runId: string, cursor: string | undefined, signal: AbortSignal): Promise<WorkflowRunDetail>;
	getBundle(digest: string, signal: AbortSignal): Promise<WorkflowBundleResponse>;
	decide(request: WorkflowDecideRequest): Promise<WorkflowRunResponse>;
	addItem(request: WorkflowItemRequest): Promise<WorkflowRunResponse>;
	addOperation(request: WorkflowAddOperationRequest): Promise<WorkflowRunResponse>;
	stop(request: WorkflowRunCommand): Promise<WorkflowRunResponse>;
	retry(request: WorkflowRetryRequest): Promise<WorkflowRunResponse>;
	abandon(request: WorkflowAbandonRequest): Promise<WorkflowRunResponse>;
	archive(request: WorkflowRunCommand): Promise<WorkflowRunResponse>;
	previewBudget(request: WorkflowBudgetPreviewRequest, signal: AbortSignal): Promise<WorkflowPreviewResponse>;
	extendBudget(request: WorkflowExtendBudgetRequest): Promise<WorkflowRunResponse>;
}

const TERMINAL_RUN_STATUSES = new Set<WorkflowRunStatus>([
	'completed',
	'failed',
	'stopped',
	'abandoned',
]);

export function isTerminalRunStatus(status: WorkflowRunStatus): boolean {
	return TERMINAL_RUN_STATUSES.has(status);
}

function isAbandonable(run: WorkflowRun): boolean {
	return !run.archived && (!isTerminalRunStatus(run.status) || run.status === 'stopped');
}

export function parseRunViewSnapshot(value: unknown): WorkflowRunViewSnapshot | null {
	if (typeof value !== 'object' || value === null) return null;
	const source = value as Record<string, unknown>;
	return {
		trace: parseTraceViewSnapshot(source.trace) ?? { view: 'graph', selectedId: null, camera: null },
		pane: source.pane === 'source' ? 'source' : 'trace',
		selectedFile: typeof source.selectedFile === 'string' ? source.selectedFile : null,
	};
}

interface WorkflowTraceChain {
	readonly detail: WorkflowRunDetail;
	readonly pages: number;
}

function addOpenSignals(
	target: Record<string, string[]>,
	page: WorkflowRunAdditions | undefined,
): void {
	for (const [producerId, signals] of Object.entries(page?.openSignals ?? {})) {
		target[producerId] = [...new Set([...(target[producerId] ?? []), ...signals])];
	}
}

function sameDetail(current: WorkflowRunDetail, next: WorkflowRunDetail): boolean {
	return JSON.stringify(current) === JSON.stringify(next);
}

export interface WorkflowRunSourceDeps {
	loadEditorRuntime(): Promise<WorkflowEditorRuntimeModule>;
	editorSettings(): EditorPresentationSettings;
}

export class WorkflowRunSession {
	detail = $state.raw<WorkflowRunDetail | null>(null);
	loading = $state(false);
	loadError = $state<string | null>(null);
	bundle = $state.raw<WorkflowBundle | null>(null);
	bundleError = $state<string | null>(null);
	pane = $state<WorkflowRunPane>('trace');
	selectedFile = $state<string | null>(null);
	pendingAction = $state<WorkflowRunAction | null>(null);
	traceStale = $state(false);
	actionError = $state.raw<WorkflowRunActionError | null>(null);
	sourceView = $state.raw<WorkflowSourceView | null>(null);
	readonly traceView: WorkflowTraceViewState;
	#bundleDigest: string | null = null;
	#bundleRequest: string | null = null;
	#pagesLoaded = $state(0);
	#pageTarget = 1;
	#reloadRequested = false;
	#load: Promise<void> | null = null;
	#controller: AbortController | null = null;
	#bundleController: AbortController | null = null;
	#disposed = false;
	readonly #intentIds = new Map<string, string>();
	readonly #decisionDrafts = new Map<string, WorkflowDecisionDraft>();
	readonly #model = $derived.by(() => {
		const detail = this.detail;
		return buildWorkflowTraceModel('live', detail?.trace ?? [], detail?.pending ?? [], {
			runActive: detail ? !isTerminalRunStatus(detail.run.status) : false,
			runAbandonable: detail ? detail.outstanding.canAbandon && isAbandonable(detail.run) : false,
			additions: detail?.additions,
		});
	});

	constructor(
		readonly runId: string,
		private readonly api: WorkflowRunApi,
		private readonly storage: WorkflowRunViewStorage,
		private readonly sourceDeps: WorkflowRunSourceDeps,
		private readonly onRunCommitted: (run: WorkflowRun) => void = () => {},
	) {
		const snapshot = storage.read(runId);
		this.pane = snapshot?.pane ?? 'trace';
		this.selectedFile = snapshot?.selectedFile ?? null;
		this.traceView = new WorkflowTraceViewState(snapshot?.trace ?? null, () => {
			this.sourceView?.syncMarkers();
			this.#persist();
		});
	}

	get model(): WorkflowTraceModel {
		return this.#model;
	}

	get run(): WorkflowRun | null {
		return this.detail?.run ?? null;
	}

	get active(): boolean {
		const run = this.run;
		return run !== null && !isTerminalRunStatus(run.status);
	}

	get hasMoreTrace(): boolean {
		return this.detail?.nextCursor !== undefined && this.#pagesLoaded < WORKFLOW_RUN_MAX_TRACE_PAGES;
	}

	get traceLimitReached(): boolean {
		return this.detail?.nextCursor !== undefined && this.#pagesLoaded >= WORKFLOW_RUN_MAX_TRACE_PAGES;
	}

	get actionsLocked(): boolean {
		return this.pendingAction !== null || this.traceStale;
	}

	get canArchive(): boolean {
		const detail = this.detail;
		return detail !== null && !detail.run.archived && detail.outstanding.canArchive;
	}

	get unresolvedUnknownAttempts(): number {
		const detail = this.detail;
		if (!detail || detail.run.archived || detail.run.status === 'abandoned') return 0;
		return detail.outstanding.unknownAttempts;
	}

	setPane(pane: WorkflowRunPane): void {
		if (this.pane === pane) return;
		this.pane = pane;
		this.#persist();
	}

	selectFile(path: string): void {
		if (this.selectedFile === path) return;
		this.selectedFile = path;
		this.#replaceSourceView();
		this.#persist();
	}

	canShowSource(ref: WorkflowSourceRef): boolean {
		const bundle = this.bundle;
		return bundle !== null && ref.bundleDigest === this.#bundleDigest && ref.relativeFile in bundle.files;
	}

	showSource(ref: WorkflowSourceRef): boolean {
		const bundle = this.bundle;
		if (!bundle || !this.canShowSource(ref)) return false;
		const text = canonicalLfText(bundle.files[ref.relativeFile]);
		const range = sourceRefRange(text, ref);
		this.selectFile(ref.relativeFile);
		this.setPane('source');
		this.sourceView?.revealLine(ref.line, range ? columnOf(text, range.from) : 1);
		return true;
	}

	refresh(): Promise<void> {
		if (this.#disposed) return Promise.resolve();
		this.#reloadRequested = true;
		this.#load ??= this.#drainReloads();
		return this.#load;
	}

	poll(): void {
		const detail = this.detail;
		if (this.#load || detail?.run.archived) return;
		const settling =
			detail !== null && (detail.outstanding.claimedAttempts > 0 || this.unresolvedUnknownAttempts > 0);
		if (detail && !this.active && !this.traceStale && !settling) return;
		void this.refresh();
	}

	loadMoreTrace(): Promise<void> {
		if (!this.hasMoreTrace) return Promise.resolve();
		this.#pageTarget = this.#pagesLoaded + 1;
		return this.refresh();
	}

	decisionDraft(operationId: string): WorkflowDecisionDraft | null {
		return this.#decisionDrafts.get(operationId) ?? null;
	}

	saveDecisionDraft(operationId: string, draft: WorkflowDecisionDraft): void {
		if (!this.#disposed) this.#decisionDrafts.set(operationId, draft);
	}

	async decide(operationId: string, choice: string, fields: JsonObject): Promise<boolean> {
		const decided = await this.#mutate('decide', ['decide', operationId, choice, fields], (requestId) =>
			this.api.decide({ requestId, runId: this.runId, operationId, choice, fields }),
		);
		if (decided) this.#decisionDrafts.delete(operationId);
		return decided;
	}

	addItem(producerOperationId: string, signalId: string, key: string, data: JsonObject): Promise<boolean> {
		return this.#mutate('add-item', ['add-item', producerOperationId, signalId, key, data], (requestId) =>
			this.api.addItem({ requestId, runId: this.runId, producerOperationId, signalId, key, data }),
		);
	}

	addOperation(causeOperationId: string, actionId: string, data: JsonObject): Promise<boolean> {
		return this.#mutate('add-operation', ['add-operation', causeOperationId, actionId, data], (requestId) =>
			this.api.addOperation({ requestId, runId: this.runId, causeOperationId, actionId, data }),
		);
	}

	stop(): Promise<boolean> {
		return this.#mutate('stop', ['stop'], (requestId) =>
			this.api.stop({ requestId, runId: this.runId }),
		);
	}

	retry(operationId: string, attempt: number): Promise<boolean> {
		return this.#mutate('retry', ['retry', operationId, attempt], (requestId) =>
			this.api.retry({ requestId, runId: this.runId, operationId, attempt }),
		);
	}

	abandon(operationId: string, attempt: number): Promise<boolean> {
		const journalVersion = this.run?.journalVersion;
		if (journalVersion === undefined) return Promise.resolve(false);
		return this.#mutate('abandon', ['abandon', operationId, attempt, journalVersion], (requestId) =>
			this.api.abandon({
				requestId,
				runId: this.runId,
				operationId,
				attempt,
				journalVersion,
				confirm: true,
			}),
		);
	}

	archive(): Promise<boolean> {
		return this.#mutate('archive', ['archive'], (requestId) =>
			this.api.archive({ requestId, runId: this.runId }),
		);
	}

	previewBudget(
		maxLaunches: number,
		journalVersion: number,
		signal: AbortSignal,
	): Promise<WorkflowPreviewResponse> {
		return this.api.previewBudget(
			{ runId: this.runId, journalVersion, budget: { maxLaunches } },
			signal,
		);
	}

	extendBudget(
		preview: WorkflowPreviewResponse,
		journalVersion: number,
		confirmBypass: boolean,
	): Promise<boolean> {
		const budget = preview.budget;
		return this.#mutate(
			'extend-budget',
			['extend-budget', preview.previewDigest, journalVersion, budget.maxLaunches, confirmBypass],
			(requestId) =>
				this.api.extendBudget({
					requestId,
					runId: this.runId,
					journalVersion,
					budget,
					previewDigest: preview.previewDigest,
					confirmBypass,
				}),
		);
	}

	dismissActionError(): void {
		this.actionError = null;
	}

	dispose(): void {
		this.#disposed = true;
		this.#controller?.abort();
		this.#bundleController?.abort();
		this.#decisionDrafts.clear();
		this.sourceView?.dispose();
		this.sourceView = null;
	}

	forget(): void {
		this.dispose();
		this.storage.remove(this.runId);
	}

	async #mutate(
		action: WorkflowRunAction,
		intent: readonly unknown[],
		send: (requestId: string) => Promise<WorkflowRunResponse>,
	): Promise<boolean> {
		if (this.pendingAction || this.#disposed) return false;
		const key = stableJsonStringify(intent);
		const requestId = this.#intentIds.get(key) ?? createRandomId();
		this.#intentIds.set(key, requestId);
		this.pendingAction = action;
		this.actionError = null;
		try {
			const response = await send(requestId);
			this.#intentIds.delete(key);
			if (this.#disposed) return true;
			this.onRunCommitted(response.run);
			const detail = this.detail;
			if (detail && response.run.journalVersion >= detail.run.journalVersion) {
				this.detail = { ...detail, run: response.run };
			}
			void this.refresh();
			return true;
		} catch (error) {
			const definite = isDefiniteWorkflowRejection(error);
			if (definite) this.#intentIds.delete(key);
			if (!this.#disposed) {
				this.actionError = {
					action,
					message: error instanceof Error ? error.message : String(error),
					outcomeUnknown: !definite,
				};
				if (!definite) void this.refresh();
			}
			return false;
		} finally {
			this.pendingAction = null;
		}
	}

	async #drainReloads(): Promise<void> {
		this.loading = true;
		try {
			while (this.#reloadRequested && !this.#disposed) {
				this.#reloadRequested = false;
				await this.#reload();
			}
		} finally {
			this.#load = null;
			this.loading = false;
		}
	}

	async #reload(): Promise<void> {
		const controller = new AbortController();
		this.#controller = controller;
		try {
			let chain = await this.#readTraceChain(this.#pageTarget, controller.signal);
			for (let attempt = 1; chain === null && attempt < TRACE_CHAIN_ATTEMPTS; attempt += 1) {
				chain = await this.#readTraceChain(this.#pageTarget, controller.signal);
			}
			if (this.#disposed) return;
			this.loadError = null;
			this.traceStale = chain === null;
			if (chain === null) return;
			this.#publish(chain);
			void this.#ensureBundle(chain.detail.run.bundleDigest);
		} catch (error) {
			if (this.#disposed || isAbortError(error)) return;
			this.loadError = error instanceof Error ? error.message : String(error);
		} finally {
			if (this.#controller === controller) this.#controller = null;
		}
	}

	async #readTraceChain(target: number, signal: AbortSignal): Promise<WorkflowTraceChain | null> {
		const first = await this.api.getRun(this.runId, undefined, signal);
		const trace = [...first.trace];
		const pending = [...first.pending];
		const openSignals: Record<string, string[]> = {};
		addOpenSignals(openSignals, first.additions);
		let cursor = first.nextCursor;
		let pages = 1;
		while (cursor !== undefined && pages < target) {
			const page = await this.api.getRun(this.runId, cursor, signal);
			if (page.run.journalVersion !== first.run.journalVersion) return null;
			trace.push(...page.trace);
			const pendingIds = new Set(pending.map((entry) => entry.operationId));
			pending.push(...page.pending.filter((entry) => !pendingIds.has(entry.operationId)));
			addOpenSignals(openSignals, page.additions);
			cursor = page.nextCursor;
			pages += 1;
		}
		const { additions, ...head } = first;
		const detail: WorkflowRunDetail = {
			...head,
			trace,
			pending,
			nextCursor: cursor,
			...(additions ? { additions: { actionIds: additions.actionIds, openSignals } } : {}),
		};
		return { detail, pages };
	}

	#publish({ detail, pages }: WorkflowTraceChain): void {
		const current = this.detail;
		if (current && detail.run.journalVersion < current.run.journalVersion) return;
		this.#pagesLoaded = pages;
		const pendingIds = new Set(detail.pending.map((entry) => entry.operationId));
		for (const operationId of this.#decisionDrafts.keys()) {
			if (!pendingIds.has(operationId)) this.#decisionDrafts.delete(operationId);
		}
		if (current && sameDetail(current, detail)) return;
		this.detail = detail;
	}

	async #ensureBundle(digest: string): Promise<void> {
		if ((this.bundle && this.#bundleDigest === digest) || this.#bundleRequest === digest) return;
		this.#bundleController?.abort();
		const controller = new AbortController();
		this.#bundleController = controller;
		this.#bundleRequest = digest;
		try {
			const response = await this.api.getBundle(digest, controller.signal);
			if (this.#disposed || controller.signal.aborted) return;
			this.#bundleDigest = response.bundleDigest;
			this.bundle = response.bundle;
			this.bundleError = null;
			if (!this.selectedFile || !(this.selectedFile in response.bundle.files)) {
				this.selectedFile = response.bundle.entry;
			}
			this.#replaceSourceView();
		} catch (error) {
			if (this.#disposed || isAbortError(error)) return;
			this.bundleError = error instanceof Error ? error.message : String(error);
		} finally {
			if (this.#bundleController === controller) {
				this.#bundleController = null;
				this.#bundleRequest = null;
			}
		}
	}

	#replaceSourceView(): void {
		const bundle = this.bundle;
		const path = this.selectedFile;
		if (this.sourceView?.buffer.relativePath === path) return;
		this.sourceView?.dispose();
		this.sourceView = null;
		if (!bundle || !path || !(path in bundle.files) || this.#disposed) return;
		const view = new WorkflowSourceView(new WorkflowSourceBuffer(path, bundle.files[path], true), {
			...this.sourceDeps,
			markers: () => {
				const node = this.traceView.selectedId
					? this.model.byId.get(this.traceView.selectedId)
					: null;
				const ref = node?.source;
				if (!ref || ref.relativeFile !== path || ref.bundleDigest !== this.#bundleDigest) return [];
				const range = sourceRefRange(canonicalLfText(bundle.files[path]), ref);
				return range ? [{ ...range, kind: 'trace' as const, message: '' }] : [];
			},
		});
		this.sourceView = view;
	}

	#persist(): void {
		if (this.#disposed) return;
		this.storage.write(this.runId, {
			trace: this.traceView.snapshot(),
			pane: this.pane,
			selectedFile: this.selectedFile,
		});
	}
}
