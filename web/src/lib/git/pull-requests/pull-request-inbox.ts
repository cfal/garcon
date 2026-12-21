import type { PullRequestSummary } from '$shared/gh';

export type PullRequestInboxGroupId =
	'needs-my-review' | 'authored-by-me' | 'needs-team-review' | 'other-open';

export interface PullRequestInboxEntry {
	repositoryId: string;
	pull: PullRequestSummary;
}

export interface PullRequestInboxGroup<
	Entry extends PullRequestInboxEntry = PullRequestInboxEntry,
> {
	id: PullRequestInboxGroupId;
	entries: Entry[];
}

export function inboxEntryKey(entry: PullRequestInboxEntry): string {
	return `${entry.repositoryId}#${entry.pull.number}`;
}

export function matchesInboxSearch(entry: PullRequestInboxEntry, query: string): boolean {
	const text = query.trim().toLowerCase();
	if (!text) return true;
	const { pull } = entry;
	const link = /^https?:\/\/[^/\s]+\/[^/\s]+\/[^/\s]+\/pull\/\d+/.exec(text)?.[0];
	if (link) return pull.url.toLowerCase() === link;
	return [pull.title, `#${pull.number}`, String(pull.number), pull.author, pull.headRefName].some(
		(value) => value.toLowerCase().includes(text),
	);
}

function groupOf(entry: PullRequestInboxEntry): PullRequestInboxGroupId {
	if (entry.pull.reviewRequest === 'me') return 'needs-my-review';
	if (entry.pull.authoredByViewer) return 'authored-by-me';
	if (entry.pull.reviewRequest === 'team') return 'needs-team-review';
	return 'other-open';
}

export function groupInbox<Entry extends PullRequestInboxEntry>(
	entries: readonly Entry[],
	options: { query: string; repositoryId: string | null },
): PullRequestInboxGroup<Entry>[] {
	const groups: PullRequestInboxGroup<Entry>[] = [
		{ id: 'needs-my-review', entries: [] },
		{ id: 'authored-by-me', entries: [] },
		{ id: 'needs-team-review', entries: [] },
		{ id: 'other-open', entries: [] },
	];
	const visible = entries
		.filter((entry) => options.repositoryId === null || entry.repositoryId === options.repositoryId)
		.filter((entry) => matchesInboxSearch(entry, options.query))
		.toSorted((left, right) => right.pull.updatedAt.localeCompare(left.pull.updatedAt));
	for (const entry of visible)
		groups.find((group) => group.id === groupOf(entry))!.entries.push(entry);
	return groups;
}
