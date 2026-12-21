import { stableJsonStringify } from '$shared/json';
import {
	normalizeCreateScheduledPromptResponse,
	type CreateScheduledPromptResponse,
	type CreateWorkflowScheduleRequest,
	type PreviewWorkflowScheduleUpdateRequest,
	type UpdateWorkflowScheduleRequest,
	type WorkflowScheduleConfig,
	type WorkflowSchedulePreviewResponse,
} from '$shared/scheduled-prompts';
import { apiPost, apiPut } from './client.js';
import { decodePreviewResponse, WorkflowDecodeError } from './workflow-decoders.js';

const endpoint = '/api/v1/scheduled-prompts/workflows';

async function previewWorkflowScheduleAt(
	url: string,
	body: WorkflowScheduleConfig | PreviewWorkflowScheduleUpdateRequest,
	signal: AbortSignal,
): Promise<WorkflowSchedulePreviewResponse> {
	const value = await apiPost<Partial<WorkflowSchedulePreviewResponse> | null>(url, body, { signal });
	if (typeof value?.configDigest !== 'string' || !value.configDigest) throw new WorkflowDecodeError('workflowSchedulePreview.configDigest');
	return { configDigest: value.configDigest, preview: decodePreviewResponse(value.preview) };
}

export async function previewWorkflowSchedule(config: WorkflowScheduleConfig, signal: AbortSignal): Promise<WorkflowSchedulePreviewResponse> {
	return previewWorkflowScheduleAt(`${endpoint}/preview`, config, signal);
}

export async function previewWorkflowScheduleUpdate(request: PreviewWorkflowScheduleUpdateRequest, signal: AbortSignal): Promise<WorkflowSchedulePreviewResponse> {
	return previewWorkflowScheduleAt(`${endpoint}/update-preview`, request, signal);
}

function publishedWorkflowScheduleReceipt(value: unknown, config: WorkflowScheduleConfig): CreateScheduledPromptResponse {
	const receipt = normalizeCreateScheduledPromptResponse(value);
	const target = receipt?.scheduledPrompt.target;
	if (!receipt || target?.type !== 'published-workflow' || target.definitionId !== config.definitionId ||
		target.revision !== config.revision || stableJsonStringify(target.target) !== stableJsonStringify(config.target)) throw new WorkflowDecodeError('workflowSchedule');
	return receipt;
}

export async function createWorkflowSchedule(request: CreateWorkflowScheduleRequest): Promise<CreateScheduledPromptResponse> {
	return publishedWorkflowScheduleReceipt(await apiPost<unknown>(endpoint, request), request.config);
}

export async function updateWorkflowSchedule(request: UpdateWorkflowScheduleRequest): Promise<CreateScheduledPromptResponse> {
	const receipt = publishedWorkflowScheduleReceipt(await apiPut<unknown>(endpoint, request), request.config);
	if (receipt.scheduledPrompt.id !== request.id) throw new WorkflowDecodeError('workflowSchedule');
	return receipt;
}
