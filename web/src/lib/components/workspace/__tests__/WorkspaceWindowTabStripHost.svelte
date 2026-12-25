<script lang="ts">
	import { untrack, type ComponentProps } from 'svelte';
	import {
		setBrowserTabs,
		setChatSessions,
		setFileSessions,
		setNotifications,
		setWorkspaceCoordinator,
	} from '$lib/context';
	import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
	import type { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte';
	import type { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte';
	import type { NotificationsStore } from '$lib/stores/notifications.svelte';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte';
	import WorkspaceWindowTabStrip from '../WorkspaceWindowTabStrip.svelte';

	let {
		workspace,
		notifications,
		strip,
	}: {
		workspace: Pick<WorkspaceCoordinator, 'layout' | 'closeSurface' | 'isSurfaceCloseBlocked'>;
		notifications: Pick<NotificationsStore, 'error'>;
		strip: ComponentProps<typeof WorkspaceWindowTabStrip>;
	} = $props();

	const get: FileSessionRegistry['get'] = () => null;
	const tab: BrowserTabRegistry['tab'] = () => null;
	const files = { get } satisfies Pick<FileSessionRegistry, 'get'>;
	const browser = {
		tab,
		executorLabel: (id) => 'Host ' + id,
	} satisfies Pick<BrowserTabRegistry, 'tab' | 'executorLabel'>;
	setFileSessions(files as FileSessionRegistry);
	setBrowserTabs(browser as BrowserTabRegistry);
	setChatSessions(createChatSessionsStore());
	setNotifications(untrack(() => notifications) as NotificationsStore);
	setWorkspaceCoordinator(untrack(() => workspace) as WorkspaceCoordinator);
</script>

<WorkspaceWindowTabStrip {...strip} />
