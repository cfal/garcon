import type {
	PullRequestCheck,
	PullRequestChecksState,
	PullRequestState,
} from '$lib/api/pull-requests';
import * as m from '$lib/paraglide/messages.js';

export interface PrBadge {
	label: string;
	class: string;
}

export function prStateBadge(state: PullRequestState, isDraft: boolean): PrBadge {
	if (isDraft) return { label: m.pull_request_draft(), class: 'bg-muted text-muted-foreground' };
	if (state === 'merged') return { label: m.pull_request_state_merged(), class: 'bg-pr-merged/15 text-pr-merged' };
	if (state === 'closed') return { label: m.pull_request_state_closed(), class: 'bg-git-deleted/15 text-git-deleted' };
	return { label: m.pull_request_state_open(), class: 'bg-git-added/15 text-git-added' };
}

export function checksStateLabel(state: PullRequestChecksState): string {
	switch (state) {
		case 'passing':
			return m.pull_request_checks_state_passing();
		case 'failing':
			return m.pull_request_checks_state_failing();
		case 'pending':
			return m.pull_request_checks_state_running();
		default:
			return '';
	}
}

export function checksStateClass(state: PullRequestChecksState): string {
	switch (state) {
		case 'passing':
			return 'text-git-added';
		case 'failing':
			return 'text-git-deleted';
		case 'pending':
			return 'text-diff-modified-foreground';
		default:
			return 'text-muted-foreground';
	}
}

export function fileStatusLabel(status: string): string {
	switch (status) {
		case 'A':
			return m.git_diff_document_status_added();
		case 'D':
			return m.git_diff_document_status_deleted();
		case 'R':
			return m.git_diff_document_status_renamed();
		default:
			return m.git_diff_document_status_modified();
	}
}

export function fileStatusClass(status: string): string {
	switch (status) {
		case 'A':
			return 'text-git-added';
		case 'D':
			return 'text-git-deleted';
		case 'R':
			return 'text-git-renamed';
		default:
			return 'text-git-modified';
	}
}

const CHECK_ORDER: Record<PullRequestCheck['state'], number> = {
	failure: 0,
	pending: 1,
	success: 2,
	neutral: 3,
	skipped: 4,
};

export function sortChecksForReview(checks: readonly PullRequestCheck[]): PullRequestCheck[] {
	return checks.toSorted((left, right) => CHECK_ORDER[left.state] - CHECK_ORDER[right.state]);
}

export function checksSummary(checks: readonly PullRequestCheck[]): string {
	const groups: [number, (inputs: { count: number }) => string][] = [
		[CHECK_ORDER.failure, m.pull_request_checks_failing],
		[CHECK_ORDER.pending, m.pull_request_checks_running],
		[CHECK_ORDER.success, m.pull_request_checks_passed],
		[CHECK_ORDER.neutral, m.pull_request_checks_neutral],
		[CHECK_ORDER.skipped, m.pull_request_checks_skipped],
	];
	return groups
		.map(([order, label]) => ({
			label,
			count: checks.filter((check) => CHECK_ORDER[check.state] === order).length,
		}))
		.filter((group) => group.count > 0)
		.map((group) => group.label({ count: group.count }))
		.join(' · ');
}

export function checkStateClass(state: PullRequestCheck['state']): string {
	if (state === 'success') return 'text-git-added';
	if (state === 'failure') return 'text-git-deleted';
	if (state === 'pending') return 'text-diff-modified-foreground';
	return 'text-muted-foreground';
}
