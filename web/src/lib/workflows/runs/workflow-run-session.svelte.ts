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
	WorkflowSettings,
	WorkflowTraceOperation,
} from '$shared/workflow-types';
import { isAbortError } from '$lib/utils/is-abort-error.js';
import type { EditorPresentationSettings } from '$lib/files/editor/code-editor-controller.svelte.js';
import { isDefiniteWorkflowRejection } from '../launch/workflow-intent-receipt.svelte.js';
import {
	memoryRunReceiptStorage,
	WorkflowRunReceipts,
	workflowStopRequestId,
	type WorkflowReceiptRefusal,
	type WorkflowRunReceipt,
} from './workflow-run-receipts.js';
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
export const WORKFLOW_TRACE_WINDOW_PAGES = 10;
export const WORKFLOW_RUN_UNRESOLVED_LIMIT = 16;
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
	readonly refusal: WorkflowReceiptRefusal | null;
}

export interface WorkflowRunSessionOptions {
	readonly receipts?: WorkflowRunReceipts;
	readonly onRunCommitted?: (run: WorkflowRun) => void;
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

export function parseRunViewSnapshot(value: unknown): WorkflowRunViewSnapshot | null {
	if (typeof value !== 'object' || value === null) return null;
	const source = value as Record<string, unknown>;
	return {
		trace: parseTraceViewSnapshot(source.trace) ?? { view: 'graph', selectedId: null, camera: null },
		pane: source.pane === 'source' ? 'source' : 'trace',
		selectedFile: typeof source.selectedFile === 'string' ? source.selectedFile : null,
	};
}

interface WorkflowMutationIdentity {
	readonly requestId: string;
	settle(): void;
	keepUnresolved(): void;
	releaseArchived(): void;
}

interface WorkflowTraceWindow {
	readonly start: string | undefined;
	readonly pages: number;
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
	stopping = $state(false);
	traceStale = $state(false);
	actionError = $state.raw<WorkflowRunActionError | null>(null);
	sourceView = $state.raw<WorkflowSourceView | null>(null);
	readonly traceView: WorkflowTraceViewState;
	#bundleDigest: string | null = null;
	#bundleRequest: string | null = null;
	#traceWindowIndex = $state(0);
	#pagesLoaded = $state(0);
	#windows = $state.raw<readonly WorkflowTraceWindow[]>([{ start: undefined, pages: 1 }]);
	#publishedWindow = $state.raw<WorkflowTraceWindow | null>(null);
	#reloadRequested = false;
	#load: Promise<void> | null = null;
	#controller: AbortController | null = null;
	#bundleController: AbortController | null = null;
	#disposed = false;
	readonly #receipts: WorkflowRunReceipts;
	readonly #receiptOwner: string | null;
	readonly #unresolved = new Map<string, WorkflowRunReceipt>();
	readonly #onRunCommitted: (run: WorkflowRun) => void;
	readonly #decisionDrafts = new Map<string, WorkflowDecisionDraft>();
	readonly #model = $derived.by(() => {
		const detail = this.detail;
		return buildWorkflowTraceModel('live', detail?.trace ?? [], detail?.pending ?? [], {
			runActive: detail ? !isTerminalRunStatus(detail.run.status) : false,
			runAbandonable:
				detail !== null &&
				detail.outstanding.canAbandon &&
				!detail.run.archived &&
				detail.run.status !== 'abandoned',
			additions: detail?.additions,
		});
	});

	constructor(
		readonly runId: string,
		private readonly api: WorkflowRunApi,
		private readonly storage: WorkflowRunViewStorage,
		private readonly sourceDeps: WorkflowRunSourceDeps,
		options: WorkflowRunSessionOptions = {},
	) {
		this.#receipts = options.receipts ?? new WorkflowRunReceipts(memoryRunReceiptStorage(), () => runId);
		this.#receiptOwner = this.#receipts.ownerKey;
		this.#onRunCommitted = options.onRunCommitted ?? (() => {});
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

	get traceWindowIndex(): number {
		return this.#traceWindowIndex;
	}

	get hasMoreTrace(): boolean {
		return (
			this.#windowSettled &&
			this.detail?.nextCursor !== undefined &&
			this.#pagesLoaded < WORKFLOW_TRACE_WINDOW_PAGES
		);
	}

	get hasNextTraceWindow(): boolean {
		return (
			this.#windowSettled &&
			this.detail?.nextCursor !== undefined &&
			this.#pagesLoaded >= WORKFLOW_TRACE_WINDOW_PAGES
		);
	}

	get hasPreviousTraceWindow(): boolean {
		return this.#windowSettled && this.#windows.length > 1;
	}

	get #currentWindow(): WorkflowTraceWindow {
		return this.#windows[this.#windows.length - 1];
	}

	get #windowSettled(): boolean {
		return this.#publishedWindow === this.#currentWindow;
	}

	get actionsLocked(): boolean {
		return this.pendingAction !== null || this.stopping || this.traceStale;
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
		const current = this.#currentWindow;
		this.#windows = [...this.#windows.slice(0, -1), { start: current.start, pages: this.#pagesLoaded + 1 }];
		return this.refresh();
	}

	showNextTraceWindow(): Promise<void> {
		const start = this.detail?.nextCursor;
		if (!this.hasNextTraceWindow || start === undefined) return Promise.resolve();
		this.#windows = [...this.#windows, { start, pages: 1 }];
		this.#controller?.abort();
		return this.refresh();
	}

	showPreviousTraceWindow(): Promise<void> {
		if (!this.hasPreviousTraceWindow) return Promise.resolve();
		this.#windows = this.#windows.slice(0, -1);
		this.#controller?.abort();
		return this.refresh();
	}

	decisionDraft(operationId: string): WorkflowDecisionDraft | null {
		return this.#decisionDrafts.get(operationId) ?? null;
	}

	saveDecisionDraft(operationId: string, draft: WorkflowDecisionDraft): void {
		if (!this.#disposed) this.#decisionDrafts.set(operationId, draft);
	}

	async approveBypass(operationId: string, bypassSettings: WorkflowSettings): Promise<boolean> {
		const pending = this.detail?.pending.find((item) => item.operationId === operationId);
		if (!pending?.pendingBypass || this.actionsLocked || !this.active || this.detail?.run.archived) return false;
		if (stableJsonStringify(pending.pendingBypass) !== stableJsonStringify(bypassSettings)) return false;
		const key = stableJsonStringify(['approve-bypass', operationId, bypassSettings]);
		return this.#perform('decide', () => this.#singleUseIdentity(key), (requestId) =>
			this.api.decide({ requestId, runId: this.runId, operationId, choice: '', fields: {}, approveBypass: true, bypassSettings }),
		);
	}

	async decide(operationId: string, choice: string, fields: JsonObject): Promise<boolean> {
		const detail = this.detail;
		if (
			this.actionsLocked ||
			!detail ||
			!this.active ||
			detail.run.archived ||
			!detail.pending.some((item) => item.operationId === operationId && item.kind === 'user_decision' && !item.pendingBypass)
		) {
			return false;
		}
		const key = stableJsonStringify(['decide', operationId, choice, fields]);
		const decided = await this.#perform('decide', () => this.#singleUseIdentity(key), (requestId) =>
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

	async stop(): Promise<boolean> {
		if (this.stopping || this.#disposed) return false;
		const requestId = workflowStopRequestId(this.runId);
		const identity: WorkflowMutationIdentity = {
			requestId,
			settle: () => {},
			keepUnresolved: () => {},
			releaseArchived: () => {},
		};
		this.stopping = true;
		this.actionError = null;
		try {
			return this.#acknowledge(identity, await this.api.stop({ requestId, runId: this.runId }));
		} catch (error) {
			this.#reject('stop', identity, error);
			return false;
		} finally {
			this.stopping = false;
		}
	}

	retry(operationId: string, attempt: number): Promise<boolean> {
		const capabilities = this.model.byId.get(operationId)?.capabilities;
		if (this.actionsLocked || capabilities?.kind !== 'live' || capabilities.retryAttempt !== attempt) {
			return Promise.resolve(false);
		}
		return this.#mutate('retry', ['retry', operationId, attempt], (requestId) =>
			this.api.retry({ requestId, runId: this.runId, operationId, attempt }),
		);
	}

	canAbandonAttempt(operationId: string, attempt: number): boolean {
		const capabilities = this.model.byId.get(operationId)?.capabilities;
		return capabilities?.kind === 'live' && capabilities.abandonAttempt === attempt;
	}

	abandon(operationId: string, attempt: number): Promise<boolean> {
		const journalVersion = this.run?.journalVersion;
		if (journalVersion === undefined || this.actionsLocked || !this.canAbandonAttempt(operationId, attempt)) {
			return Promise.resolve(false);
		}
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
		if (this.actionsLocked || !this.canArchive) return Promise.resolve(false);
		return this.#perform(
			'archive',
			() => this.#singleUseIdentity(stableJsonStringify(['archive'])),
			(requestId) => this.api.archive({ requestId, runId: this.runId }),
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
		this.#unresolved.clear();
		this.sourceView?.dispose();
		this.sourceView = null;
	}

	forget(): void {
		this.dispose();
		this.storage.remove(this.runId);
	}

	#mutate(
		action: WorkflowRunAction,
		intent: readonly unknown[],
		send: (requestId: string) => Promise<WorkflowRunResponse>,
	): Promise<boolean> {
		return this.#perform(action, () => this.#durableIdentity(intent), send);
	}

	#durableIdentity(intent: readonly unknown[]): WorkflowMutationIdentity | WorkflowReceiptRefusal {
		const key = stableJsonStringify(intent);
		const pinned = this.#unresolved.get(key);
		if (pinned && !this.#receipts.ownedByCurrentOwner(pinned)) return 'receipt-stale';
		if (!pinned && this.#unresolved.size >= WORKFLOW_RUN_UNRESOLVED_LIMIT) return 'receipts-full';
		const receipt = pinned ?? this.#receipts.claim(this.runId, key);
		if (receipt.refusal) return receipt.refusal;
		return {
			requestId: receipt.requestId,
			settle: () => {
				this.#receipts.release(this.runId, key, receipt);
				if (this.#unresolved.get(key)?.requestId === receipt.requestId) this.#unresolved.delete(key);
			},
			keepUnresolved: () => {
				if (!this.#disposed) this.#unresolved.set(key, receipt);
			},
			releaseArchived: () => this.#releaseArchivedReceipts(),
		};
	}

	#singleUseIdentity(key: string): WorkflowMutationIdentity | WorkflowReceiptRefusal {
		const receipt = this.#receipts.singleUseIdentity(this.runId, key);
		if (receipt.refusal) return receipt.refusal;
		return {
			requestId: receipt.requestId,
			settle: () => this.#receipts.release(this.runId, key, receipt),
			keepUnresolved: () => {},
			releaseArchived: () => this.#releaseArchivedReceipts(),
		};
	}

	#releaseArchivedReceipts(): void {
		this.#receipts.releaseRun(this.runId, this.#receiptOwner);
		this.#unresolved.clear();
	}

	async #perform(
		action: WorkflowRunAction,
		identify: () => WorkflowMutationIdentity | WorkflowReceiptRefusal,
		send: (requestId: string) => Promise<WorkflowRunResponse>,
	): Promise<boolean> {
		if (this.pendingAction || this.stopping || this.#disposed) return false;
		const identity =
			this.#receiptOwner !== this.#receipts.ownerKey
				? 'receipt-stale'
				: this.#receiptOwner === null
					? 'receipt-unrecorded'
					: identify();
		if (typeof identity === 'string') {
			this.actionError = { action, message: '', outcomeUnknown: false, refusal: identity };
			return false;
		}
		this.pendingAction = action;
		this.actionError = null;
		try {
			return this.#acknowledge(identity, await send(identity.requestId));
		} catch (error) {
			this.#reject(action, identity, error);
			return false;
		} finally {
			this.pendingAction = null;
		}
	}

	#acknowledge(identity: WorkflowMutationIdentity, response: WorkflowRunResponse): boolean {
		identity.settle();
		if (this.#disposed || this.#receiptOwner !== this.#receipts.ownerKey) return true;
		const detail = this.detail;
		if (response.run.archived) identity.releaseArchived();
		if (!detail?.run.archived || response.run.archived) this.#onRunCommitted(response.run);
		if (detail && this.#acceptSummary(response.run, detail.run)) {
			this.detail = { ...detail, run: response.run };
		}
		void this.refresh();
		return true;
	}

	#reject(action: WorkflowRunAction, identity: WorkflowMutationIdentity, error: unknown): void {
		const definite = isDefiniteWorkflowRejection(error);
		if (definite) identity.settle();
		if (this.#disposed || this.#receiptOwner !== this.#receipts.ownerKey) return;
		if (!definite) identity.keepUnresolved();
		this.actionError = {
			action,
			message: error instanceof Error ? error.message : String(error),
			outcomeUnknown: !definite,
			refusal: null,
		};
		const staleAbandon =
			definite && action === 'abandon' && error.status === 409 && error.errorCode === 'WORKFLOW_CONFLICT';
		if (staleAbandon) this.traceStale = true;
		if (!definite || staleAbandon) void this.refresh();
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
		const traceWindow = this.#currentWindow;
		const windowIndex = this.#windows.length - 1;
		try {
			let chain = await this.#readTraceChain(traceWindow, controller.signal);
			for (let attempt = 1; chain === null && attempt < TRACE_CHAIN_ATTEMPTS; attempt += 1) {
				chain = await this.#readTraceChain(traceWindow, controller.signal);
			}
			if (
				this.#disposed ||
				this.#receiptOwner !== this.#receipts.ownerKey ||
				traceWindow !== this.#currentWindow
			) return;
			this.loadError = null;
			this.traceStale = chain === null;
			if (chain === null) return;
			this.#publish(chain, traceWindow, windowIndex);
			void this.#ensureBundle(chain.detail.run.bundleDigest);
		} catch (error) {
			if (this.#disposed || isAbortError(error)) return;
			this.loadError = error instanceof Error ? error.message : String(error);
		} finally {
			if (this.#controller === controller) this.#controller = null;
		}
	}

	async #readTraceChain(
		traceWindow: WorkflowTraceWindow,
		signal: AbortSignal,
	): Promise<WorkflowTraceChain | null> {
		const first = await this.api.getRun(this.runId, undefined, signal);
		const trace: WorkflowTraceOperation[] = [];
		const openSignals: Record<string, string[]> = {};
		let cursor = traceWindow.start;
		let pages = 0;
		if (traceWindow.start === undefined) {
			trace.push(...first.trace);
			addOpenSignals(openSignals, first.additions);
			cursor = first.nextCursor;
			pages = 1;
		}
		while (cursor !== undefined && pages < traceWindow.pages) {
			const page = await this.api.getRun(this.runId, cursor, signal);
			if (page.run.journalVersion !== first.run.journalVersion) return null;
			trace.push(...page.trace);
			addOpenSignals(openSignals, page.additions);
			cursor = page.nextCursor;
			pages += 1;
		}
		const { additions, ...head } = first;
		const detail: WorkflowRunDetail = {
			...head,
			trace,
			nextCursor: cursor,
			...(additions ? { additions: { actionIds: additions.actionIds, openSignals } } : {}),
		};
		return { detail, pages };
	}

	#publish(
		{ detail, pages }: WorkflowTraceChain,
		traceWindow: WorkflowTraceWindow,
		windowIndex: number,
	): void {
		const current = this.detail;
		if (current && !this.#acceptSummary(detail.run, current.run)) return;
		this.#pagesLoaded = pages;
		this.#publishedWindow = traceWindow;
		this.#traceWindowIndex = windowIndex;
		if (detail.run.archived) this.#releaseArchivedReceipts();
		const pendingIds = new Set(detail.pending.map((entry) => entry.operationId));
		for (const operationId of this.#decisionDrafts.keys()) {
			if (!pendingIds.has(operationId)) this.#decisionDrafts.delete(operationId);
		}
		if (current && sameDetail(current, detail)) return;
		this.detail = detail;
		if (!current && this.pane === 'trace' && this.traceView.selectedId === null && detail.pending.length) {
			const firstDecision = this.model.nodes.find((node) =>
				node.capabilities.kind === 'live' && node.capabilities.canDecide);
			if (firstDecision) this.traceView.select(firstDecision.id);
		}
	}

	#acceptSummary(next: WorkflowRun, current: WorkflowRun): boolean {
		return next.journalVersion >= current.journalVersion && (!current.archived || next.archived);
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
