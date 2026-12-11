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
import { isDefiniteMutationFailure } from '$lib/api/client.js';
import { isAbortError } from '$lib/utils/is-abort-error.js';
import { createRandomId } from '$lib/utils/random-id.js';

export const WORKFLOW_DEFAULT_LAUNCH_BUDGET = 20;

export interface WorkflowLaunchDeps {
	preview(request: WorkflowPreviewRequest, signal: AbortSignal): Promise<WorkflowPreviewResponse>;
	start(request: WorkflowStartRequest): Promise<WorkflowRunResponse>;
	source(): WorkflowLaunchSource;
	inputs(): JsonObject | null;
}

export interface WorkflowLaunchPreview {
	readonly request: WorkflowPreviewRequest;
	readonly response: WorkflowPreviewResponse;
}

export class WorkflowLaunchState {
	executorId = $state('');
	projectPath = $state('');
	agentId = $state('');
	maxLaunches = $state(WORKFLOW_DEFAULT_LAUNCH_BUDGET);
	preview = $state.raw<WorkflowLaunchPreview | null>(null);
	previewing = $state(false);
	starting = $state(false);
	confirmBypass = $state(false);
	error = $state<string | null>(null);
	outcomeUnknown = $state(false);
	#controller: AbortController | null = null;
	#startIntent: { key: string; requestId: string } | null = null;

	constructor(
		target: Partial<WorkflowTarget>,
		private readonly deps: WorkflowLaunchDeps,
	) {
		this.executorId = target.executorId ?? '';
		this.projectPath = target.projectPath ?? '';
		this.agentId = target.agentId ?? '';
	}

	get target(): WorkflowTarget {
		return { executorId: this.executorId, projectPath: this.projectPath, agentId: this.agentId };
	}

	get targetComplete(): boolean {
		return Boolean(this.executorId && this.projectPath.trim() && this.agentId);
	}

	get budgetValid(): boolean {
		return Number.isSafeInteger(this.maxLaunches) && this.maxLaunches > 0;
	}

	#request(): WorkflowPreviewRequest | null {
		const inputs = this.deps.inputs();
		if (!inputs || !this.targetComplete || !this.budgetValid) return null;
		return {
			source: this.deps.source(),
			target: { ...this.target, projectPath: this.projectPath.trim() },
			inputs,
			budget: { maxLaunches: this.maxLaunches },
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
			!this.starting &&
			preview.response.diagnostics.every((diagnostic) => diagnostic.severity !== 'error') &&
			preview.response.forkPairs.every((pair) => pair.status !== 'refused') &&
			(!preview.response.requiresBypassConfirmation || this.confirmBypass)
		);
	}

	async runPreview(): Promise<void> {
		const request = this.#request();
		if (!request) return;
		this.#controller?.abort();
		const controller = new AbortController();
		this.#controller = controller;
		this.previewing = true;
		this.error = null;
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
		const confirmBypass = preview.response.requiresBypassConfirmation && this.confirmBypass;
		const key = stableJsonStringify([preview.request, preview.response.previewDigest, confirmBypass]);
		if (this.#startIntent?.key !== key) this.#startIntent = { key, requestId: createRandomId() };
		const requestId = this.#startIntent.requestId;
		this.starting = true;
		this.error = null;
		this.outcomeUnknown = false;
		try {
			const response = await this.deps.start({
				...preview.request,
				requestId,
				previewDigest: preview.response.previewDigest,
				confirmBypass,
			});
			this.#startIntent = null;
			return response.run;
		} catch (error) {
			const definite = isDefiniteMutationFailure(error);
			if (definite) this.#startIntent = null;
			this.outcomeUnknown = !definite;
			this.error = error instanceof Error ? error.message : String(error);
			return null;
		} finally {
			this.starting = false;
		}
	}

	cancel(): void {
		this.#controller?.abort();
		this.#controller = null;
		this.previewing = false;
	}
}
