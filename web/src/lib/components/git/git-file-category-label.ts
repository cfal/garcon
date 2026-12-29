import type { GitFileReviewCategory } from '$lib/api/git';
import * as m from '$lib/paraglide/messages.js';

const labels: Record<Exclude<GitFileReviewCategory, 'normal'>, () => string> = {
	generated: m.git_file_category_generated,
	lockfile: m.git_file_category_lockfile,
	binary: m.git_file_category_binary,
	large: m.git_file_category_large,
};

export function gitFileCategoryLabel(category: GitFileReviewCategory): string {
	return category === 'normal' ? '' : labels[category]();
}
