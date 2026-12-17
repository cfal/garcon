import type { GitQuickSummaryReady } from '$lib/api/git';
import * as m from '$lib/paraglide/messages.js';

export function gitSummaryPresentation(summary: GitQuickSummaryReady | null, lastError: string | null) {
	const stats = summary?.diffStats;
	const lineStats = stats && (stats.additions > 0 || stats.deletions > 0) ? stats : null;
	const parts: string[] = [m.git_changes_commit()];
	if (lineStats?.additions) parts.push(m.git_quick_status_additions({ count: lineStats.additions }));
	if (lineStats?.deletions) parts.push(m.git_quick_status_deletions({ count: lineStats.deletions }));
	if (summary?.hasUntracked) parts.push(m.git_quick_status_new_files());
	else if (summary?.hasChanges && !lineStats) parts.push(m.git_quick_status_changes());
	else if (summary && !summary.hasChanges) parts.push(m.git_quick_status_no_changes());
	if (summary?.diffStats === null) parts.push(m.git_quick_status_stats_unavailable());
	if (lastError) parts.push(lastError);
	else if (!summary) parts.push(m.status_loading());
	return { lineStats, description: parts.join(' · ') };
}
