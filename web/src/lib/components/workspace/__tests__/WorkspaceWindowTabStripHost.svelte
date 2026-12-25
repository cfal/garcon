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
	import type { BrowserTabRef } from '$lib/browser/tabs/browser-tab-reference.js';
	import type { FileViewSession } from '$lib/files/sessions/file-view-session.svelte.js';
	import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
	import type { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
	import type { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
	import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
	import type { NotificationsStore } from '$lib/stores/notifications.svelte';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte';
	import WorkspaceWindowTabStrip from '../WorkspaceWindowTabStrip.svelte';

	interface FileLookup {
		get(sessionId: string): Pick<FileViewSession, 'fullPath'> | null;
	}

	interface BrowserLookup {
		tab(ref: BrowserTabRef): { url?: string } | null;
		executorLabel(executorId: string): string;
	}

	interface ChatLookup {
		readonly byId: Readonly<Record<string, Pick<ChatSessionRecord, 'projectPath'> | undefined>>;
	}

	type StripCoordinator = Pick<
		WorkspaceCoordinator,
		'layout' | 'closeSurface' | 'isSurfaceCloseBlocked'
	> &
		Partial<Pick<WorkspaceCoordinator, 'moveTabToWindow'>>;

	const get: FileLookup['get'] = () => null;
	const tab: BrowserLookup['tab'] = () => null;
	const files = { get } satisfies FileLookup;
	const browser = {
		tab,
		executorLabel: (id) => 'Host ' + id,
	} satisfies BrowserLookup;

	let {
		workspace,
		notifications,
		strip,
		fileSessions = files,
		browserTabs = browser,
		chatSessions = createChatSessionsStore(),
	}: {
		workspace: StripCoordinator;
		notifications: Pick<NotificationsStore, 'error'>;
		strip: ComponentProps<typeof WorkspaceWindowTabStrip>;
		fileSessions?: FileLookup;
		browserTabs?: BrowserLookup;
		chatSessions?: ChatLookup;
	} = $props();

	setFileSessions(untrack(() => fileSessions) as FileSessionRegistry);
	setBrowserTabs(untrack(() => browserTabs) as BrowserTabRegistry);
	setChatSessions(untrack(() => chatSessions) as ChatSessionsStore);
	setNotifications(untrack(() => notifications) as NotificationsStore);
	setWorkspaceCoordinator(untrack(() => workspace) as WorkspaceCoordinator);
</script>

<WorkspaceWindowTabStrip
	windowId={strip.windowId}
	tabs={strip.tabs}
	hiddenSurfaceIds={strip.hiddenSurfaceIds}
	labelFor={strip.labelFor}
	onSelect={strip.onSelect}
	onFocus={strip.onFocus}
	dnd={strip.dnd}
	isCurrent={strip.isCurrent}
	titlebarMetrics={strip.titlebarMetrics}
	isChatProcessing={strip.isChatProcessing}
	onVisibleChange={strip.onVisibleChange}
	readControlsWidth={strip.readControlsWidth}
	onMeasureChange={strip.onMeasureChange}
	surfaceMenuItems={strip.surfaceMenuItems}
/>
