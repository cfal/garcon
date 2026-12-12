import type {
	EnablePullRequestTriggerRequest,
	PausePullRequestTriggerRequest,
	PullRequestTriggerConfig,
	PullRequestTriggerPreviewResponse,
	PullRequestTriggerResponse,
	PullRequestWorkflowPostResponse,
} from '$shared/pull-request-trigger';
import { apiGet, apiPost } from './client.js';
import { decodePullRequestTriggerPreview, decodePullRequestTriggerResponse, decodePullRequestWorkflowPost } from './workflow-decoders.js';

const endpoint = '/api/v1/pull-requests/triggers';

export async function getPullRequestTrigger(connectionId: string, signal?: AbortSignal): Promise<PullRequestTriggerResponse> {
	const query = new URLSearchParams({ connectionId });
	return decodePullRequestTriggerResponse(await apiGet<unknown>(`${endpoint}?${query}`, { signal }));
}

export async function previewPullRequestTrigger(config: PullRequestTriggerConfig, signal: AbortSignal): Promise<PullRequestTriggerPreviewResponse> {
	return decodePullRequestTriggerPreview(await apiPost<unknown>(`${endpoint}/preview`, config, { signal }));
}

export async function enablePullRequestTrigger(request: EnablePullRequestTriggerRequest): Promise<PullRequestTriggerResponse> {
	return decodePullRequestTriggerResponse(await apiPost<unknown>(`${endpoint}/enable`, request));
}

export async function pausePullRequestTrigger(request: PausePullRequestTriggerRequest): Promise<PullRequestTriggerResponse> {
	return decodePullRequestTriggerResponse(await apiPost<unknown>(`${endpoint}/pause`, request));
}

export async function getPullRequestWorkflowPost(runId: string, signal: AbortSignal): Promise<PullRequestWorkflowPostResponse> {
	return decodePullRequestWorkflowPost(await apiGet<unknown>(`${endpoint}/post-status?${new URLSearchParams({ runId })}`, { signal }));
}
