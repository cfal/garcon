import type { HandoverPullRequestRepository, PullRequestConnection, PullRequestConnectionResponse } from '$shared/pull-request-browser';
import { apiPost } from './client.js';
import { WorkflowDecodeError } from './workflow-decoders.js';

export async function handoverWorkflowRepository(connection: PullRequestConnection): Promise<PullRequestConnection> {
	const request = { connectionId: connection.id, expectedUpdatedAt: connection.updatedAt, confirm: true } satisfies HandoverPullRequestRepository;
	const response = await apiPost<PullRequestConnectionResponse>('/api/v1/pull-requests/connections/handover', request);
	const next = response?.connection;
	if (!next || next.id !== connection.id || next.legacyReview || next.executorId !== connection.executorId ||
		next.projectPath !== connection.projectPath || next.viewerLogin !== connection.viewerLogin ||
		next.repository?.host !== connection.repository.host || next.repository?.nameWithOwner !== connection.repository.nameWithOwner) {
		throw new WorkflowDecodeError('pullRequestConnection.handover');
	}
	return next;
}
