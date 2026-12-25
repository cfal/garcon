<script lang="ts">
	import NativeReadySignal from '$lib/components/layout/NativeReadySignal.svelte';
	import ReauthenticationOverlay from '$lib/components/auth/ReauthenticationOverlay.svelte';
	import { setFileImages } from '$lib/context/file-images-context.js';
	import {
		getAuth,
		getLocalSettings,
		setNavigation,
		setChatSessions,
		setAppShell,
		setConversationCommands,
		setWs,
		setConversationEvents,
		setChatProcessingReconciler,
		setFileSessions,
		setWorkflowWorkspace,
		setReadReceiptOutbox,
		setModelCatalog,
		setRemoteSettings,
		setNotifications,
		setSidebarSearch,
		setSidebarProjectCollapse,
		setMinuteClock,
		setGhCapability,
		setScheduledPrompts,
		setPreambles,
		setExecutors,
		setApiProviders,
		setChatPreambleSelectionInvalidationHub,
		setSnippets,
		setWorkspaceLayout,
		setWorkspaceContext,
		setProjectResolution,
		setTerminalRegistry,
		setBrowserTabs,
		setWorkspaceCoordinator,
		setWorkspaceWindowDnd,
		setWorkspaceHostGeometry,
		setTransientLayers,
		setSurfaceFrames,
		setWorkspaceShortcuts,
		setWorkbenchCommands,
		setGitQuickSummary,
		setGitBranchActions,
		setGitReviewDisplay,
		setGitViewLauncher,
		setSingletonSurfaces,
	} from '$lib/context';
	import AppShell from '$lib/components/layout/AppShell.svelte';
	import CommandMenu from '$lib/components/shared/CommandMenu.svelte';
	import KeyboardShortcuts from '$lib/components/shared/KeyboardShortcuts.svelte';
	import { setTicketChat } from '$lib/context/tickets-context.js';
	import { browserWorkspace } from '$lib/app/workspace-runtime.js';
	import { useWorkspaceRuntime, type WorkspacePresentation } from '$lib/app/workspace-runtime.svelte.js';

	let props: WorkspacePresentation = $props();
	const auth = getAuth();
	const runtime = useWorkspaceRuntime(auth, getLocalSettings(), () => props, browserWorkspace());
	const services = runtime.workspaceServices;

	setFileImages(runtime.fileImages);
	setConversationEvents(runtime.conversationEvents);
	setTicketChat(runtime.ticketChat);
	setRemoteSettings(runtime.remoteSettings);
	setScheduledPrompts(runtime.scheduledPrompts);
	setPreambles(runtime.preambles);
	setExecutors(runtime.executors);
	setChatPreambleSelectionInvalidationHub(runtime.chatPreambleSelectionInvalidationHub);
	setSnippets(runtime.snippets);
	setNavigation(runtime.navigation);
	setChatSessions(runtime.chatSessions);
	setAppShell(runtime.appShell);
	setConversationCommands(runtime.conversationCommands);
	setWorkspaceLayout(services.layout);
	setWorkspaceContext(services.context);
	setProjectResolution(services.projectResolution);
	setTerminalRegistry(services.terminals);
	setBrowserTabs(services.browserTabs);
	setWorkspaceCoordinator(services.coordinator);
	setWorkspaceWindowDnd(services.windowDnd);
	setWorkspaceHostGeometry(services.hostGeometry);
	setTransientLayers(services.transientLayers);
	setSurfaceFrames(services.surfaceFrames);
	setWorkspaceShortcuts(services.shortcuts);
	setWorkbenchCommands(services.commands);
	setGitQuickSummary(services.gitQuickSummary);
	setGitBranchActions(services.gitBranchActions);
	setGitReviewDisplay(services.gitReviewDisplay);
	setGitViewLauncher(services.gitViews);
	setSingletonSurfaces(services.singletonSurfaces);
	setWs(runtime.ws);
	setChatProcessingReconciler(runtime.chatProcessingReconciler);
	setFileSessions(services.files);
	setWorkflowWorkspace(services.workflows);
	setReadReceiptOutbox(runtime.readReceiptOutbox);
	setModelCatalog(runtime.modelCatalog);
	setGhCapability(runtime.ghCapability);
	setNotifications(runtime.notifications);
	setSidebarSearch(runtime.sidebarSearch);
	setSidebarProjectCollapse(runtime.sidebarProjectCollapse);
	setMinuteClock(runtime.minuteClock);
	setApiProviders(runtime.apiProviders);

	let commandMenu = $state<{ toggle: () => void } | null>(null);
</script>

{#if props.visible}
	<AppShell />
	<NativeReadySignal />

	<CommandMenu bind:this={commandMenu} />
	<KeyboardShortcuts
		authSuspended={!auth.isAuthenticated}
		onToggleCommandMenu={() => commandMenu?.toggle()}
	/>
	{#if !auth.isAuthenticated}<ReauthenticationOverlay />{/if}
{/if}
