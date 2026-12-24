import { describe, expect, it } from 'vitest';

import {
	COMPOSER_STATUS_BAR_DEFAULTS,
	composerStatusBarNeedsGit,
	composerStatusBarPresentation,
} from '../composer-status-bar.js';

const combinations = Array.from({ length: 16 }, (_, mask) => ({
	composerStatusBarProjectPath: Boolean(mask & 1),
	composerStatusBarGitBranch: Boolean(mask & 2),
	composerStatusBarCommit: Boolean(mask & 4),
	composerStatusBarAlwaysShowScheduledTasks: Boolean(mask & 8),
}));

describe('composer status bar policy', () => {
	it.each(combinations)('selects applicable content for %j', (preferences) => {
		for (const classification of ['git', 'non-git', 'unknown'] as const) {
			for (const gitAvailable of [true, false]) {
				const gitItems = classification === 'git' && gitAvailable;
				const projectPath = preferences.composerStatusBarProjectPath;
				const gitBranch = gitItems && preferences.composerStatusBarGitBranch;
				const commit = gitItems && preferences.composerStatusBarCommit;
				expect(
					composerStatusBarPresentation(preferences, {
						projectPath: '/project',
						classification,
						gitAvailable,
					}),
				).toEqual({
					projectPath,
					gitBranch,
					commit,
					discoverGit:
						classification === 'unknown' &&
						gitAvailable &&
						(preferences.composerStatusBarGitBranch || preferences.composerStatusBarCommit),
				});
				expect(
					composerStatusBarPresentation(preferences, {
						projectPath: null,
						classification,
						gitAvailable,
					}),
				).toEqual({ projectPath: false, gitBranch: false, commit: false, discoverGit: false });
			}
		}
	});

	it.each(combinations)(
		'requests Git facts only when the configured content needs them: %j',
		(preferences) => {
			expect(composerStatusBarNeedsGit(preferences)).toBe(
				preferences.composerStatusBarGitBranch || preferences.composerStatusBarCommit,
			);
		},
	);

	it('shows the path before Git discovery completes', () => {
		expect(composerStatusBarNeedsGit(COMPOSER_STATUS_BAR_DEFAULTS)).toBe(true);
		expect(
			composerStatusBarPresentation(COMPOSER_STATUS_BAR_DEFAULTS, {
				projectPath: '/project',
				classification: 'unknown',
				gitAvailable: true,
			}).projectPath,
		).toBe(true);
	});
});
