import { getExecutorScriptPolicy, getWorkspaceScriptPolicy } from '$lib/api/script-permissions';
import { clampScriptRules } from '$lib/permissions/script-rule-narrowing';
import {
	SCRIPT_PERMISSION_KEYS,
	type EffectiveScriptPolicy,
	type ScriptPermissions,
	type ScriptRules,
} from '$shared/script-permissions';

export type NewChatScriptLimitsStatus = 'idle' | 'loading' | 'ready' | 'error';

function effectivePolicy(rules: ScriptRules): EffectiveScriptPolicy {
	return Object.fromEntries(
		SCRIPT_PERMISSION_KEYS.map((key) => [key, { value: rules[key] }]),
	) as EffectiveScriptPolicy;
}

function intersectWithCeiling(
	value: ScriptPermissions,
	ceiling: EffectiveScriptPolicy,
): ScriptPermissions {
	if (value.mode !== 'custom') return value;
	const selected = Object.fromEntries(
		SCRIPT_PERMISSION_KEYS.map((key) => [key, value.rules?.[key] ?? 'allow']),
	) as ScriptRules;
	return { mode: 'custom', rules: clampScriptRules(selected, ceiling) };
}

export class NewChatScriptPermissionsState {
	value = $state<ScriptPermissions>({ mode: 'executor' });
	ceiling = $state<EffectiveScriptPolicy>();
	limitsStatus = $state<NewChatScriptLimitsStatus>('idle');
	limitsChanged = $state(false);

	#executorId: string | null = null;
	#generation = 0;
	#request: AbortController | null = null;
	#disposed = false;

	get launchValue(): ScriptPermissions | undefined {
		return this.value.mode === 'executor' ? undefined : this.value;
	}

	get canLaunch(): boolean {
		return this.value.mode !== 'custom' || this.limitsStatus === 'ready';
	}

	setValue(value: ScriptPermissions): void {
		if (value.mode === 'custom' && this.limitsStatus !== 'ready') return;
		this.value = value;
	}

	reset(): void {
		if (this.#disposed) return;
		this.#generation += 1;
		this.#request?.abort();
		this.#request = null;
		this.#executorId = null;
		this.value = { mode: 'executor' };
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
			const rules =
				executorId === 'local'
					? (await getWorkspaceScriptPolicy(request.signal)).localScript.rules
					: (await getExecutorScriptPolicy(executorId, request.signal)).script.rules;
			if (this.#disposed || generation !== this.#generation || executorId !== this.#executorId) return;
			const ceiling = effectivePolicy(rules);
			this.ceiling = ceiling;
			this.value = intersectWithCeiling(this.value, ceiling);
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
