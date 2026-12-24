import { stableJsonStringify } from '$shared/json';
import type {
	WorkflowBundle,
	WorkflowDiagnostic,
	WorkflowValidateRequest,
	WorkflowValidateResponse,
} from '$shared/workflow-types';
import { isAbortError } from '$lib/utils/is-abort-error.js';

export const WORKFLOW_VALIDATION_DELAY_MS = 400;

export type WorkflowValidationStatus = 'idle' | 'pending' | 'failed';

export interface WorkflowValidationResult {
	readonly bundle: WorkflowBundle;
	readonly response: WorkflowValidateResponse;
}

export interface WorkflowValidationDeps {
	validate(request: WorkflowValidateRequest, signal: AbortSignal): Promise<WorkflowValidateResponse>;
	currentBundle(): WorkflowBundle;
	currentRevision(): number;
	onResult(result: WorkflowValidationResult): void;
	delayMs?: number;
}

export function sameBundle(left: WorkflowBundle, right: WorkflowBundle): boolean {
	if (left.entry !== right.entry || left.semanticsVersion !== right.semanticsVersion) return false;
	if (stableJsonStringify(left.runDefaults ?? null) !== stableJsonStringify(right.runDefaults ?? null)) return false;
	const leftKeys = Object.keys(left.files);
	if (leftKeys.length !== Object.keys(right.files).length) return false;
	return leftKeys.every((key) => right.files[key] === left.files[key]);
}

export function errorDiagnostics(diagnostics: readonly WorkflowDiagnostic[]): WorkflowDiagnostic[] {
	return diagnostics.filter((diagnostic) => diagnostic.severity === 'error');
}

export class WorkflowValidationState {
	result = $state.raw<WorkflowValidationResult | null>(null);
	status = $state<WorkflowValidationStatus>('idle');
	error = $state<string | null>(null);
	#timer: ReturnType<typeof setTimeout> | null = null;
	#controller: AbortController | null = null;
	#generation = 0;
	#disposed = false;

	constructor(private readonly deps: WorkflowValidationDeps) {}

	get diagnostics(): readonly WorkflowDiagnostic[] {
		return this.result?.response.diagnostics ?? [];
	}

	get errorCount(): number {
		return errorDiagnostics(this.diagnostics).length;
	}

	isCurrent(bundle: WorkflowBundle): boolean {
		return this.result !== null && sameBundle(this.result.bundle, bundle);
	}

	schedule(): void {
		if (this.#disposed) return;
		this.#clearTimer();
		this.status = 'pending';
		this.#timer = setTimeout(() => {
			this.#timer = null;
			void this.flush();
		}, this.deps.delayMs ?? WORKFLOW_VALIDATION_DELAY_MS);
	}

	async flush(): Promise<void> {
		if (this.#disposed) return;
		this.#clearTimer();
		this.#controller?.abort();
		const controller = new AbortController();
		this.#controller = controller;
		const generation = ++this.#generation;
		const bundle = this.deps.currentBundle();
		const draftRevision = this.deps.currentRevision();
		this.status = 'pending';
		try {
			const response = await this.deps.validate({ draftRevision, bundle }, controller.signal);
			if (generation !== this.#generation || this.#disposed) return;
			if (response.draftRevision !== draftRevision) throw new Error('Workflow validation returned a different draft revision.');
			this.#controller = null;
			if (!sameBundle(bundle, this.deps.currentBundle())) {
				this.schedule();
				return;
			}
			this.result = { bundle, response };
			this.status = 'idle';
			this.error = null;
			this.deps.onResult(this.result);
		} catch (error) {
			if (generation !== this.#generation || this.#disposed || isAbortError(error)) return;
			this.#controller = null;
			this.status = 'failed';
			this.error = error instanceof Error ? error.message : String(error);
		}
	}

	suspend(): void {
		const interrupted = this.#controller !== null || this.#timer !== null;
		this.#clearTimer();
		this.#controller?.abort();
		this.#controller = null;
		this.#generation += 1;
		if (interrupted) this.status = 'pending';
	}

	resume(): void {
		if (this.status === 'pending') this.schedule();
	}

	dispose(): void {
		this.#disposed = true;
		this.#clearTimer();
		this.#controller?.abort();
		this.#controller = null;
		this.#generation += 1;
	}

	#clearTimer(): void {
		if (this.#timer) clearTimeout(this.#timer);
		this.#timer = null;
	}
}
