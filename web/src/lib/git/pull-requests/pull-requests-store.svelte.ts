import {
	connectPullRequestRepository,
	getConnectedPullRequest,
	getPullRequestConnections,
	listConnectedPullRequests,
	scanPullRequestRepository,
	type PullRequestDetail,
} from '$lib/api/pull-requests.js';
import * as m from '$lib/paraglide/messages.js';
import type { PortableSingletonController } from '$lib/workspace/portable-singleton-controller.js';
import { errorMessage } from '$lib/utils/error-message.js';
import { untrack } from 'svelte';
import type {
	ConnectPullRequestRepository,
	PullRequestConnection,
} from '$shared/pull-request-browser';
import type { PullRequestSummary } from '$shared/gh';
import { groupInbox, inboxEntryKey, type PullRequestInboxEntry } from './pull-request-inbox.js';
import { PullRequestFileProgress } from './pull-request-file-progress.svelte.js';

export type PullRequestDetailTab = 'overview' | 'changes' | 'checks';

export interface PullRequestBrowserApi {
	connections: typeof getPullRequestConnections;
	connect: typeof connectPullRequestRepository;
	list: typeof listConnectedPullRequests;
	detail: typeof getConnectedPullRequest;
	scan: typeof scanPullRequestRepository;
}

const api: PullRequestBrowserApi = {
	connections: getPullRequestConnections,
	connect: connectPullRequestRepository,
	list: listConnectedPullRequests,
	detail: getConnectedPullRequest,
	scan: scanPullRequestRepository,
};

interface PullRequestsStoreDeps {
	api?: PullRequestBrowserApi;
	onInvalidated?: (listener: (reset: boolean) => void) => () => void;
}

const SCAN_TIMEOUT_MS = 30_000;

function connectionKey(connection: PullRequestConnection): string {
	return JSON.stringify([
		connection.id,
		connection.executorId,
		connection.projectPath,
		connection.repository.host,
		connection.repository.nameWithOwner,
		connection.viewerLogin,
	]);
}

function detailKey(connection: PullRequestConnection, pull: PullRequestSummary): string {
	return JSON.stringify([
		connectionKey(connection),
		pull.number,
		pull.headRefOid,
		pull.updatedAt,
		pull.checksState,
		pull.reviewDecision,
	]);
}

function scanStamp(connection: PullRequestConnection): string {
	return JSON.stringify(connection.scan);
}

export class PullRequestsStore implements PortableSingletonController {
	readonly fileProgress = new PullRequestFileProgress();
	readonly #api: PullRequestBrowserApi;
	readonly #unsubscribe: () => void;
	#visible = false;
	#disposed = false;
	#controller: AbortController | null = null;
	#refreshAgain = false;
	#detailController: AbortController | null = null;
	#detailKey: string | null = null;
	#detailOwner: string | null = null;
	#scanTimer: ReturnType<typeof setTimeout> | null = null;
	#generation = 0;
	readonly #scanRequests = new Map<string, object>();

	connections = $state.raw<PullRequestConnection[]>([]);
	#pulls = $state.raw<ReadonlyMap<string, PullRequestSummary[]>>(new Map());
	#scans = $state.raw<ReadonlyMap<string, { owner: string; stamp: string; deadline: number }>>(
		new Map(),
	);
	ready = $state(false);
	refreshing = $state(false);
	error = $state<string | null>(null);
	#listErrors = $state.raw<ReadonlyMap<string, string>>(new Map());
	scanError = $state<string | null>(null);
	query = $state('');
	repositoryFilter = $state<string | null>(null);
	selectedKey = $state<string | null>(null);
	tab = $state<PullRequestDetailTab>('overview');
	detail = $state.raw<PullRequestDetail | null>(null);
	isDetailLoading = $state(false);
	detailError = $state<string | null>(null);

	constructor(deps: PullRequestsStoreDeps = {}) {
		this.#api = deps.api ?? api;
		this.#unsubscribe =
			deps.onInvalidated?.((reset) => {
				if (reset) this.#reset();
				if (this.#visible) void this.refresh();
			}) ?? (() => {});
	}

	entries = $derived.by<PullRequestInboxEntry[]>(() =>
		this.connections.flatMap((connection) =>
			(this.#pulls.get(connection.id) ?? []).map((pull) => ({ repositoryId: connection.id, pull })),
		),
	);
	groups = $derived(
		groupInbox(this.entries, { query: this.query, repositoryId: this.repositoryFilter }),
	);
	selectedEntry = $derived(
		this.entries.find((entry) => inboxEntryKey(entry) === this.selectedKey) ?? null,
	);
	selectedConnection = $derived(
		this.connections.find((connection) => connection.id === this.selectedEntry?.repositoryId) ??
			null,
	);
	hasSelection = $derived(this.selectedEntry !== null);
	isScanning = $derived(this.#scans.size > 0);
	hasListErrors = $derived(this.#listErrors.size > 0);

	repositoryLabel(id: string): string {
		const connection = this.connections.find((connection) => connection.id === id);
		if (!connection) return '';
		const { host, nameWithOwner } = connection.repository;
		return host === 'github.com' ? nameWithOwner : `${host}/${nameWithOwner}`;
	}

	isScanningRepository(id: string): boolean {
		return this.#scans.has(id);
	}

	setProjectState(): void {}

	setPresentationVisible(visible: boolean): void {
		if (this.#visible === visible || this.#disposed) return;
		this.#visible = visible;
		if (visible) {
			void this.refresh();
			void this.loadDetail();
		} else {
			this.#cancelRefresh();
			this.#cancelDetail();
			this.#stopScanTimer();
		}
	}

	async refresh(): Promise<void> {
		if (!this.#visible || this.#disposed) return;
		if (this.#controller) {
			this.#refreshAgain = true;
			return;
		}
		const controller = new AbortController();
		this.#controller = controller;
		this.refreshing = true;
		this.error = null;
		try {
			const { connections } = await this.#api.connections({ signal: controller.signal });
			if (controller.signal.aborted) return;
			const lists = new Map<string, PullRequestSummary[]>();
			const failures = new Map<string, string>();
			const refreshed: PullRequestConnection[] = [];
			for (let offset = 0; offset < connections.length; offset += 4) {
				const batch = await Promise.all(
					connections.slice(offset, offset + 4).map(async (connection) => {
						try {
							const response = await this.#api.list(connection.id, { signal: controller.signal });
							if (response.connection.id !== connection.id)
								throw new Error(m.pull_request_load_failed());
							return {
								connection: response.connection,
								pulls: response.pulls,
								error: null,
							};
						} catch (error) {
							const previous = this.connections.find((item) => item.id === connection.id);
							const sameOwner = previous && connectionKey(previous) === connectionKey(connection);
							return {
								connection,
								pulls: sameOwner ? (this.#pulls.get(connection.id) ?? []) : [],
								error: errorMessage(error),
							};
						}
					}),
				);
				if (controller.signal.aborted) return;
				for (const result of batch) {
					refreshed.push(result.connection);
					lists.set(result.connection.id, result.pulls);
					if (result.error) failures.set(result.connection.id, result.error);
				}
			}
			this.connections = refreshed;
			this.#pulls = lists;
			this.#listErrors = failures;
			this.ready = true;
			if (this.repositoryFilter && !lists.has(this.repositoryFilter)) this.repositoryFilter = null;
			if (this.selectedKey && !this.selectedEntry) this.clearSelection();
			this.#settleScans();
			void this.loadDetail();
		} catch (error) {
			if (!controller.signal.aborted)
				this.error = errorMessage(error, m.pull_request_load_failed());
		} finally {
			if (this.#controller === controller) {
				this.#controller = null;
				this.refreshing = false;
				if (this.#refreshAgain) {
					this.#refreshAgain = false;
					void this.refresh();
				}
			}
		}
	}

	async connect(input: ConnectPullRequestRepository): Promise<void> {
		const generation = this.#generation;
		await this.#api.connect(input);
		if (generation === this.#generation) await this.refresh();
	}

	async scan(id: string): Promise<void> {
		const connection = this.connections.find((entry) => entry.id === id);
		if (!connection || this.#scans.has(id)) return;
		const request = {};
		this.#scanRequests.set(id, request);
		this.#scans = new Map(this.#scans).set(id, {
			owner: connectionKey(connection),
			stamp: scanStamp(connection),
			deadline: Date.now() + SCAN_TIMEOUT_MS,
		});
		this.scanError = null;
		try {
			await this.#api.scan({ connectionId: id });
			if (this.#scanRequests.get(id) === request) await this.refresh();
		} catch (error) {
			if (this.#scanRequests.get(id) !== request) return;
			const pending = new Map(this.#scans);
			pending.delete(id);
			this.#scans = pending;
			this.scanError = errorMessage(error, m.pull_request_load_failed());
		} finally {
			if (this.#scanRequests.get(id) === request) this.#scanRequests.delete(id);
			this.#queueScanPoll();
		}
	}

	select(entry: PullRequestInboxEntry): void {
		const key = inboxEntryKey(entry);
		if (key === this.selectedKey) return;
		this.clearSelection();
		this.selectedKey = key;
		void this.loadDetail();
	}

	clearSelection(): void {
		this.#cancelDetail();
		this.#detailKey = null;
		this.#detailOwner = null;
		this.selectedKey = null;
		this.tab = 'overview';
		this.fileProgress.selectReview(null);
		this.detail = null;
		this.detailError = null;
	}

	async loadDetail(force = false): Promise<void> {
		const entry = this.selectedEntry;
		const connection = this.selectedConnection;
		if (!this.#visible || !entry || !connection) return;
		const key = detailKey(connection, entry.pull);
		const owner = connectionKey(connection);
		if (!force && key === this.#detailKey && (this.#detailController || this.detail)) return;
		this.#cancelDetail();
		if (
			owner !== this.#detailOwner ||
			(key !== this.#detailKey && this.detail?.headRefOid !== entry.pull.headRefOid)
		) {
			this.detail = null;
			this.fileProgress.selectReview(null);
		}
		const controller = new AbortController();
		this.#detailController = controller;
		this.#detailKey = key;
		this.#detailOwner = owner;
		this.isDetailLoading = true;
		this.detailError = null;
		try {
			const detail = await this.#api.detail(connection, entry.pull.number, {
				signal: controller.signal,
			});
			if (controller.signal.aborted) return;
			if (detail.number !== entry.pull.number) throw new Error(m.pull_request_load_failed());
			this.detail = detail;
			this.fileProgress.selectReview(detail);
		} catch (error) {
			if (!controller.signal.aborted)
				this.detailError = errorMessage(error, m.pull_request_load_failed());
		} finally {
			if (this.#detailController === controller) {
				this.#detailController = null;
				this.isDetailLoading = false;
			}
		}
	}

	#settleScans(): void {
		const pending = new Map(this.#scans);
		for (const [id, scan] of pending) {
			const current = this.connections.find((connection) => connection.id === id);
			if (
				!current ||
				connectionKey(current) !== scan.owner ||
				(current.scan.status !== 'pending' && scanStamp(current) !== scan.stamp)
			)
				pending.delete(id);
			else if (Date.now() >= scan.deadline) {
				pending.delete(id);
				this.scanError = m.pull_request_scan_not_confirmed();
			}
		}
		this.#scans = pending;
		this.#queueScanPoll();
	}

	#queueScanPoll(): void {
		if (!this.#visible || this.#disposed || this.#scans.size === 0 || this.#scanTimer !== null)
			return;
		this.#scanTimer = setTimeout(() => {
			this.#scanTimer = null;
			void this.refresh().finally(() => {
				this.#settleScans();
			});
		}, 1_000);
	}

	#stopScanTimer(): void {
		if (this.#scanTimer !== null) clearTimeout(this.#scanTimer);
		this.#scanTimer = null;
	}

	#cancelRefresh(): void {
		this.#controller?.abort();
		this.#controller = null;
		this.#refreshAgain = false;
		this.refreshing = false;
	}

	#cancelDetail(): void {
		this.#detailController?.abort();
		this.#detailController = null;
		this.isDetailLoading = false;
	}

	#reset(): void {
		this.#generation += 1;
		this.#cancelRefresh();
		this.#stopScanTimer();
		this.#scanRequests.clear();
		this.#scans = new Map();
		this.#pulls = new Map();
		this.#listErrors = new Map();
		this.connections = [];
		this.ready = false;
		this.error = null;
		this.scanError = null;
		this.repositoryFilter = null;
		this.clearSelection();
	}

	dispose(): void {
		this.#disposed = true;
		this.#visible = false;
		this.#unsubscribe();
		untrack(() => this.#reset());
	}
}

export function createPullRequestsStore(deps: PullRequestsStoreDeps): PullRequestsStore {
	return new PullRequestsStore(deps);
}
