import type { JsonObject } from '$shared/json';
import { isWorkflowModelSpec, isWorkflowProjectSpec } from '$shared/workflow-types';
import { isRecord, stableJsonStringify } from '$shared/json';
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
import {
	isDefiniteWorkflowRejection,
	type WorkflowIntentReceipt,
	type WorkflowIntentRefusal,
} from './workflow-intent-receipt.svelte.js';
import { previewApproved } from './workflow-preview-approval.js';
import { validLaunchLimit } from './workflow-launch-limit.js';

export interface WorkflowStartIntent {
	readonly target: WorkflowTarget;
	readonly maxLaunches: number | undefined;
	readonly previewDigest: string;
	readonly confirmBypass: boolean;
}

export type WorkflowStartReceipt = WorkflowIntentReceipt<WorkflowStartIntent>;

export type WorkflowIntentRecovery = 'none' | 'retry' | 'blocked';

const targetFields = new Set<string>([
	'executorId', 'projectPath', 'agentId', 'modelSpec', 'projectSpec',
] satisfies (keyof WorkflowTarget)[]);

export function parseStartIntent(value: unknown): WorkflowStartIntent | null {
	if (!isRecord(value) || !isRecord(value.target)) return null;
	const source = value;
	const target = value.target;
	if (
		Object.keys(target).some((key) => !targetFields.has(key)) ||
		typeof target.executorId !== 'string' ||
		typeof target.projectPath !== 'string' ||
		typeof target.agentId !== 'string' ||
		(target.modelSpec !== undefined && !isWorkflowModelSpec(target.modelSpec)) ||
		(target.projectSpec !== undefined && !isWorkflowProjectSpec(target.projectSpec)) ||
		!validLaunchLimit(source.maxLaunches) ||
		typeof source.previewDigest !== 'string' ||
		typeof source.confirmBypass !== 'boolean'
	) {
		return null;
	}
	return {
		target: {
			executorId: target.executorId, projectPath: target.projectPath, agentId: target.agentId,
			...(target.modelSpec && { modelSpec: target.modelSpec }),
			...(target.projectSpec && { projectSpec: target.projectSpec }),
		},
		maxLaunches: source.maxLaunches,
		previewDigest: source.previewDigest,
		confirmBypass: source.confirmBypass,
	};
}

function startIntentKey(previewDigest: string, confirmBypass: boolean): string {
	return stableJsonStringify([previewDigest, confirmBypass]);
}

function previewRefusedAsChanged(error: unknown): boolean {
	return isDefiniteWorkflowRejection(error) && error.errorCode === 'WORKFLOW_PREVIEW_CHANGED';
}

export interface WorkflowLaunchDeps {
	preview(request: WorkflowPreviewRequest, signal: AbortSignal): Promise<WorkflowPreviewResponse>;
	start(request: WorkflowStartRequest): Promise<WorkflowRunResponse>;
	source(): WorkflowLaunchSource;
	targetAvailable(target: WorkflowTarget): boolean;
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
	modelSpec = $state.raw<WorkflowTarget['modelSpec']>();
	projectSpec = $state.raw<WorkflowTarget['projectSpec']>();
	maxLaunches = $state<number | undefined>();
	preview = $state.raw<WorkflowLaunchPreview | null>(null);
	previewing = $state(false);
	starting = $state(false);
	error = $state<string | null>(null);
	refusal = $state<WorkflowIntentRefusal | null>(null);
	readonly #targets = new Map<string, WorkflowTarget>();
	#controller: AbortController | null = null;
	#disposed = false;

	constructor(
		target: Partial<WorkflowTarget>,
		private readonly deps: WorkflowLaunchDeps,
		maxLaunches?: number,
	) {
		deps.receipt.refresh();
		const original = deps.receipt.pending?.intent;
		this.executorId = original?.target.executorId ?? target.executorId ?? '';
		this.projectPath = original?.target.projectPath ?? target.projectPath ?? '';
		this.agentId = original?.target.agentId ?? target.agentId ?? '';
		this.modelSpec = (original?.target ?? target).modelSpec;
		this.projectSpec = (original?.target ?? target).projectSpec;
		this.maxLaunches = original ? original.maxLaunches : maxLaunches;
	}

	get target(): WorkflowTarget {
		return {
			executorId: this.executorId, projectPath: this.projectPath, agentId: this.agentId,
			...(this.modelSpec && { modelSpec: this.modelSpec }),
			...(this.projectSpec && { projectSpec: this.projectSpec }),
		};
	}

	switchExecutor(executorId: string, agents: readonly string[]): void {
		if (this.starting || executorId === this.executorId) return;
		this.#targets.set(this.executorId, this.target);
		const restored = this.#targets.get(executorId);
		this.cancel();
		this.preview = null;
		this.error = null;
		this.refusal = null;
		this.executorId = executorId;
		this.projectPath = restored?.projectPath ?? '';
		this.agentId =
			restored?.agentId ?? (agents.includes(this.agentId) ? this.agentId : (agents[0] ?? ''));
	}

	get outcomeUnknown(): boolean {
		return this.deps.receipt.pending !== null;
	}

	get recovery(): WorkflowIntentRecovery {
		const pending = this.deps.receipt.pending;
		if (!pending) return 'none';
		const { target, maxLaunches } = pending.intent;
		if (
			target.executorId !== this.executorId || target.agentId !== this.agentId ||
			maxLaunches !== this.maxLaunches ||
			stableJsonStringify(target.modelSpec ?? null) !== stableJsonStringify(this.modelSpec ?? null) ||
			(target.projectSpec?.executorId ?? target.executorId) !== (this.projectSpec?.executorId ?? this.executorId)
		) {
			return 'blocked';
		}
		return this.deps.receipt.matches(this.#startKey()) ? 'retry' : 'blocked';
	}

	#startKey(): string | null {
		const preview = this.preview;
		if (!preview || !this.previewCurrent) return null;
		return startIntentKey(
			preview.response.previewDigest,
			preview.response.requiresBypassConfirmation,
		);
	}

	get targetComplete(): boolean {
		return Boolean(this.executorId && this.deps.targetAvailable(this.target));
	}

	get budgetValid(): boolean {
		return validLaunchLimit(this.maxLaunches);
	}

	get previewRequest(): WorkflowPreviewRequest | null {
		const inputs = this.deps.inputs();
		const maxLaunches = this.maxLaunches;
		if (!inputs || !this.targetComplete || !this.budgetValid) return null;
		return {
			source: this.deps.source(),
			target: { ...this.target, projectPath: this.projectPath.trim() },
			inputs,
			budget: maxLaunches === undefined ? {} : { maxLaunches },
		};
	}

	get previewCurrent(): boolean {
		const preview = this.preview;
		const request = this.previewRequest;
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
			previewApproved(preview.response)
		);
	}

	async runPreview(): Promise<void> {
		const request = this.previewRequest;
		if (!request) return;
		this.error = null;
		await this.#loadPreview(request);
	}

	async #loadPreview(request: WorkflowPreviewRequest | null = this.previewRequest): Promise<void> {
		if (!request || this.#disposed) return;
		this.#controller?.abort();
		const controller = new AbortController();
		this.#controller = controller;
		this.preview = null;
		this.previewing = true;
		this.refusal = null;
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
		const confirmBypass = preview.response.requiresBypassConfirmation;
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
		let replacePreview = false;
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
			replacePreview = previewRefusedAsChanged(error);
			if (replacePreview) this.preview = null;
			return null;
		} finally {
			this.starting = false;
			if (replacePreview) await this.#loadPreview();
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

	dispose(): void {
		this.#disposed = true;
		this.cancel();
	}
}
