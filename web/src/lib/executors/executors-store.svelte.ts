import { isTransientRequestFailure } from '$lib/api/client';
import { formatRequestErrorMessage } from '$lib/api/request-error-message';
import { getExecutors } from '$lib/api/executors.js';
import {
	effectiveExecutorId,
	parseExecutors,
	type ExecutorSnapshot,
} from '$shared/executors';
import * as m from '$lib/paraglide/messages.js';

const RETRY_DELAYS_MS = [1_000, 2_000, 4_000, 8_000];

export function localizeExecutorLabels(
	executors: readonly ExecutorSnapshot[],
	localLabel: string,
): readonly ExecutorSnapshot[] {
	const normalizedLocalLabel = localLabel.trim().toLowerCase();
	const labelTaken = executors.some(
		(executor) =>
			executor.kind !== 'local' &&
			executor.label.trim().toLowerCase() === normalizedLocalLabel,
	);
	return executors.map((executor) =>
		executor.kind === 'local' && executor.label !== localLabel && !labelTaken
			? { ...executor, label: localLabel }
			: executor,
	);
}

const localFallback: readonly ExecutorSnapshot[] = [
	{
		id: 'local',
		get label() {
			return m.executors_local();
		},
		kind: 'local',
		enabled: true,
		allowControllerCli: true, allowExecutorManagement: true,
		direction: null,
		availability: 'ready',
		bulk: null,
		instanceId: null,
		projectBasePath: null,
		lastError: null,
		executorServices: { files: true, git: true, gh: true, terminals: true, directoryCreation: false, browser: false, scriptEvaluation: false },
	},
];

interface RefreshOptions {
	force?: boolean;
	supersedeStartedBefore?: number;
}

export class ExecutorsStore {
	readonly #listeners = new Set<() => void>();
	#snapshot = $state.raw<readonly ExecutorSnapshot[] | null>(null);
	error = $state<string | null>(null);
	loading = $state(false);
	#version = 0;
	#controller: AbortController | null = null;
	#requestStartedAt = 0;
	#retryTimer: ReturnType<typeof setTimeout> | undefined;
	#retryAttempt = 0;
	#destroyed = false;
	#request: Promise<void> | null = null;

	constructor(private readonly read = getExecutors) {}

	get executors(): readonly ExecutorSnapshot[] {
		return this.#snapshot ?? localFallback;
	}
	get hasSnapshot(): boolean {
		return this.#snapshot !== null;
	}
	get hasRemoteExecutors(): boolean {
		return this.executors.some((executor) => executor.id !== 'local');
	}

	showComposerExecutor(selectedId: string): boolean {
		return this.hasRemoteExecutors || effectiveExecutorId(selectedId) !== 'local';
	}

	supportsScripts(id: string): boolean {
		return id === 'local' || this.get(id)?.executorServices.scriptEvaluation === true;
	}

	get(id?: string | null): ExecutorSnapshot | undefined {
		return this.executors.find((executor) => executor.id === effectiveExecutorId(id));
	}

	label(id?: string | null): string {
		return this.get(id)?.label ?? (effectiveExecutorId(id) === 'local' ? m.executors_local() : this.hasSnapshot ? m.chat_new_chat_pinned_paths_unavailable_executor() : effectiveExecutorId(id));
	}

	isReady(id?: string | null): boolean {
		const executor = this.get(id);
		return executor?.enabled === true && executor.availability === 'ready';
	}

	filesAvailable(id?: string | null): boolean {
		return this.isReady(id) && this.get(id)?.executorServices.files === true;
	}

	supportsDirectoryCreation(id?: string | null): boolean {
		return this.get(id)?.executorServices.directoryCreation === true;
	}

	gitAvailable(id?: string | null): boolean {
		return this.isReady(id) && this.get(id)?.executorServices.git === true;
	}

	ghAvailable(id?: string | null): boolean {
		return this.gitAvailable(id) && this.get(id)?.executorServices.gh === true;
	}

	gitContextKey(id?: string | null): string {
		const executor = this.get(id);
		return JSON.stringify([
			effectiveExecutorId(id),
			executor?.instanceId,
			executor?.projectBasePath,
			executor?.enabled,
			executor?.availability,
			executor?.executorServices.git,
			executor?.executorServices.gh,
		]);
	}

	pathContextKey(id?: string | null): string {
		const executor = this.get(id);
		return JSON.stringify([
			effectiveExecutorId(id),
			executor?.instanceId,
			executor?.projectBasePath,
			executor?.enabled,
			executor?.availability,
			executor?.executorServices.files,
		]);
	}

	applySnapshot(value: unknown): void {
		const executors = parseExecutors(value);
		if (!executors) throw new Error('Invalid executors snapshot');
		clearTimeout(this.#retryTimer);
		this.#retryAttempt = 0;
		this.#snapshot = localizeExecutorLabels(executors, m.executors_local());
		this.error = null;
		this.#version += 1;
		for (const listener of this.#listeners) listener();
	}

	onChanged(listener: () => void): () => void {
		this.#listeners.add(listener);
		return () => {
			this.#listeners.delete(listener);
		};
	}

	destroy(): void {
		this.#destroyed = true;
		this.#controller?.abort();
		clearTimeout(this.#retryTimer);
		this.#listeners.clear();
		this.loading = false;
	}

	async refresh(options: RefreshOptions = {}): Promise<void> {
		if (this.#destroyed) return;
		if (this.#request && !options.force && (options.supersedeStartedBefore === undefined ||
			this.#requestStartedAt >= options.supersedeStartedBefore)) return this.#request;
		this.#retryAttempt = 0;
		return this.#load();
	}

	#load(): Promise<void> {
		this.#controller?.abort();
		clearTimeout(this.#retryTimer);
		this.#controller = new AbortController();
		const { signal } = this.#controller;
		this.#requestStartedAt = Date.now();
		const version = this.#version;
		this.loading = true;
		const request = this.read({ signal })
			.then((executors) => {
				if (!signal.aborted && version === this.#version) this.applySnapshot(executors);
			})
			.catch((error: unknown) => {
				if (signal.aborted || version !== this.#version) return;
				this.error = formatRequestErrorMessage(error, m.executors_load_failed());
				const delay = RETRY_DELAYS_MS[this.#retryAttempt];
				if (delay !== undefined && isTransientRequestFailure(error)) {
					this.#retryAttempt++;
					this.#retryTimer = setTimeout(() => {
						if (this.#destroyed) return;
						void this.#load();
					}, delay);
				}
			})
			.finally(() => {
				if (this.#request !== request) return;
				this.#controller = null;
				this.loading = false;
				this.#request = null;
			});
		this.#request = request;
		return request;
	}

	async refreshAfterMutation(): Promise<void> {
		await this.#request;
		await this.refresh();
	}
}

export function executorStatus(executor: ExecutorSnapshot): string {
	if (!executor.enabled) return m.executors_status_disabled();
	if (executor.availability === 'ready') return m.executors_status_ready();
	if (executor.availability === 'reconnecting') return m.executors_status_reconnecting();
	return executor.direction === 'executor-connects' ? m.executors_status_waiting() : m.executors_status_offline();
}
