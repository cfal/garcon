import { getExecutorScriptPolicy, getWorkspaceScriptPolicy } from '$lib/api/script-permissions';
import { scriptLimitPolicy } from '$lib/permissions/script-limit';
import type { EffectiveScriptPolicy, ScriptPermissions } from '$shared/script-permissions';

export type NewChatScriptLimitsStatus = 'idle' | 'loading' | 'ready' | 'error';

export class NewChatScriptPermissionsState {
	value = $state<ScriptPermissions>('executor');
	ceiling = $state<EffectiveScriptPolicy>();
	limitsStatus = $state<NewChatScriptLimitsStatus>('idle');
	limitsChanged = $state(false);

	#executorId: string | null = null;
	#generation = 0;
	#request: AbortController | null = null;
	#disposed = false;

	get launchValue(): ScriptPermissions | undefined {
		return this.value === 'executor' ? undefined : this.value;
	}

	get canLaunch(): boolean {
		return typeof this.value === 'string' || this.limitsStatus === 'ready';
	}

	setValue(value: ScriptPermissions): void {
		if (typeof value === 'object' && this.limitsStatus !== 'ready') return;
		this.value = value;
	}

	reset(): void {
		if (this.#disposed) return;
		this.#generation += 1;
		this.#request?.abort();
		this.#request = null;
		this.#executorId = null;
		this.value = 'executor';
		this.ceiling = undefined;
		this.limitsStatus = 'idle';
		this.limitsChanged = false;
	}

	selectExecutor(executorId: string): void {
		if (this.#disposed || executorId === this.#executorId) return;
		this.#executorId = executorId;
		this.limitsChanged = false;
		this.#load(executorId);
	}

	invalidateLimits(): void {
		if (this.#disposed || !this.#executorId) return;
		this.limitsChanged = true;
		this.#load(this.#executorId, this.ceiling);
	}

	refreshLimits(): void {
		if (this.#disposed || !this.#executorId || this.limitsStatus === 'loading') return;
		this.#load(this.#executorId, this.ceiling);
	}

	retryLimits(): void {
		if (this.limitsStatus !== 'error') return;
		this.refreshLimits();
	}

	#load(executorId: string, retainedCeiling?: EffectiveScriptPolicy): void {
		const generation = ++this.#generation;
		this.#request?.abort();
		const request = new AbortController();
		this.#request = request;
		this.ceiling = retainedCeiling;
		this.limitsStatus = 'loading';
		void this.#loadCeiling(executorId, generation, request);
	}

	async #loadCeiling(
		executorId: string,
		generation: number,
		request: AbortController,
	): Promise<void> {
		try {
			const limit =
				executorId === 'local'
					? (await getWorkspaceScriptPolicy(request.signal)).localScript.limit
					: (await getExecutorScriptPolicy(executorId, request.signal)).script.limit;
			if (this.#disposed || generation !== this.#generation || executorId !== this.#executorId)
				return;
			this.ceiling = scriptLimitPolicy(limit);
			this.limitsStatus = 'ready';
			this.limitsChanged = false;
		} catch (error) {
			if (this.#disposed || generation !== this.#generation || request.signal.aborted) return;
			this.ceiling = undefined;
			this.limitsStatus = 'error';
			console.warn('[NewChatScriptPermissionsState] Failed to load executor Script limits', error);
		} finally {
			if (generation === this.#generation) this.#request = null;
		}
	}

	dispose(): void {
		this.#disposed = true;
		this.#generation += 1;
		this.#request?.abort();
		this.#request = null;
	}
}
