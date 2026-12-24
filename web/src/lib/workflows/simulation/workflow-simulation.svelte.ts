import {
	WORKFLOW_DEFAULT_MAX_OPERATIONS,
	type WorkflowBundle,
	type WorkflowProgram,
	type WorkflowSimulateRequest,
	type WorkflowSimulateResponse,
} from '$shared/workflow-types';
import { isAbortError } from '$lib/utils/is-abort-error.js';
import { buildWorkflowTraceModel, type WorkflowTraceModel } from '../trace/workflow-trace-model.js';
import { sameBundle } from '../validation/workflow-validation.svelte.js';
import type { WorkflowScenarioState } from './workflow-scenario.svelte.js';
import { compareWorkflowTraces } from '../trace/workflow-trace-comparison.js';

export type WorkflowSimulationActivity = 'idle' | 'running' | 'failed' | 'cancelled';

export interface WorkflowSimulationResult {
	readonly request: WorkflowSimulateRequest;
	readonly response: WorkflowSimulateResponse;
	readonly scenarioRevision: number;
	readonly inputRevision: number;
}

export type WorkflowSimulationProblem =
	| { readonly kind: 'request'; readonly message: string }
	| { readonly kind: 'input'; readonly field: string };

export interface WorkflowSimulationDeps {
	simulate(request: WorkflowSimulateRequest, signal: AbortSignal): Promise<WorkflowSimulateResponse>;
	currentBundle(): WorkflowBundle;
	currentRevision(): number;
	program(): WorkflowProgram | undefined;
	onResult?(): void;
}

export class WorkflowSimulationState {
	result = $state.raw<WorkflowSimulationResult | null>(null);
	#previous = $state.raw<WorkflowSimulationResult | null>(null);
	activity = $state<WorkflowSimulationActivity>('idle');
	problem = $state.raw<WorkflowSimulationProblem | null>(null);
	#controller: AbortController | null = null;
	#generation = 0;
	#disposed = false;
	readonly #trace = $derived.by(() => {
		const response = this.result?.response;
		return buildWorkflowTraceModel('simulation', response?.trace ?? [], response?.pending ?? []);
	});
	readonly comparison = $derived(this.#previous && this.result
		? compareWorkflowTraces(this.#previous.response, this.result.response)
		: null);

	constructor(
		readonly scenario: WorkflowScenarioState,
		private readonly deps: WorkflowSimulationDeps,
	) {}

	get model(): WorkflowTraceModel {
		return this.#trace;
	}

	get sourceStale(): boolean {
		const result = this.result;
		return result !== null && !sameBundle(result.request.bundle, this.deps.currentBundle());
	}

	get scenarioStale(): boolean {
		const result = this.result;
		return result !== null &&
			(result.scenarioRevision !== this.scenario.revision || result.inputRevision !== this.scenario.inputRevision);
	}

	get stale(): boolean {
		return this.sourceStale || this.scenarioStale;
	}

	get canContinuePinned(): boolean {
		return this.result !== null && this.activity !== 'running';
	}

	async run(options: { pinned?: boolean } = {}): Promise<void> {
		if (this.#disposed) return;
		const pinned = options.pinned ? this.result : null;
		const bundle = pinned?.request.bundle ?? this.deps.currentBundle();
		const inputs = pinned ? { ok: true as const, value: pinned.request.inputs }
			: this.scenario.inputsFor(this.deps.program(), bundle.runDefaults);
		if (!inputs.ok) {
			this.problem = { kind: 'input', field: inputs.field };
			return;
		}
		const request: WorkflowSimulateRequest = {
			draftRevision: pinned?.request.draftRevision ?? this.deps.currentRevision(),
			bundle,
			inputs: inputs.value,
			scenario: [...this.scenario.fixtures],
			limits: { maxOperations: WORKFLOW_DEFAULT_MAX_OPERATIONS },
		};
		const scenarioRevision = this.scenario.revision;
		const inputRevision = pinned?.inputRevision ?? this.scenario.inputRevision;
		this.#controller?.abort();
		const controller = new AbortController();
		this.#controller = controller;
		const generation = ++this.#generation;
		this.activity = 'running';
		this.problem = null;
		try {
			const response = await this.deps.simulate(request, controller.signal);
			if (generation !== this.#generation || this.#disposed) return;
			if (response.draftRevision !== request.draftRevision) throw new Error('Workflow simulation returned a different draft revision.');
			this.#controller = null;
			if (!pinned && this.result) this.#previous = this.result;
			this.result = { request, response, scenarioRevision, inputRevision };
			this.activity = 'idle';
			this.deps.onResult?.();
		} catch (error) {
			if (generation !== this.#generation || this.#disposed) return;
			this.#controller = null;
			if (isAbortError(error)) {
				this.activity = 'cancelled';
				return;
			}
			this.activity = 'failed';
			this.problem = {
				kind: 'request',
				message: error instanceof Error ? error.message : String(error),
			};
		}
	}

	cancel(): void {
		if (this.activity !== 'running') return;
		this.#generation += 1;
		this.#controller?.abort();
		this.#controller = null;
		this.activity = 'cancelled';
	}

	dispose(): void {
		this.#disposed = true;
		this.#generation += 1;
		this.#controller?.abort();
		this.#controller = null;
	}
}
