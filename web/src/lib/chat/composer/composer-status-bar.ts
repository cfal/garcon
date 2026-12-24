import type { GitRepositoryClassification } from '$lib/git/surface/git-quick-summary.svelte.js';

export const TRAY_TARGET_BUTTON_CLASS =
	'inline-flex h-[32px] w-[32px] items-center justify-center gap-1.5 rounded-md border border-border bg-background/65 px-0 py-1 text-xs text-muted-foreground hover:bg-muted transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

export const TRAY_ACTION_BUTTON_CLASS =
	'inline-flex h-[32px] items-center justify-center rounded-md border border-border bg-background/70 text-xs transition-colors hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

export interface ComposerStatusBarPreferences {
	composerStatusBarProjectPath: boolean;
	composerStatusBarGitBranch: boolean;
	composerStatusBarCommit: boolean;
	composerStatusBarAlwaysShowScheduledTasks: boolean;
}

export const COMPOSER_STATUS_BAR_DEFAULTS: ComposerStatusBarPreferences = {
	composerStatusBarProjectPath: true,
	composerStatusBarGitBranch: true,
	composerStatusBarCommit: true,
	composerStatusBarAlwaysShowScheduledTasks: false,
};

export interface ComposerStatusBarPresentation {
	projectPath: boolean;
	gitBranch: boolean;
	commit: boolean;
	discoverGit: boolean;
}

export function composerStatusBarNeedsGit(preferences: ComposerStatusBarPreferences): boolean {
	return preferences.composerStatusBarGitBranch || preferences.composerStatusBarCommit;
}

export function composerStatusBarPresentation(
	preferences: ComposerStatusBarPreferences,
	project: {
		projectPath: string | null;
		classification: GitRepositoryClassification;
		gitAvailable: boolean;
	},
): ComposerStatusBarPresentation {
	const hasPath = Boolean(project.projectPath);
	const eligible = hasPath && project.gitAvailable && composerStatusBarNeedsGit(preferences);
	const discoverGit = eligible && project.classification === 'unknown';
	const gitEnabled = eligible && project.classification === 'git';
	const projectPath = hasPath && preferences.composerStatusBarProjectPath;
	const gitBranch = gitEnabled && preferences.composerStatusBarGitBranch;
	const commit = gitEnabled && preferences.composerStatusBarCommit;
	return { projectPath, gitBranch, commit, discoverGit };
}
