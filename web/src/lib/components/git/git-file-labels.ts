import type { GitFileReviewCategory } from '$lib/api/git';
import * as m from '$lib/paraglide/messages.js';

export const GIT_FILE_CATEGORY_LABELS: Record<
	Exclude<GitFileReviewCategory, 'normal'>,
	() => string
> = {
	generated: m.git_file_category_generated,
	lockfile: m.git_file_category_lockfile,
	binary: m.git_file_category_binary,
	large: m.git_file_category_large,
};

export function gitFileStatusLabel(status: string): string {
	switch (status) {
		case 'A':
			return m.git_diff_document_status_added();
		case 'D':
			return m.git_diff_document_status_deleted();
		case 'R':
			return m.git_diff_document_status_renamed();
		case 'C':
			return m.git_diff_document_status_copied();
		default:
			return m.git_diff_document_status_modified();
	}
}
