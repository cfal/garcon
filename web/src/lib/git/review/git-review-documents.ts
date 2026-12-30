import type { ApiFetchOptions } from '$lib/api/client.js';
import type { GitProjectTarget, GitReviewDocumentRef } from '$lib/api/git-client.js';
import type { GitDiffFileRequest, GitDiffTab } from '$lib/api/git.js';
import type { GitComparisonFileRequest } from '$lib/api/git-comparison.js';
import {
	requestGitReviewDocumentFileBodies,
	type GitReviewBodyPurpose,
	type GitReviewDocumentFileBodiesExpired,
	type GitReviewDocumentFileBodiesReady,
	type GitReviewDocumentFileBodiesResponse,
	type GitReviewDocumentFileBodiesStale,
} from '$lib/api/git-review-documents.js';
import { createIndexedGitReviewFileBody, type GitReviewFileBody } from './git-review-body-index.js';
import {
	finishGitReviewPerformanceSpan,
	markGitReviewBodyReady,
	startGitReviewPerformanceSpan,
} from './git-review-performance.js';
import * as m from '$lib/paraglide/messages.js';

export interface GitReviewDocumentIndexedFileBodiesReady extends GitReviewDocumentFileBodiesReady {
	files: Record<string, GitReviewFileBody>;
}

export interface GitReviewBodyFetchOptions extends ApiFetchOptions {
	onIndexedBodies?: (result: GitReviewDocumentIndexedFileBodiesReady, paths: string[]) => void;
}

export type GitReviewDocumentIndexedFileBodiesResponse =
	| GitReviewDocumentIndexedFileBodiesReady
	| GitReviewDocumentFileBodiesStale
	| GitReviewDocumentFileBodiesExpired;

export async function getGitReviewDocumentFileBodies(
	target: GitProjectTarget,
	document: GitReviewDocumentRef,
	files: string[],
	purpose: GitReviewBodyPurpose,
	options?: GitReviewBodyFetchOptions,
): Promise<GitReviewDocumentIndexedFileBodiesResponse> {
	const { onIndexedBodies, ...fetchOptions } = options ?? {};
	const bodySpan = startGitReviewPerformanceSpan(
		purpose === 'visible' ? 'body-visible' : 'body-prefetch',
	);
	let bodySpanFinished = false;
	let response: GitReviewDocumentFileBodiesResponse;
	try {
		response = await requestGitReviewDocumentFileBodies(
			target,
			document,
			files,
			purpose,
			fetchOptions,
			(json) => {
				finishGitReviewPerformanceSpan(bodySpan);
				bodySpanFinished = true;
				const decodeSpan = startGitReviewPerformanceSpan('json-decode');
				try {
					return JSON.parse(json);
				} finally {
					finishGitReviewPerformanceSpan(decodeSpan);
				}
			},
		);
	} finally {
		if (!bodySpanFinished) finishGitReviewPerformanceSpan(bodySpan);
	}
	if (response.status !== 'ready') return response;
	markGitReviewBodyReady(response.documentId, purpose);
	const indexed: Record<string, GitReviewFileBody> = Object.create(null);
	for (const path of new Set(files)) {
		const body = Object.hasOwn(response.files, path) ? response.files[path] : undefined;
		if (!body) continue;
		options?.signal?.throwIfAborted();
		try {
			indexed[path] = await createIndexedGitReviewFileBody(body, options?.signal ?? undefined);
		} catch (error) {
			if (options?.signal?.aborted) throw error;
			indexed[path] = {
				...body,
				patch: null,
				patchIndex: null,
				bodyState: 'error',
				error: error instanceof Error ? error.message : m.git_review_index_failed(),
			};
		}
		options?.signal?.throwIfAborted();
		onIndexedBodies?.(
			{
				status: 'ready',
				documentId: response.documentId,
				files: { [path]: indexed[path] },
				errors: {},
				deferredFiles: [],
			},
			[path],
		);
		options?.signal?.throwIfAborted();
	}
	return {
		...response,
		files: indexed,
	};
}

export async function getGitCommitFileBodies(
	target: GitProjectTarget,
	document: GitReviewDocumentRef,
	commit: string,
	files: GitDiffFileRequest[],
	options?: GitReviewBodyFetchOptions & {
		parent?: string | null;
		context?: number;
		purpose?: GitReviewBodyPurpose;
	},
): Promise<GitReviewDocumentIndexedFileBodiesResponse> {
	const {
		parent: _parent = null,
		context: _context = 5,
		purpose = 'prefetch',
		...fetchOptions
	} = options ?? {};
	return getGitReviewDocumentFileBodies(
		target,
		document,
		files.map((file) => file.path),
		purpose,
		fetchOptions,
	);
}

export async function getGitReviewFileBodies(
	target: GitProjectTarget,
	document: GitReviewDocumentRef,
	files: string[],
	tab: GitDiffTab,
	context = 5,
	options?: GitReviewBodyFetchOptions & { purpose?: GitReviewBodyPurpose },
): Promise<GitReviewDocumentIndexedFileBodiesResponse> {
	void tab;
	void context;
	const { purpose = 'prefetch', ...fetchOptions } = options ?? {};
	return getGitReviewDocumentFileBodies(target, document, files, purpose, fetchOptions);
}

type GitComparisonBodyTarget =
	{ kind: 'revision'; hash: string } | { kind: 'working-tree'; fingerprint: string };

export async function getGitComparisonFileBodies(
	target: GitProjectTarget,
	document: GitReviewDocumentRef,
	effectiveFromHash: string,
	to: GitComparisonBodyTarget,
	files: GitComparisonFileRequest[],
	options?: GitReviewBodyFetchOptions & {
		context?: number;
		purpose?: GitReviewBodyPurpose;
	},
): Promise<GitReviewDocumentIndexedFileBodiesResponse> {
	const { context: _context = 5, purpose = 'prefetch', ...fetchOptions } = options ?? {};
	void effectiveFromHash;
	void to;
	return getGitReviewDocumentFileBodies(
		target,
		document,
		files.map((file) => file.path),
		purpose,
		fetchOptions,
	);
}
