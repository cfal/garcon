<script lang="ts">
	import { untrack } from 'svelte';
	import {
		setBrowserTabs,
		setChatSessions,
		setFileSessions,
		setNotifications,
		setWorkspaceCoordinator,
	} from '$lib/context';
	import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
	import type { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
	import type { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
	import type { NotificationsStore } from '$lib/stores/notifications.svelte';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte';
	import { DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS } from '../workspace-window-chrome.js';
	import type { WorkspaceWindowTabStripProps } from '../workspace-window-tab-strip-state.svelte.js';
	import WorkspaceWindowTabStrip from '../WorkspaceWindowTabStrip.svelte';

	type OptionalProps = 'isChatProcessing' | 'titlebarMetrics';

	let {
		workspace,
		notifications,
		strip,
		pageUrl,
	}: {
		workspace: Pick<WorkspaceCoordinator, 'layout' | 'closeSurface' | 'isSurfaceCloseBlocked'>;
		notifications: Pick<NotificationsStore, 'error'>;
		strip: Omit<WorkspaceWindowTabStripProps, OptionalProps> &
			Partial<Pick<WorkspaceWindowTabStripProps, OptionalProps>>;
		pageUrl?: string;
	} = $props();

	const files = { get: () => null } satisfies Pick<FileSessionRegistry, 'get'>;
	const browser = {
		tab: () => (pageUrl ? { url: pageUrl } : null),
		executorLabel: (id: string) => `Host ${id}`,
	};

	setFileSessions(files as unknown as FileSessionRegistry);
	setBrowserTabs(browser as unknown as BrowserTabRegistry);
	setChatSessions(createChatSessionsStore());
	setNotifications(untrack(() => notifications) as NotificationsStore);
	setWorkspaceCoordinator(untrack(() => workspace) as WorkspaceCoordinator);
</script>

<WorkspaceWindowTabStrip
	isChatProcessing={() => false}
	titlebarMetrics={DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS}
	{...strip}
/>
