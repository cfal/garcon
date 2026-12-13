import type { JsonObject } from '$shared/json';
import { stableJsonStringify } from '$shared/json';
import type {
	WorkflowLaunchSource,
	WorkflowPreviewRequest,
	WorkflowPreviewResponse,
	WorkflowRun,
	WorkflowRunResponse,
	WorkflowStartRequest,
	WorkflowTarget,
} from '$shared/workflow-types';
import { isAbortError } from '$lib/utils/is-abort-error.js';
import type { WorkflowIntentReceipt, WorkflowIntentRefusal } from './workflow-intent-receipt.svelte.js';
import { consentedBypass, previewApproved } from './workflow-preview-approval.js';

export const WORKFLOW_DEFAULT_LAUNCH_BUDGET = 20;

export interface WorkflowStartIntent {
	readonly target: WorkflowTarget;
	readonly maxLaunches: number;
	readonly previewDigest: string;
	readonly confirmBypass: boolean;
}

export type WorkflowStartReceipt = WorkflowIntentReceipt<WorkflowStartIntent>;

export type WorkflowIntentRecovery = 'none' | 'retry' | 'blocked';

export function parseStartIntent(value: unknown): WorkflowStartIntent | null {
	if (typeof value !== 'object' || value === null) return null;
	const source = value as Record<string, unknown>;
	const target = source.target as Record<string, unknown> | null | undefined;
	if (
		typeof target?.executorId !== 'string' ||
		typeof target.projectPath !== 'string' ||
		typeof target.agentId !== 'string' ||
		typeof source.maxLaunches !== 'number' ||
		!Number.isSafeInteger(source.maxLaunches) ||
		typeof source.previewDigest !== 'string' ||
		typeof source.confirmBypass !== 'boolean'
	) {
		return null;
	}
	return {
		target: { executorId: target.executorId, projectPath: target.projectPath, agentId: target.agentId },
		maxLaunches: source.maxLaunches,
		previewDigest: source.previewDigest,
		confirmBypass: source.confirmBypass,
	};
}

function startIntentKey(previewDigest: string, confirmBypass: boolean): string {
	return stableJsonStringify([previewDigest, confirmBypass]);
}

export interface WorkflowLaunchDeps {
	preview(request: WorkflowPreviewRequest, signal: AbortSignal): Promise<WorkflowPreviewResponse>;
	start(request: WorkflowStartRequest): Promise<WorkflowRunResponse>;
	source(): WorkflowLaunchSource;
	inputs(): JsonObject | null;
	receipt: WorkflowStartReceipt;
}

export interface WorkflowLaunchPreview {
	readonly request: WorkflowPreviewRequest;
	readonly response: WorkflowPreviewResponse;
}

export class WorkflowLaunchState {
	executorId = $state('');
	projectPath = $state('');
	agentId = $state('');
	maxLaunches = $state<number | undefined>(WORKFLOW_DEFAULT_LAUNCH_BUDGET);
	preview = $state.raw<WorkflowLaunchPreview | null>(null);
	previewing = $state(false);
	starting = $state(false);
	confirmBypass = $state(false);
	error = $state<string | null>(null);
	refusal = $state<WorkflowIntentRefusal | null>(null);
	#controller: AbortController | null = null;

	constructor(
		target: Partial<WorkflowTarget>,
		private readonly deps: WorkflowLaunchDeps,
		maxLaunches = WORKFLOW_DEFAULT_LAUNCH_BUDGET,
	) {
		deps.receipt.refresh();
		const original = deps.receipt.pending?.intent;
		this.executorId = original?.target.executorId ?? target.executorId ?? '';
		this.projectPath = original?.target.projectPath ?? target.projectPath ?? '';
		this.agentId = original?.target.agentId ?? target.agentId ?? '';
		this.maxLaunches = original?.maxLaunches ?? maxLaunches;
	}

	get target(): WorkflowTarget {
		return { executorId: this.executorId, projectPath: this.projectPath, agentId: this.agentId };
	}

	get outcomeUnknown(): boolean {
		return this.deps.receipt.pending !== null;
	}

	get recovery(): WorkflowIntentRecovery {
		if (!this.outcomeUnknown) return 'none';
		return this.deps.receipt.matches(this.#startKey()) ? 'retry' : 'blocked';
	}

	#startKey(): string | null {
		const preview = this.preview;
		if (!preview || !this.previewCurrent) return null;
		return startIntentKey(
			preview.response.previewDigest,
			consentedBypass(preview.response, this.confirmBypass),
		);
	}

	get targetComplete(): boolean {
		return Boolean(this.executorId && this.projectPath.trim() && this.agentId);
	}

	get budgetValid(): boolean {
		return this.#validMaxLaunches !== undefined;
	}

	get #validMaxLaunches(): number | undefined {
		const maxLaunches = this.maxLaunches;
		return maxLaunches !== undefined && Number.isSafeInteger(maxLaunches) && maxLaunches > 0
			? maxLaunches
			: undefined;
	}

	#request(): WorkflowPreviewRequest | null {
		const inputs = this.deps.inputs();
		const maxLaunches = this.#validMaxLaunches;
		if (!inputs || !this.targetComplete || maxLaunches === undefined) return null;
		return {
			source: this.deps.source(),
			target: { ...this.target, projectPath: this.projectPath.trim() },
			inputs,
			budget: { maxLaunches },
		};
	}

	get previewCurrent(): boolean {
		const preview = this.preview;
		const request = this.#request();
		return (
			preview !== null &&
			request !== null &&
			stableJsonStringify(preview.request) === stableJsonStringify(request)
		);
	}

	get canStart(): boolean {
		const preview = this.preview;
		return (
			preview !== null &&
			this.previewCurrent &&
			!this.previewing &&
			!this.starting &&
			this.recovery !== 'blocked' &&
			previewApproved(preview.response, this.confirmBypass)
		);
	}

	async runPreview(): Promise<void> {
		const request = this.#request();
		if (!request) return;
		this.#controller?.abort();
		const controller = new AbortController();
		this.#controller = controller;
		this.preview = null;
		this.previewing = true;
		this.error = null;
		this.refusal = null;
		this.confirmBypass = false;
		try {
			const response = await this.deps.preview(request, controller.signal);
			if (controller.signal.aborted) return;
			this.preview = { request, response };
		} catch (error) {
			if (controller.signal.aborted || isAbortError(error)) return;
			this.error = error instanceof Error ? error.message : String(error);
		} finally {
			if (this.#controller === controller) {
				this.#controller = null;
				this.previewing = false;
			}
		}
	}

	async start(): Promise<WorkflowRun | null> {
		const preview = this.preview;
		if (!preview || !this.canStart) return null;
		const previewDigest = preview.response.previewDigest;
		const confirmBypass = consentedBypass(preview.response, this.confirmBypass);
		const shown = this.deps.receipt.pending?.requestId ?? null;
		const claim = this.deps.receipt.claim(startIntentKey(previewDigest, confirmBypass), shown, () => ({
			target: preview.request.target,
			maxLaunches: preview.request.budget.maxLaunches,
			previewDigest,
			confirmBypass,
		}));
		this.error = null;
		this.refusal = claim.ok ? null : claim.refusal;
		if (!claim.ok) return null;
		const { receipt } = claim;
		this.starting = true;
		try {
			const response = await this.deps.start({
				...preview.request,
				target: receipt.intent.target,
				requestId: receipt.requestId,
				previewDigest: receipt.intent.previewDigest,
				confirmBypass: receipt.intent.confirmBypass,
			});
			this.deps.receipt.settle(receipt);
			return response.run;
		} catch (error) {
			this.deps.receipt.settle(receipt, error);
			this.error = error instanceof Error ? error.message : String(error);
			return null;
		} finally {
			this.starting = false;
		}
	}

	discardUnknownStart(): void {
		if (this.starting) return;
		this.deps.receipt.discard();
		this.error = null;
		this.refusal = null;
	}

	cancel(): void {
		this.#controller?.abort();
		this.#controller = null;
		this.previewing = false;
	}
}
