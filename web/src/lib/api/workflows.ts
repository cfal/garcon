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

export async function startWorkflow(request: WorkflowStartRequest) {
	return decodeRunResponse(await apiPost<unknown>(`${endpoint}/runs`, request));
}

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

export async function decideWorkflowOperation(request: WorkflowDecideRequest) {
	return decodeRunResponse(await apiPost<unknown>(`${endpoint}/runs/decide`, request));
}

export async function addWorkflowItem(request: WorkflowItemRequest) {
	return decodeRunResponse(await apiPost<unknown>(`${endpoint}/runs/items`, request));
}

export async function addWorkflowOperation(request: WorkflowAddOperationRequest) {
	return decodeRunResponse(await apiPost<unknown>(`${endpoint}/runs/operations`, request));
}

export async function stopWorkflowRun(request: WorkflowRunCommand) {
	return decodeRunResponse(await apiPost<unknown>(`${endpoint}/runs/stop`, request));
}

export async function retryWorkflowOperation(request: WorkflowRetryRequest) {
	return decodeRunResponse(await apiPost<unknown>(`${endpoint}/runs/retry`, request));
}

export async function abandonWorkflowOperation(request: WorkflowAbandonRequest) {
	return decodeRunResponse(await apiPost<unknown>(`${endpoint}/runs/abandon`, request));
}

export async function archiveWorkflowRun(request: WorkflowRunCommand) {
	return decodeRunResponse(await apiPost<unknown>(`${endpoint}/runs/archive`, request));
}

export async function previewWorkflowBudget(request: WorkflowBudgetPreviewRequest, signal?: AbortSignal) {
	return decodePreviewResponse(
		await apiPost<unknown>(`${endpoint}/runs/budget-preview`, request, { signal }),
	);
}

export async function extendWorkflowBudget(request: WorkflowExtendBudgetRequest) {
	return decodeRunResponse(await apiPost<unknown>(`${endpoint}/runs/extend-budget`, request));
}

export async function captureWorkflow(request: WorkflowCaptureRequest, signal?: AbortSignal) {
	return decodeCaptureResponse(
		await apiPost<unknown>(WORKFLOW_CAPTURE_PATH, request, { signal, timeoutMs: SIMULATION_TIMEOUT_MS }),
	);
}
