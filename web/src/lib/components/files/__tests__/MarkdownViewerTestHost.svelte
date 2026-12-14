<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import {
		setFileSessions,
		setLocalSettings,
		setNotifications,
		setWorkspaceLayout,
	} from '$lib/context';
	import type { FileViewSession } from '$lib/files/sessions/file-view-session.svelte.js';
	import {
		FileSessionRegistry,
		type FileOpenRequest,
	} from '$lib/files/sessions/file-session-registry.svelte.js';
	import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import {
		createNotificationsStore,
		type NotificationsStore,
	} from '$lib/stores/notifications.svelte.js';
	import type { PresentationHostId, WorkspaceLayoutReader } from '$lib/workspace/surface-types.js';
	import { createWorkspaceLayoutStore } from '$lib/workspace/workspace-layout.svelte.js';
	import MarkdownViewer from '../MarkdownViewer.svelte';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import type { ExecutorSnapshot } from '$shared/executors';

	let {
		session,
		executors,
		executorUpdate,
		presentation = 'window-main',
		onOpen,
		notifications = createNotificationsStore(),
		workspaceLayout = createWorkspaceLayoutStore(),
	}: {
		session: FileViewSession;
		executors?: readonly ExecutorSnapshot[];
		executorUpdate?: readonly ExecutorSnapshot[];
		presentation?: PresentationHostId;
		onOpen: (
			request: FileOpenRequest,
		) => void | FileViewSession | null | Promise<FileViewSession | null>;
		notifications?: NotificationsStore;
		workspaceLayout?: WorkspaceLayoutReader;
	} = $props();

	const executorStore = setExecutorsTestContext(untrack(() => executors));
	const localSettings = createLocalSettingsStore();
	localSettings.markdownViewerFontSize = '14';
	const fileSessions = new FileSessionRegistry({
		getIsMobile: () => presentation === 'mobile',
		getDefaultPlacement: () => ({ type: 'dialog' }),
		getEditorSettings: () => ({
			wordWrap: false,
			showLineNumbers: true,
			fontSize: 12,
		}),
		getPlacement: () => ({
			async placeFileSession(_sessionId, _target, publication) {
				publication.publish();
				return 'placed';
			},
			async focusFileSession() {},
		}),
		resolveFileIdentity: async ({ relativePath }) => ({
			success: true,
			identity: {
				type: 'file' as const,
				executorId: 'local',
				canonicalFileRootPath: session.canonicalFileRootPath,
				normalizedRelativePath: relativePath,
			},
		}),
	});
	fileSessions.open = async (request) => {
		return (await onOpen(request)) ?? null;
	};

	setFileSessions(fileSessions);
	setLocalSettings(localSettings);
	setNotifications(untrack(() => notifications));
	setWorkspaceLayout(untrack(() => workspaceLayout));
	onDestroy(() => localSettings.destroy());
</script>

<MarkdownViewer {session} {presentation} />
{#if executorUpdate}
	<button type="button" onclick={() => executorStore.applySnapshot(executorUpdate!)}>
		Update executors
	</button>
{/if}
