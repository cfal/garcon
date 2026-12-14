import type { JsonObject } from './json.js';
import type { GhActorIdentity } from './gh.js';
import type { PullRequestReviewPost } from './pull-request-reviews.js';
import type { WorkflowBudget, WorkflowPreviewResponse, WorkflowTarget } from './workflow-types.js';

export type PullRequestEventField = 'repository' | 'number' | 'observedHead';

export interface PullRequestTriggerConfig {
  connectionId: string;
  definitionId: string;
  revision: number;
  target: WorkflowTarget;
  budget: WorkflowBudget;
  fixedInputs: JsonObject;
  eventInputs: Record<string, PullRequestEventField>;
  filters: {
    skipDrafts: boolean;
    trustedAuthorsOnly: boolean;
    onlyWhenReviewRequested: boolean;
  };
  debounceMinutes: number;
  dailyLimit: number;
  maxFirings: number;
  postToGithub?: boolean;
}

export type PullRequestTriggerExclusion =
  | 'draft' | 'fork' | 'untrustedAuthor' | 'reviewNotRequested' | 'invalidEvent';

export interface PullRequestTriggerMatch {
  number: number;
  observedHead: string;
  exclusion: PullRequestTriggerExclusion | null;
}

export interface PullRequestTriggerPreviewResponse {
  configDigest: string;
  preview: WorkflowPreviewResponse;
  pulls: PullRequestTriggerMatch[];
  postingActor: GhActorIdentity | null;
}

export interface EnablePullRequestTriggerRequest {
  config: PullRequestTriggerConfig;
  configDigest: string;
  expectedGeneration?: number;
  confirmGithubPosting?: boolean;
}

export interface PausePullRequestTriggerRequest {
  triggerId: string;
  expectedGeneration: number;
}

export interface PullRequestTriggerView {
  id: string;
  config: PullRequestTriggerConfig;
  generation: number;
  enabled: boolean;
  baselineEstablished: boolean;
  pendingClaim: boolean;
  remainingFirings: number;
}

export interface PullRequestTriggerResponse {
  trigger: PullRequestTriggerView | null;
}

export interface PullRequestWorkflowPostResponse {
  post: PullRequestReviewPost | null;
}

export interface AbandonPullRequestWorkflowPostRequest {
  runId: string;
  confirm: true;
}
