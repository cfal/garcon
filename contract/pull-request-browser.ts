import type { ExecutorPath } from './executor-path.js';
import type { GhRepositoryIdentity, PullRequestSummary } from './gh.js';
import type { PullRequestReviewScan } from './pull-request-reviews.js';

export interface ConnectPullRequestRepository {
  executorId: string;
  projectPath: ExecutorPath;
}

export interface ScanPullRequestRepository {
  connectionId: string;
}

export interface HandoverPullRequestRepository {
  connectionId: string;
  expectedUpdatedAt: string;
  expectedViewerLogin: string;
  confirm: true;
}

export interface PullRequestConnection {
  id: string;
  executorId: string;
  projectPath: ExecutorPath;
  repository: GhRepositoryIdentity;
  url: string;
  viewerLogin: string | null;
  updatedAt: string;
  legacyReview?: true;
  scan: PullRequestReviewScan;
}

export interface PullRequestConnectionsResponse {
  connections: PullRequestConnection[];
}

export interface PullRequestConnectionResponse {
  connection: PullRequestConnection;
}

export interface PullRequestBrowserList {
  connection: PullRequestConnection;
  pulls: PullRequestSummary[];
}
