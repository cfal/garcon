<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import type { WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context.js';
	import type { ExecutorSnapshot } from '$shared/executors';
	import GitRefreshToolbar from '../GitRefreshToolbar.svelte';
	import type { GitTargetSessionController } from '$lib/git/targets/git-target-session.svelte.js';
	import {
		setGitReviewDisplay,
		setLocalSettings,
		setNotifications,
		setRemoteSettings,
		setTransientLayers,
	} from '$lib/context';
	import { GitReviewDisplaySettingsStore } from '$lib/git/review/git-review-display-settings.svelte.js';
	import { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import { createRemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
	import { NotificationsStore } from '$lib/stores/notifications.svelte.js';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';

	let {
		target,
		presentation,
		refreshing = false,
		onRefresh = () => {},
		onClose = () => {},
		closeDisabled = false,
		executors,
		reviewDisplay = new GitReviewDisplaySettingsStore(),
	}: {
		target: GitTargetSessionController;
		presentation: WorkspaceWindowId | 'mobile';
		refreshing?: boolean;
		onRefresh?: () => void;
		onClose?: () => void;
		closeDisabled?: boolean;
		executors?: readonly ExecutorSnapshot[];
		reviewDisplay?: GitReviewDisplaySettingsStore;
	} = $props();

	setExecutorsTestContext(untrack(() => executors));
	setNotifications(new NotificationsStore());
	setRemoteSettings(createRemoteSettingsStore());
	setTransientLayers(new TransientLayerRegistry(new WorkspaceInteractionGate()));
	setGitReviewDisplay(untrack(() => reviewDisplay));
	const localSettings = new LocalSettingsStore();
	setLocalSettings(localSettings);
	onDestroy(() => localSettings.destroy());
</script>

<GitRefreshToolbar {target} {presentation} {refreshing} {onRefresh} {onClose} {closeDisabled} />
