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
	import type { BrowserTabRef } from '$lib/browser/tabs/browser-tab-reference.js';
	import type { FileViewSession } from '$lib/files/sessions/file-view-session.svelte.js';
	import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
	import type { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
	import type { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
	import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
	import type { NotificationsStore } from '$lib/stores/notifications.svelte';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte';
	import { DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS } from '../workspace-window-chrome.js';
	import type { WorkspaceWindowTabStripProps } from '../workspace-window-tab-strip-state.svelte.js';
	import WorkspaceWindowTabStrip from '../WorkspaceWindowTabStrip.svelte';

	type OptionalProps = 'isChatProcessing' | 'titlebarMetrics';
	type TabStripTestProps = Omit<WorkspaceWindowTabStripProps, OptionalProps> &
		Partial<Pick<WorkspaceWindowTabStripProps, OptionalProps>>;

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
		strip: TabStripTestProps;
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
	isChatProcessing={() => false}
	titlebarMetrics={DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS}
	{...strip}
/>
