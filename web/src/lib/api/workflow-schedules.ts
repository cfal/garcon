import {
	normalizeCreateScheduledPromptResponse,
	type CreateScheduledPromptResponse,
	type CreateWorkflowScheduleRequest,
	type WorkflowScheduleConfig,
	type WorkflowSchedulePreviewResponse,
} from '$shared/scheduled-prompts';
import { apiPost } from './client.js';
import { decodePreviewResponse, WorkflowDecodeError } from './workflow-decoders.js';

const endpoint = '/api/v1/scheduled-prompts/workflows';

export async function previewWorkflowSchedule(config: WorkflowScheduleConfig, signal: AbortSignal): Promise<WorkflowSchedulePreviewResponse> {
	const value = await apiPost<Partial<WorkflowSchedulePreviewResponse> | null>(`${endpoint}/preview`, config, { signal });
	if (typeof value?.configDigest !== 'string' || !value.configDigest) throw new WorkflowDecodeError('workflowSchedulePreview.configDigest');
	return { configDigest: value.configDigest, preview: decodePreviewResponse(value.preview) };
}

export async function createWorkflowSchedule(request: CreateWorkflowScheduleRequest): Promise<CreateScheduledPromptResponse> {
	const value = normalizeCreateScheduledPromptResponse(await apiPost<unknown>(endpoint, request));
	const target = value?.scheduledPrompt.target;
	if (!value || target?.type !== 'published-workflow' || target.definitionId !== request.config.definitionId ||
		target.revision !== request.config.revision) throw new WorkflowDecodeError('workflowSchedule');
	return value;
}
