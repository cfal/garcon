import { apiGet, apiPost, withDefaultTimeout, type ApiFetchOptions } from './client.js';
import { ghApiGet } from './gh.js';
import { gitDocumentKey, gitProjectQuery, type GitProjectTarget } from './git-client.js';
import { WorkflowDecodeError } from './workflow-decode-error.js';
import type { GhRepositoryIdentity, PullRequestDetail as PullRequestDetailWire } from '$shared/gh';
import { ghOperationTimeoutMs } from '$shared/git-execution';
import type {
	ConnectPullRequestRepository,
	HandoverPullRequestRepository,
	PullRequestBrowserList,
	PullRequestConnection,
	PullRequestConnectionResponse,
	PullRequestConnectionsResponse,
	ScanPullRequestRepository,
} from '$shared/pull-request-browser';
export type {
	PullRequestState,
	PullRequestChecksState,
	PullRequestReviewDecision,
	PullRequestMergeable,
	PullRequestThreadSide,
	PullRequestCheckState,
	PullRequestSummary,
	PullRequestListResult,
	PullRequestReviewCommentItem,
	PullRequestThread,
	PullRequestCheck,
} from '$shared/gh';

export interface PullRequestDetail extends PullRequestDetailWire {
	reviewId: string;
	documentId: string;
}

const BROWSER_PATH = '/api/v1/pull-requests';

export function getPullRequestConnections(options?: ApiFetchOptions) {
	return apiGet<PullRequestConnectionsResponse>(BROWSER_PATH, options);
}

export function connectPullRequestRepository(input: ConnectPullRequestRepository) {
	return apiPost<PullRequestConnectionResponse>(`${BROWSER_PATH}/connections`, input, {
		timeoutMs: 75_000,
	});
}

export async function handoverWorkflowRepository(
	connection: PullRequestConnection,
): Promise<PullRequestConnection> {
	const expectedViewerLogin = connection.viewerLogin;
	if (!connection.legacyReview || !expectedViewerLogin?.trim()) {
		throw new Error('Handover requires a legacy connection with a signed-in GitHub account.');
	}
	const request = {
		connectionId: connection.id,
		expectedViewerLogin,
		expectedUpdatedAt: connection.updatedAt,
		confirm: true,
	} satisfies HandoverPullRequestRepository;
	const response = await apiPost<PullRequestConnectionResponse>(
		`${BROWSER_PATH}/connections/handover`,
		request,
	);
	const next = response?.connection;
	if (
		!next ||
		next.id !== connection.id ||
		next.legacyReview ||
		next.executorId !== connection.executorId ||
		next.projectPath !== connection.projectPath ||
		next.viewerLogin !== expectedViewerLogin ||
		next.repository?.host !== connection.repository.host ||
		next.repository?.nameWithOwner !== connection.repository.nameWithOwner
	) {
		throw new WorkflowDecodeError('pullRequestConnection.handover');
	}
	return next;
}

export function listConnectedPullRequests(connectionId: string, options?: ApiFetchOptions) {
	return apiGet<PullRequestBrowserList>(
		`${BROWSER_PATH}/list?${new URLSearchParams({ connectionId })}`,
		options,
	);
}

export async function getConnectedPullRequest(
	connection: PullRequestConnection,
	number: number,
	options?: ApiFetchOptions,
): Promise<PullRequestDetail> {
	const query = new URLSearchParams({ connectionId: connection.id, number: String(number) });
	const detail = await apiGet<PullRequestDetailWire>(
		`${BROWSER_PATH}/detail?${query}`,
		withDefaultTimeout(options, ghOperationTimeoutMs('getPullRequest')),
	);
	const reviewId = JSON.stringify([
		BROWSER_PATH,
		connection.id,
		connection.executorId,
		connection.projectPath,
		connection.repository.host,
		connection.repository.nameWithOwner,
		connection.viewerLogin,
		detail.number,
	]);
	return {
		...detail,
		reviewId,
		documentId: JSON.stringify([reviewId, detail.headRefOid, detail.updatedAt]),
	};
}

export function scanPullRequestRepository(input: ScanPullRequestRepository) {
	return apiPost<{ accepted: true }>(`${BROWSER_PATH}/scan`, input);
}

export async function getPullRequest(
	target: GitProjectTarget & { repository: GhRepositoryIdentity },
	number: number,
	options?: ApiFetchOptions,
): Promise<PullRequestDetail> {
	const query = new URLSearchParams(gitProjectQuery(target));
	query.set('number', String(number));
	query.set('repositoryHost', target.repository.host);
	query.set('repositoryName', target.repository.nameWithOwner);
	const detail = await ghApiGet<PullRequestDetailWire>(
		target.executorId,
		`/api/v1/gh/pull-request?${query}`,
		withDefaultTimeout(options, ghOperationTimeoutMs('getPullRequest')),
	);
	return {
		...detail,
		reviewId: JSON.stringify([
			target.executorId,
			target.projectPath,
			target.repository.host,
			target.repository.nameWithOwner,
			detail.number,
		]),
		documentId: gitDocumentKey({
			...detail,
			documentId: JSON.stringify([
				target.projectPath,
				target.repository.host,
				target.repository.nameWithOwner,
				detail.number,
				detail.headRefOid,
				detail.updatedAt,
			]),
		}),
	};
}
