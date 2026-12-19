import { ApiError } from '$lib/api/client.js';
import {
	getExecutorScriptPolicy,
	setExecutorScriptPermissions,
} from '$lib/api/script-permissions';
import { canDispatchAuthenticated, getAuthToken } from '$lib/auth/session';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { errorMessage } from '$lib/utils/error-message.js';
import { isRemoteExecutorId, type ExecutorSnapshot } from '$shared/executors';
import {
	CLI_PERMISSION_KEYS,
	type CliDefaults,
	type CliPermissions,
	type ExecutorScriptLimits,
	type ExecutorScriptPolicySnapshot,
	type SetExecutorScriptPermissionsRequest,
} from '$shared/script-permissions';

const MAX_REMOTE_READS = 4;

export interface ExecutorPermissionsTransport {
	read(executorId: string, signal: AbortSignal): Promise<ExecutorScriptPolicySnapshot>;
	write(
		executorId: string,
		request: SetExecutorScriptPermissionsRequest,
		signal: AbortSignal,
	): Promise<ExecutorScriptPolicySnapshot>;
}

export interface ExecutorPermissionsAuth {
	token(): string | null;
	canDispatch(): boolean;
}

export type ExecutorPermissionsExecutors = Pick<ExecutorsStore, 'executors' | 'onChanged'>;

export interface ExecutorPermissionsDraft {
	scriptLimits: ExecutorScriptLimits;
	cliPermissions: CliPermissions;
	allowExecutorManagement: boolean;
}

export type ExecutorPermissionsChanges = Partial<ExecutorPermissionsDraft> &
	Pick<SetExecutorScriptPermissionsRequest, 'reviewedCliDefaults'>;

export interface ExecutorPermissionsConflict {
	readonly base: ExecutorScriptPolicySnapshot;
	readonly current: ExecutorScriptPolicySnapshot | null;
}

export type ExecutorPermissionsLoadStatus = 'loading' | 'ready' | 'unavailable';

export interface ExecutorPermissionsRow {
	readonly executorId: string;
	readonly executor: ExecutorSnapshot;
	readonly ready: boolean;
	readonly status: ExecutorPermissionsLoadStatus;
	readonly loading: boolean;
	readonly saving: boolean;
	readonly defaultsChanged: boolean;
	readonly snapshot: ExecutorScriptPolicySnapshot | null;
	readonly loadError: string | null;
	readonly saveError: string | null;
	readonly conflict: ExecutorPermissionsConflict | null;
	readonly uncertain: boolean;
	readonly stale: boolean;
	readonly canSave: boolean;
}

export type ExecutorPermissionsSaveOutcome =
	| { kind: 'saved'; snapshot: ExecutorScriptPolicySnapshot }
	| {
			kind: 'conflict';
			base: ExecutorScriptPolicySnapshot;
			current: ExecutorScriptPolicySnapshot | null;
			error: string | null;
	  }
	| { kind: 'rejected'; error: string; errorCode: string | null }
	| { kind: 'uncertain'; error: string | null }
	| { kind: 'blocked'; reason: 'unavailable' | 'busy' | 'review-required' | 'stale' };

export interface ExecutorPermissionsSessionOptions {
	executors: ExecutorPermissionsExecutors;
	refreshWorkspace?: () => Promise<void>;
	transport?: ExecutorPermissionsTransport;
	auth?: ExecutorPermissionsAuth;
}

type LoadStaleReason = 'superseded' | 'auth' | 'executor';

type LoadResult =
	| { kind: 'loaded'; dispatchedAt: number; snapshot: ExecutorScriptPolicySnapshot }
	| { kind: 'failed'; error: string | null }
	| { kind: 'stale'; reason: LoadStaleReason };

interface InternalRowState {
	generation: number;
	instanceId: string | null;
	authToken: string | null;
	status: ExecutorPermissionsLoadStatus;
	snapshotDispatchedAt: number;
	snapshot: ExecutorScriptPolicySnapshot | null;
	loadError: string | null;
	saveError: string | null;
	saving: boolean;
	conflict: ExecutorPermissionsConflict | null;
	uncertain: boolean;
	stale: boolean;
}

interface LoadQueueEntry {
	purpose: 'load' | 'revalidate';
	executorId: string;
	generation: number;
	resolve: (result: LoadResult) => void;
}

interface ActiveRead {
	executorId: string;
	generation: number;
	controller: AbortController;
}

interface ActiveWrite {
	generation: number;
	controller: AbortController;
}

const defaultTransport: ExecutorPermissionsTransport = {
	read: getExecutorScriptPolicy,
	write: setExecutorScriptPermissions,
};

const defaultAuth: ExecutorPermissionsAuth = {
	token: getAuthToken,
	canDispatch: canDispatchAuthenticated,
};

export function normalizeCliPermissions(policy: CliPermissions): CliPermissions {
	if (policy.mode !== 'custom') return { mode: policy.mode };
	const normalized: Extract<CliPermissions, { mode: 'custom' }> = { mode: 'custom' };
	if (policy.scope !== undefined) normalized.scope = policy.scope;
	if (policy.rules !== undefined) normalized.rules = { ...policy.rules };
	return normalized;
}

function isConflictFailure(error: unknown): boolean {
	return (
		error instanceof ApiError &&
		(error.errorCode === 'SCRIPT_POLICY_CHANGED' || error.status === 409)
	);
}

function isDefiniteRejection(error: unknown): boolean {
	return (
		error instanceof ApiError &&
		error.status >= 400 &&
		error.status < 500 &&
		error.status !== 408 &&
		error.status !== 425 &&
		error.status !== 429 &&
		error.status !== 409
	);
}

export class ExecutorPermissionsSession {
	readonly #options: {
		executors: ExecutorPermissionsExecutors;
		refreshWorkspace: ExecutorPermissionsSessionOptions['refreshWorkspace'];
		transport: ExecutorPermissionsTransport;
		auth: ExecutorPermissionsAuth;
	};
	#records = $state.raw<Record<string, InternalRowState>>({});
	#disposed = $state(false);
	#stopExecutors: (() => void) | null = null;
	#nextGeneration = 0;
	#defaultsChangedAt = $state(0);
	#defaults: CliDefaults | undefined;
	#pumping = false;
	#queue: LoadQueueEntry[] = [];
	readonly #loadEntries = new Map<
		string,
		{ generation: number; resolve: (result: LoadResult) => void }
	>();
	readonly #activeReads = new Map<string, ActiveRead>();
	readonly #writes = new Map<string, ActiveWrite>();

	rows = $derived.by<ExecutorPermissionsRow[]>(() => {
		if (this.#disposed) return [];
		return this.#options.executors.executors
			.filter((executor) => executor.kind === 'remote' && isRemoteExecutorId(executor.id))
			.map((executor) => this.#rowFor(executor));
	});

	constructor(options: ExecutorPermissionsSessionOptions) {
		this.#options = {
			executors: options.executors,
			refreshWorkspace: options.refreshWorkspace,
			transport: options.transport ?? defaultTransport,
			auth: options.auth ?? defaultAuth,
		};
		this.#stopExecutors = this.#options.executors.onChanged(() => this.#reconcile());
		this.#reconcile();
	}

	observeCliDefaults(defaults: CliDefaults): void {
		const previous = this.#defaults;
		this.#defaults = defaults;
		if (
			previous &&
			(previous.scope !== defaults.scope ||
				CLI_PERMISSION_KEYS.some((key) => previous.rules[key] !== defaults.rules[key]))
		) {
			this.#defaultsChangedAt = this.#allocateGeneration();
		}
	}

	#needsRevalidation(snapshot: ExecutorScriptPolicySnapshot, dispatchedAt: number): boolean {
		const defaults = this.#defaults;
		if (!defaults || dispatchedAt >= this.#defaultsChangedAt) return false;
		const { cliPermissions: policy, effectiveCliPermissions: effective } = snapshot;
		if (policy.mode !== 'global' && policy.mode !== 'custom') return false;
		if (policy.mode === 'global' && effective.scope !== defaults.scope) return true;
		return CLI_PERMISSION_KEYS.some(
			(key) =>
				(policy.rules?.[key] ?? 'global') === 'global' &&
				effective.rules[key] !== (defaults.rules[key] ?? 'deny'),
		);
	}

	row(executorId: string): ExecutorPermissionsRow | undefined {
		return this.rows.find((row) => row.executorId === executorId);
	}

	async reload(executorId: string): Promise<void> {
		if (this.#disposed) return;
		const row = this.#records[executorId];
		if (!row || row.saving || !this.#remoteExecutor(executorId)) return;
		await this.#startLoad(executorId);
	}

	async save(
		executorId: string,
		changes: ExecutorPermissionsChanges,
	): Promise<ExecutorPermissionsSaveOutcome> {
		if (this.#disposed) return { kind: 'blocked', reason: 'stale' };
		const executor = this.#remoteExecutor(executorId);
		if (!executor) return { kind: 'blocked', reason: 'unavailable' };
		const row = this.#records[executorId];
		if (!row) return { kind: 'blocked', reason: 'unavailable' };
		if (row.saving) return { kind: 'blocked', reason: 'busy' };
		if (row.conflict || row.uncertain)
			return { kind: 'blocked', reason: 'review-required' };
		if (row.stale || this.#isReplaced(row, executor))
			return { kind: 'blocked', reason: 'stale' };
		if (row.status !== 'ready' || !row.snapshot)
			return { kind: 'blocked', reason: 'unavailable' };
		const authToken = this.#options.auth.token();
		if (!this.#options.auth.canDispatch() || authToken !== row.authToken) {
			this.#invalidateAuth(executorId);
			return { kind: 'blocked', reason: 'stale' };
		}
		const base = row.snapshot;
		const request: SetExecutorScriptPermissionsRequest = {
			policyRevision: base.policyRevision,
			scriptLimits: changes.scriptLimits
				? { allowWorkspaceReads: changes.scriptLimits.allowWorkspaceReads }
				: { allowWorkspaceReads: base.scriptLimits.allowWorkspaceReads },
			cliPermissions: normalizeCliPermissions(changes.cliPermissions ?? base.cliPermissions),
			allowExecutorManagement:
				changes.allowExecutorManagement ?? base.allowExecutorManagement,
		};
		if (changes.reviewedCliDefaults) request.reviewedCliDefaults = changes.reviewedCliDefaults;
		const generation = row.generation;
		const controller = new AbortController();
		this.#writes.set(executorId, { generation, controller });
		this.#patch(executorId, { saving: true, saveError: null });
		try {
			const dispatchedAt = this.#allocateGeneration();
			const saved = await this.#options.transport.write(executorId, request, controller.signal);
			return this.#acceptSaved(
				executorId,
				generation,
				authToken,
				controller,
				saved,
				dispatchedAt,
			);
		} catch (error) {
			return this.#handleWriteFailure(
				executorId,
				generation,
				authToken,
				controller,
				base,
				error,
			);
		} finally {
			if (this.#writes.get(executorId)?.controller === controller)
				this.#writes.delete(executorId);
			const current = this.#records[executorId];
			if (current?.generation === generation && current.saving)
				this.#patch(executorId, { saving: false });
		}
	}

	acceptReview(executorId: string): boolean {
		const row = this.#records[executorId];
		if (!row || !row.conflict?.current || row.status !== 'ready') return false;
		this.#patch(executorId, { conflict: null, saveError: null });
		return true;
	}

	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.#stopExecutors?.();
		this.#stopExecutors = null;
		for (const entry of this.#queue) entry.resolve({ kind: 'stale', reason: 'superseded' });
		this.#queue = [];
		for (const pending of this.#loadEntries.values())
			pending.resolve({ kind: 'stale', reason: 'superseded' });
		this.#loadEntries.clear();
		for (const active of this.#activeReads.values()) active.controller.abort();
		this.#activeReads.clear();
		for (const write of this.#writes.values()) write.controller.abort();
		this.#writes.clear();
		this.#records = {};
	}

	#acceptSaved(
		executorId: string,
		generation: number,
		authToken: string | null,
		controller: AbortController,
		saved: ExecutorScriptPolicySnapshot,
		dispatchedAt: number,
	): ExecutorPermissionsSaveOutcome {
		if (!this.#isCurrentWrite(executorId, generation, controller))
			return { kind: 'blocked', reason: 'stale' };
		if (!this.#executorStillCurrent(executorId))
			return { kind: 'blocked', reason: 'stale' };
		if (!this.#authStillCurrent(authToken)) {
			this.#invalidateAuth(executorId, true);
			return { kind: 'uncertain', error: null };
		}
		if (saved.executorId !== executorId) {
			this.#patch(executorId, { saving: false, uncertain: true, saveError: null });
			return { kind: 'uncertain', error: null };
		}
		if (this.#needsRevalidation(saved, dispatchedAt)) {
			this.#patch(executorId, { saving: false, snapshot: null });
			void this.#startLoad(executorId, 'revalidate');
			return { kind: 'saved', snapshot: saved };
		}
		this.#patch(executorId, {
			snapshot: saved,
			snapshotDispatchedAt: dispatchedAt,
			status: 'ready',
			loadError: null,
			saveError: null,
			conflict: null,
			uncertain: false,
			stale: false,
			authToken,
		});
		return { kind: 'saved', snapshot: saved };
	}

	async #handleWriteFailure(
		executorId: string,
		generation: number,
		authToken: string | null,
		controller: AbortController,
		base: ExecutorScriptPolicySnapshot,
		error: unknown,
	): Promise<ExecutorPermissionsSaveOutcome> {
		if (!this.#isCurrentWrite(executorId, generation, controller))
			return { kind: 'blocked', reason: 'stale' };
		if (!this.#executorStillCurrent(executorId))
			return { kind: 'blocked', reason: 'stale' };
		if (!this.#authStillCurrent(authToken)) {
			this.#invalidateAuth(executorId, true);
			return { kind: 'uncertain', error: null };
		}
		if (isConflictFailure(error)) {
			this.#patch(executorId, {
				saving: false,
				saveError: null,
				status: 'loading',
				loadError: null,
				conflict: { base, current: null },
			});
			if (this.#writes.get(executorId)?.controller === controller)
				this.#writes.delete(executorId);
			const [result] = await Promise.all([
				this.#startLoad(executorId),
				this.#options.refreshWorkspace?.(),
			]);
			const currentRow = this.#records[executorId];
			const current = currentRow?.conflict?.current ?? null;
			const refreshError = current
				? null
				: (currentRow?.loadError ?? (result.kind === 'failed' ? result.error : null));
			return { kind: 'conflict', base, current, error: refreshError };
		}
		const message = errorMessage(error);
		if (isDefiniteRejection(error)) {
			const stale = error instanceof ApiError && (error.status === 404 || error.status === 401);
			this.#patch(executorId, {
				saving: false,
				saveError: message,
				...(stale ? { stale: true } : {}),
			});
			return {
				kind: 'rejected',
				error: message,
				errorCode: error instanceof ApiError ? (error.errorCode ?? null) : null,
			};
		}
		this.#patch(executorId, {
			saving: false,
			saveError: message,
			uncertain: true,
		});
		return { kind: 'uncertain', error: message };
	}

	#reconcile(): void {
		if (this.#disposed) return;
		const remotes = this.#options.executors.executors.filter(
			(executor) => executor.kind === 'remote' && isRemoteExecutorId(executor.id),
		);
		const known = new Set(remotes.map((executor) => executor.id));
		for (const executorId of Object.keys(this.#records)) {
			if (!known.has(executorId)) this.#removeRow(executorId);
		}
		for (const executor of remotes) {
			const row = this.#records[executor.id];
			if (!row) {
				this.#createRow(executor);
				continue;
			}
			if (this.#isReplaced(row, executor)) {
				this.#replaceRow(executor);
				continue;
			}
			if (executor.instanceId !== null && row.instanceId === null)
				this.#patch(executor.id, { instanceId: executor.instanceId });
		}
	}

	#createRow(executor: ExecutorSnapshot): void {
		this.#records = {
			...this.#records,
			[executor.id]: {
				generation: this.#allocateGeneration(),
				instanceId: executor.instanceId,
				authToken: null,
				status: 'loading',
				snapshot: null,
				snapshotDispatchedAt: 0,
				loadError: null,
				saveError: null,
				saving: false,
				conflict: null,
				uncertain: false,
				stale: false,
			},
		};
		void this.#startLoad(executor.id);
	}

	#replaceRow(executor: ExecutorSnapshot): void {
		this.#cancelLoad(executor.id, 'superseded');
		this.#cancelWrite(executor.id);
		this.#createRow(executor);
	}

	#removeRow(executorId: string): void {
		this.#cancelLoad(executorId, 'superseded');
		this.#cancelWrite(executorId);
		const next = { ...this.#records };
		delete next[executorId];
		this.#records = next;
	}

	#startLoad(
		executorId: string,
		purpose: LoadQueueEntry['purpose'] = 'load',
	): Promise<LoadResult> {
		if (this.#disposed) return Promise.resolve({ kind: 'stale', reason: 'superseded' });
		const row = this.#records[executorId];
		if (!row) return Promise.resolve({ kind: 'stale', reason: 'executor' });
		this.#cancelLoad(executorId, 'superseded');
		const generation = this.#allocateGeneration();
		this.#patch(executorId, {
			generation,
			status: 'loading',
			loadError: null,
			stale: false,
		});
		const promise = new Promise<LoadResult>((resolve) => {
			this.#loadEntries.set(executorId, { generation, resolve });
			this.#queue.push({ executorId, generation, resolve, purpose });
		});
		this.#pump();
		return promise;
	}

	#pump(): void {
		if (this.#pumping) return;
		this.#pumping = true;
		try {
			while (
				!this.#disposed &&
				this.#activeReads.size < MAX_REMOTE_READS &&
				this.#queue.length > 0
			) {
				const entry = this.#queue.shift();
				if (!entry) break;
				const pending = this.#loadEntries.get(entry.executorId);
				const row = this.#records[entry.executorId];
				if (
					!pending ||
					pending.generation !== entry.generation ||
					!row ||
					row.generation !== entry.generation
				) {
					entry.resolve({ kind: 'stale', reason: 'superseded' });
					continue;
				}
				const executor = this.#remoteExecutor(entry.executorId);
				if (!executor) {
					this.#loadEntries.delete(entry.executorId);
					entry.resolve({ kind: 'stale', reason: 'executor' });
					continue;
				}
				const controller = new AbortController();
				const key = `${entry.executorId}:${entry.generation}`;
				this.#activeReads.set(key, {
					executorId: entry.executorId,
					generation: entry.generation,
					controller,
				});
				const authToken = this.#options.auth.token();
				void this.#runRead(entry, controller, authToken, key);
			}
		} finally {
			this.#pumping = false;
		}
	}

	async #runRead(
		entry: LoadQueueEntry,
		controller: AbortController,
		authToken: string | null,
		key: string,
	): Promise<void> {
		let result: LoadResult;
		try {
			const dispatchedAt = this.#allocateGeneration();
			const snapshot = await this.#options.transport.read(
				entry.executorId,
				controller.signal,
			);
			if (!this.#isCurrentLoad(entry)) {
				result = { kind: 'stale', reason: 'superseded' };
			} else if (!this.#authStillCurrent(authToken)) {
				result = { kind: 'stale', reason: 'auth' };
			} else if (!this.#executorStillCurrent(entry.executorId)) {
				result = { kind: 'stale', reason: 'executor' };
			} else if (snapshot.executorId !== entry.executorId) {
				result = { kind: 'failed', error: 'Invalid executor permission snapshot' };
			} else {
				result = { kind: 'loaded', snapshot, dispatchedAt };
			}
		} catch (error) {
			if (!this.#isCurrentLoad(entry) || controller.signal.aborted)
				result = { kind: 'stale', reason: 'superseded' };
			else result = { kind: 'failed', error: errorMessage(error) };
		}
		if (result.kind === 'loaded' && this.#needsRevalidation(result.snapshot, result.dispatchedAt)) {
			if (entry.purpose === 'load') {
				return this.#runRead({ ...entry, purpose: 'revalidate' }, controller, authToken, key);
			}
			result = { kind: 'failed', error: null };
		}
		this.#activeReads.delete(key);
		this.#finishLoad(entry, result, authToken);
		entry.resolve(result);
		this.#pump();
	}

	#finishLoad(
		entry: LoadQueueEntry,
		result: LoadResult,
		authToken: string | null,
	): void {
		if (this.#disposed) return;
		const pending = this.#loadEntries.get(entry.executorId);
		if (!pending || pending.generation !== entry.generation) return;
		this.#loadEntries.delete(entry.executorId);
		const row = this.#records[entry.executorId];
		if (!row || row.generation !== entry.generation) return;
		if (result.kind === 'stale') {
			if (result.reason === 'auth') {
				this.#patch(entry.executorId, {
					snapshot: null,
					status: 'unavailable',
					loadError: null,
					saveError: null,
					saving: false,
					conflict: null,
					uncertain: false,
					stale: true,
					authToken: null,
				});
			} else if (result.reason === 'executor') {
				this.#patch(entry.executorId, {
					status: 'unavailable',
					loadError: null,
					stale: true,
				});
			}
			return;
		}
		if (result.kind === 'failed') {
			this.#patch(entry.executorId, { status: 'unavailable', loadError: result.error });
			return;
		}
		const snapshot = result.snapshot;
		const patch: Partial<InternalRowState> = {
			snapshot,
			snapshotDispatchedAt: result.dispatchedAt,
			status: 'ready',
			loadError: null,
			saveError: null,
			stale: false,
			authToken,
		};
		if (row.conflict) {
			patch.conflict = { base: row.conflict.base, current: snapshot };
		} else if (row.uncertain) {
			patch.uncertain = false;
			if (row.snapshot && row.snapshot.policyRevision !== snapshot.policyRevision)
				patch.conflict = { base: row.snapshot, current: snapshot };
		}
		this.#patch(entry.executorId, patch);
	}

	#cancelLoad(executorId: string, reason: LoadStaleReason): void {
		const pending = this.#loadEntries.get(executorId);
		if (pending) {
			this.#loadEntries.delete(executorId);
			pending.resolve({ kind: 'stale', reason });
		}
		if (this.#queue.length > 0) {
			const remaining: LoadQueueEntry[] = [];
			for (const entry of this.#queue) {
				if (entry.executorId === executorId) entry.resolve({ kind: 'stale', reason });
				else remaining.push(entry);
			}
			this.#queue = remaining;
		}
		for (const active of this.#activeReads.values()) {
			if (active.executorId === executorId) active.controller.abort();
		}
	}

	#cancelWrite(executorId: string): void {
		const write = this.#writes.get(executorId);
		if (!write) return;
		this.#writes.delete(executorId);
		write.controller.abort();
	}

	#invalidateAuth(executorId: string, uncertain = false): void {
		const row = this.#records[executorId];
		if (!row) return;
		this.#cancelLoad(executorId, 'auth');
		this.#cancelWrite(executorId);
		this.#patch(executorId, {
			generation: this.#allocateGeneration(),
			snapshot: null,
			status: 'unavailable',
			loadError: null,
			saveError: null,
			saving: false,
			conflict: null,
			uncertain,
			stale: true,
			authToken: null,
		});
	}

	#allocateGeneration(): number {
		this.#nextGeneration += 1;
		return this.#nextGeneration;
	}

	#isCurrentLoad(entry: LoadQueueEntry): boolean {
		return (
			!this.#disposed &&
			this.#loadEntries.get(entry.executorId)?.generation === entry.generation &&
			this.#records[entry.executorId]?.generation === entry.generation
		);
	}

	#isCurrentWrite(
		executorId: string,
		generation: number,
		controller: AbortController,
	): boolean {
		return (
			!this.#disposed &&
			this.#writes.get(executorId)?.controller === controller &&
			this.#records[executorId]?.generation === generation
		);
	}

	#authStillCurrent(authToken: string | null): boolean {
		return this.#options.auth.token() === authToken;
	}

	#executorStillCurrent(executorId: string): boolean {
		const executor = this.#remoteExecutor(executorId);
		const row = this.#records[executorId];
		if (!executor || !row) return false;
		return !this.#isReplaced(row, executor);
	}

	#isReplaced(row: InternalRowState, executor: ExecutorSnapshot): boolean {
		return (
			executor.kind !== 'remote' ||
			(executor.instanceId !== null &&
				row.instanceId !== null &&
				executor.instanceId !== row.instanceId)
		);
	}

	#remoteExecutor(executorId: string): ExecutorSnapshot | undefined {
		if (!isRemoteExecutorId(executorId)) return undefined;
		return this.#options.executors.executors.find(
			(executor) => executor.id === executorId && executor.kind === 'remote',
		);
	}

	#patch(executorId: string, patch: Partial<InternalRowState>): void {
		const record = this.#records[executorId];
		if (!record) return;
		this.#records = { ...this.#records, [executorId]: { ...record, ...patch } };
	}

	#rowFor(executor: ExecutorSnapshot): ExecutorPermissionsRow {
		const record = this.#records[executor.id];
		const status = record?.status ?? 'unavailable';
		const defaultsChanged = !!record && record.snapshotDispatchedAt < this.#defaultsChangedAt;
		const snapshot = defaultsChanged && status !== 'ready' ? null : (record?.snapshot ?? null);
		const saving = record?.saving ?? false;
		const conflict = record?.conflict ?? null;
		const uncertain = record?.uncertain ?? false;
		const stale = record?.stale ?? false;
		return {
			executorId: executor.id,
			executor,
			ready: executor.enabled && executor.availability === 'ready',
			status,
			loading: status === 'loading',
			saving,
			snapshot,
			defaultsChanged,
			loadError: record?.loadError ?? null,
			saveError: record?.saveError ?? null,
			conflict,
			uncertain,
			stale,
			canSave:
				status === 'ready' &&
				snapshot !== null &&
				!saving &&
				conflict === null &&
				!uncertain &&
				!stale,
		};
	}
}
