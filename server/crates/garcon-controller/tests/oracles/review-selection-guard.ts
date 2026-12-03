import type { PullRequestSummary } from '../../../../../common/gh.ts';
import type { PullRequestReviewSettings } from '../../../../../common/pull-request-reviews.ts';

type Input = {
  settings: PullRequestReviewSettings;
  pull: PullRequestSummary;
  history: { attempts: number };
  startedInLastDay: number;
  now?: number;
  headObservedAt?: number;
};

export function accepts(input: Input): boolean {
  return [
    input.settings.debounceMinutes,
    input.settings.maxAttemptsPerCommit,
    input.settings.dailyReviewLimit,
    input.settings.filters.maxChangedLines ?? 0,
    input.history.attempts,
    input.startedInLastDay,
  ].every((value) => Number.isSafeInteger(value) && value >= 0)
    && Number.isSafeInteger(input.now ?? 0)
    && Number.isSafeInteger(input.headObservedAt ?? 0)
    && ['open', 'closed', 'merged'].includes(input.pull.state)
    && ['none', 'passing', 'failing', 'pending'].includes(input.pull.checksState)
    && ['owner', 'member', 'collaborator', 'contributor', 'first_time_contributor', 'first_timer', 'mannequin', 'none'].includes(input.pull.authorAssociation)
    && (input.pull.reviewDecision === null || ['approved', 'changes_requested', 'review_required'].includes(input.pull.reviewDecision))
    && (input.pull.reviewRequest === null || ['me', 'team'].includes(input.pull.reviewRequest));
}
