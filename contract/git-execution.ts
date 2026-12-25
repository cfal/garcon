import type { GitResults, GitMethod } from './git.js';
import type { GitOperationDiagnostics } from './git-diagnostics.js';
import type { GhResults } from './gh.js';

export interface GitExecutorScope {
  readonly executorId: string;
  readonly instanceId: string;
}

export interface GitProjectTarget {
  readonly executorId: string;
  readonly projectPath: string;
}

export interface GitReviewDocumentRef extends GitExecutorScope {
  readonly documentId: string;
}

export interface GitSelectionProof {
  readonly document: GitReviewDocumentRef;
  readonly bodyFingerprint: string;
  readonly patchDigest: string;
}

export type ExecutionGitResults = { [K in GitMethod]: GitResults[K] & GitExecutorScope & { diagnostics?: GitOperationDiagnostics } };
export type ExecutionGhResults = { [K in keyof GhResults]: GhResults[K] & GitExecutorScope };

const GIT_OPERATION_TIMEOUT_MS = 30_000;
export const GH_DETAIL_TIMEOUT_MS = 60_000;

export function ghOperationTimeoutMs(method: keyof GhResults): number {
  return method === 'getPullRequest' || method === 'listPullRequests'
    ? GH_DETAIL_TIMEOUT_MS : GIT_OPERATION_TIMEOUT_MS;
}
export const GIT_MAX_RESULT_BYTES = 4 * 1024 * 1024;
export const GIT_MAX_CONCURRENT_QUERIES = 8;
