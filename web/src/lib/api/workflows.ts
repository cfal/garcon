import type {
	WorkflowAbandonRequest,
	WorkflowAddOperationRequest,
	WorkflowBudgetPreviewRequest,
	WorkflowExtendBudgetRequest,
	WorkflowDecideRequest,
	WorkflowItemRequest,
	WorkflowPreviewRequest,
	WorkflowPublishRequest,
	WorkflowRetryRequest,
	WorkflowRunCommand,
	WorkflowRunOriginKind,
	WorkflowSidebarResponse,
	WorkflowSimulateRequest,
	WorkflowStartRequest,
	WorkflowValidateRequest,
} from '$shared/workflow-types';
import { WORKFLOW_CAPTURE_PATH, type WorkflowCaptureRequest } from '$shared/workflow-capture';
import { apiGet, apiPost } from './client.js';
import {
	decodeBundleResponse,
	decodeCaptureResponse,
	decodeDefinition,
	decodeDefinitionResponse,
	decodeDefinitionsResponse,
	decodePreviewResponse,
	decodeRunDetail,
	decodeRunResponse,
	decodeRunsResponse,
	decodeSidebarResponse,
	decodeSimulateResponse,
	decodeValidateResponse,
} from './workflow-decoders.js';

const endpoint = '/api/v1/workflows';
const SIMULATION_TIMEOUT_MS = 60_000;

function query(params: Record<string, string | undefined>): string {
	const search = new URLSearchParams();
	for (const [key, value] of Object.entries(params)) {
		if (value !== undefined) search.set(key, value);
	}
	const encoded = search.toString();
	return encoded ? `?${encoded}` : '';
}

export async function validateWorkflow(request: WorkflowValidateRequest, signal?: AbortSignal) {
	return decodeValidateResponse(await apiPost<unknown>(`${endpoint}/validate`, request, { signal }));
}

export async function simulateWorkflow(request: WorkflowSimulateRequest, signal?: AbortSignal) {
	return decodeSimulateResponse(
		await apiPost<unknown>(`${endpoint}/simulate`, request, {
			signal,
			timeoutMs: SIMULATION_TIMEOUT_MS,
		}),
	);
}

export async function listWorkflowDefinitions(cursor?: string, signal?: AbortSignal) {
	return decodeDefinitionsResponse(
		await apiGet<unknown>(`${endpoint}/definitions${query({ cursor })}`, { signal }),
	);
}

export async function getWorkflowDefinition(id: string, cursor?: string, signal?: AbortSignal) {
	return decodeDefinitionResponse(
		await apiGet<unknown>(`${endpoint}/definitions/detail${query({ id, cursor })}`, { signal }),
	);
}

export async function publishWorkflowDefinition(request: WorkflowPublishRequest) {
	return decodeDefinition(await apiPost<unknown>(`${endpoint}/definitions/publish`, request));
}

export async function getWorkflowBundle(digest: string, signal?: AbortSignal) {
	return decodeBundleResponse(
		await apiGet<unknown>(`${endpoint}/bundles${query({ digest })}`, { signal }),
	);
}

export async function previewWorkflow(request: WorkflowPreviewRequest, signal?: AbortSignal) {
	return decodePreviewResponse(await apiPost<unknown>(`${endpoint}/preview`, request, { signal }));
}

function runMutation<Request extends WorkflowRunCommand | WorkflowStartRequest>(suffix = '') {
	const url = `${endpoint}/runs${suffix}`;
	return async (request: Request) => decodeRunResponse(await apiPost<unknown>(url, request));
}

export const startWorkflow = runMutation<WorkflowStartRequest>();
export const decideWorkflowOperation = runMutation<WorkflowDecideRequest>('/decide');
export const addWorkflowItem = runMutation<WorkflowItemRequest>('/items');
export const addWorkflowOperation = runMutation<WorkflowAddOperationRequest>('/operations');
export const stopWorkflowRun = runMutation<WorkflowRunCommand>('/stop');
export const retryWorkflowOperation = runMutation<WorkflowRetryRequest>('/retry');
export const abandonWorkflowOperation = runMutation<WorkflowAbandonRequest>('/abandon');
export const archiveWorkflowRun = runMutation<WorkflowRunCommand>('/archive');
export const extendWorkflowBudget = runMutation<WorkflowExtendBudgetRequest>('/extend-budget');

export async function listWorkflowRuns(
	cursor?: string,
	signal?: AbortSignal,
	origin?: WorkflowRunOriginKind,
) {
	return decodeRunsResponse(
		await apiGet<unknown>(`${endpoint}/runs${query({ cursor, origin })}`, { signal }),
	);
}

export async function getWorkflowRun(runId: string, cursor?: string, signal?: AbortSignal) {
	return decodeRunDetail(
		await apiGet<unknown>(`${endpoint}/runs/detail${query({ runId, cursor })}`, { signal }),
	);
}

export async function getWorkflowSidebar(signal: AbortSignal): Promise<WorkflowSidebarResponse> {
	return decodeSidebarResponse(await apiGet<unknown>(`${endpoint}/runs/sidebar`, { signal }));
}

export async function previewWorkflowBudget(request: WorkflowBudgetPreviewRequest, signal?: AbortSignal) {
	return decodePreviewResponse(
		await apiPost<unknown>(`${endpoint}/runs/budget-preview`, request, { signal }),
	);
}

export async function captureWorkflow(request: WorkflowCaptureRequest, signal?: AbortSignal) {
	return decodeCaptureResponse(
		await apiPost<unknown>(WORKFLOW_CAPTURE_PATH, request, { signal, timeoutMs: SIMULATION_TIMEOUT_MS }),
	);
}
