import { apiFetch, parseApiResponse, readResponseText, ApiError, type ApiFetchOptions } from './client.js';
import {
	assertGitResponseScope,
	gitProjectFields,
	gitDocumentKey,
	type GitProjectTarget,
	type GitReviewDocumentRef,
} from './git-client.js';
import type { GitExecutorScope } from '$shared/git-execution';
import type {
	GitReviewBodyPurpose,
	GitReviewDocumentFileBodiesResponse,
	GitReviewDocumentSummary as WireSummary,
} from '$shared/git';
export type {
	GitReviewBodyPurpose,
	GitReviewBodyState,
	GitReviewCollectionLimit,
	GitReviewDocumentLimits,
	GitReviewLimitReason,
	GitReviewFileSummary,
	GitReviewFilePatchBody,
	GitReviewDocumentFileBodiesReady,
	GitReviewDocumentFileBodiesResponse,
	GitReviewDocumentFileBodiesStale,
	GitReviewDocumentFileBodiesExpired,
} from '$shared/git';
export { GIT_REVIEW_DOCUMENT_LIMITS as DEFAULT_GIT_REVIEW_DOCUMENT_LIMITS } from '$shared/git';
export type { GitReviewMode as GitFileReviewMode } from '$shared/git';

export interface GitReviewDocumentSummary extends WireSummary {
	document: GitReviewDocumentRef;
}

export async function requestGitReviewDocumentFileBodies(
	target: GitProjectTarget,
	document: GitReviewDocumentRef,
	files: string[],
	purpose: GitReviewBodyPurpose,
	options: ApiFetchOptions,
	decode: (json: string) => GitReviewDocumentFileBodiesResponse & GitExecutorScope,
): Promise<GitReviewDocumentFileBodiesResponse> {
	const rawResponse = await apiFetch('/api/v1/git/review-documents/files', {
		...options,
		method: 'POST',
		body: JSON.stringify({ ...gitProjectFields(target), document, files, purpose }),
	});
	const response = rawResponse.ok
		? decode(await readResponseText(rawResponse))
		: await parseApiResponse<GitReviewDocumentFileBodiesResponse & GitExecutorScope>(rawResponse);
	assertGitResponseScope(response, target.executorId);
	if (response.instanceId !== document.instanceId || response.documentId !== document.documentId) {
		throw new ApiError(
			409,
			'Git review belongs to a different serving instance or document.',
			'GIT_STALE_DOCUMENT',
		);
	}
	if (response.status !== 'ready') return { ...response, documentId: gitDocumentKey(document) };
	if (!Array.isArray(response.deferredFiles)) {
		throw new ApiError(502, 'Invalid Git review body deferrals.', 'GIT_INVALID_RESULT');
	}
	const requested = new Set(files);
	const returned = [...Object.keys(response.files), ...response.deferredFiles];
	if (
		new Set(returned).size !== returned.length ||
		returned.some((path) => !requested.has(path)) ||
		requested.size !== returned.length ||
		(files.length === 1 && response.deferredFiles.length > 0)
	) {
		throw new ApiError(502, 'Invalid Git review body response.', 'GIT_INVALID_RESULT');
	}
	return { ...response, documentId: gitDocumentKey(document) };
}
