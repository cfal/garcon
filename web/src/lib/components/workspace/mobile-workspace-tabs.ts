import MessageSquare from '@lucide/svelte/icons/message-square';
import FolderOpen from '@lucide/svelte/icons/folder-open';
import Terminal from '@lucide/svelte/icons/terminal';
import GitBranch from '@lucide/svelte/icons/git-branch';
import Workflow from '@lucide/svelte/icons/workflow';
import * as m from '$lib/paraglide/messages.js';
import type { MobileNavigationExtra } from '$lib/layout/mobile-navigation.js';
export type MobileWorkspaceTabId = 'chat' | 'files' | 'terminal' | 'git' | 'workflows';

export type MobileWorkspaceTabDefinition = {
	id: MobileWorkspaceTabId;
	label: () => string;
	icon: typeof MessageSquare;
	extra?: MobileNavigationExtra;
};

export const MOBILE_NAVIGATION_EXTRA_LABELS: Record<MobileNavigationExtra, () => string> = {
	terminal: m.sidebar_navigation_terminal,
	workflows: m.workflow_sidebar_title,
	browser: m.workspace_surface_browser,
};

export const MOBILE_WORKSPACE_TABS: MobileWorkspaceTabDefinition[] = [
	{ id: 'chat', label: m.sidebar_navigation_chat, icon: MessageSquare },
	{ id: 'git', label: m.sidebar_navigation_git, icon: GitBranch },
	{ id: 'files', label: m.sidebar_navigation_files, icon: FolderOpen },
	{
		id: 'terminal',
		label: MOBILE_NAVIGATION_EXTRA_LABELS.terminal,
		icon: Terminal,
		extra: 'terminal',
	},
	{
		id: 'workflows',
		label: MOBILE_NAVIGATION_EXTRA_LABELS.workflows,
		icon: Workflow,
		extra: 'workflows',
	},
];

export function visibleMobileWorkspaceTabs(
	extras: readonly MobileNavigationExtra[],
): MobileWorkspaceTabDefinition[] {
	return MOBILE_WORKSPACE_TABS.filter((tab) => !tab.extra || extras.includes(tab.extra));
}
