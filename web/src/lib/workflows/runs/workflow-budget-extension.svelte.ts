import type { WorkflowPreviewResponse } from '$shared/workflow-types';
import { isAbortError } from '$lib/utils/is-abort-error.js';
import type { WorkflowRunSession } from './workflow-run-session.svelte.js';

const DEFAULT_BUDGET_INCREASE = 10;

export type WorkflowBudgetSession = Pick<
	WorkflowRunSession,
	'run' | 'active' | 'detail' | 'pendingAction' | 'previewBudget' | 'extendBudget'
>;

export interface WorkflowBudgetPreview {
	readonly total: number;
	readonly journalVersion: number;
	readonly response: WorkflowPreviewResponse;
}

export class WorkflowBudgetExtension {
	preview = $state.raw<WorkflowBudgetPreview | null>(null);
	previewing = $state(false);
	confirmBypass = $state(false);
	error = $state<string | null>(null);
	#total = $state(0);
	#controller: AbortController | null = null;
	#generation = 0;

	constructor(private readonly session: WorkflowBudgetSession) {
		this.#total = this.#currentMax + DEFAULT_BUDGET_INCREASE;
	}

	get total(): number {
		return this.#total;
	}

	set total(value: number) {
		if (Object.is(value, this.#total)) return;
		this.#total = value;
		this.#fence();
	}

	get totalValid(): boolean {
		return Number.isSafeInteger(this.#total) && this.#total > this.#currentMax;
	}

	get canPreview(): boolean {
		return this.totalValid && this.session.active && this.session.run !== null;
	}

	get previewCurrent(): boolean {
		const preview = this.preview;
		return (
			preview !== null &&
			preview.total === this.#total &&
			preview.journalVersion === this.session.run?.journalVersion
		);
	}

	get canExtend(): boolean {
		const response = this.preview?.response;
		return (
			response !== undefined &&
			this.previewCurrent &&
			!this.previewing &&
			this.session.active &&
			this.session.pendingAction === null &&
			response.diagnostics.every((diagnostic) => diagnostic.severity !== 'error') &&
			response.forkPairs.every((pair) => pair.status !== 'refused') &&
			(!response.requiresBypassConfirmation || this.confirmBypass)
		);
	}

	async runPreview(): Promise<void> {
		const journalVersion = this.session.run?.journalVersion;
		if (!this.canPreview || journalVersion === undefined) return;
		this.#fence();
		const generation = this.#generation;
		const controller = new AbortController();
		this.#controller = controller;
		const total = this.#total;
		this.previewing = true;
		this.error = null;
		try {
			const response = await this.session.previewBudget(total, journalVersion, controller.signal);
			if (generation === this.#generation) this.preview = { total, journalVersion, response };
		} catch (failure) {
			if (generation !== this.#generation || isAbortError(failure)) return;
			this.error = failure instanceof Error ? failure.message : String(failure);
		} finally {
			if (generation === this.#generation) {
				this.#controller = null;
				this.previewing = false;
			}
		}
	}

	extend(): Promise<boolean> {
		const preview = this.preview;
		if (!preview || !this.canExtend) return Promise.resolve(false);
		const response = preview.response;
		return this.session.extendBudget(
			response,
			preview.journalVersion,
			response.requiresBypassConfirmation && this.confirmBypass,
		);
	}

	cancel(): void {
		this.#fence();
	}

	get #currentMax(): number {
		return this.session.detail?.budget.maxLaunches ?? 0;
	}

	#fence(): void {
		this.#generation += 1;
		this.#controller?.abort();
		this.#controller = null;
		this.previewing = false;
		this.confirmBypass = false;
	}
}
