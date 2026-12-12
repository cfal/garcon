import type { JsonObject } from './json.js';
import type { WorkflowBudget, WorkflowTarget } from './workflow-types.js';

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
}

export type PullRequestTriggerExclusion =
  | 'draft' | 'fork' | 'untrustedAuthor' | 'reviewNotRequested' | 'invalidEvent';

export interface PullRequestTriggerMatch {
  number: number;
  observedHead: string;
  exclusion: PullRequestTriggerExclusion | null;
}
