<script lang="ts">
	import type { Component } from 'svelte';
	import SquareTerminal from '@lucide/svelte/icons/square-terminal';
	import ExecutorHostCreateAction from '$lib/components/executors/ExecutorHostCreateAction.svelte';
	import type { TerminalRegistry } from '$lib/terminal/sessions/terminal-registry.svelte.js';
	import * as m from '$lib/paraglide/messages.js';

	let {
		terminals,
		oncreate,
		mode = 'inline',
		menuChoosesHost = false,
		busy = false,
		defaultExecutorId = 'local',
		showLabel = false,
		icon = SquareTerminal,
		controlClass = '',
		controlStyle,
		windowId,
	}: {
		terminals: Pick<TerminalRegistry, 'hosts' | 'hasRemoteHosts' | 'canCreate'>;
		oncreate: (executorId?: string) => void;
		mode?: 'inline' | 'menu';
		menuChoosesHost?: boolean;
		busy?: boolean;
		defaultExecutorId?: string;
		showLabel?: boolean;
		icon?: Component<{ class?: string }>;
		controlClass?: string;
		controlStyle?: string;
		windowId?: string;
	} = $props();
	const labels = $derived({
		create: m.workspace_new_terminal(),
		creating: m.terminal_creating(),
		limitReached: m.terminal_limit_reached(),
		unavailable: m.terminal_unavailable(),
	});
</script>

<ExecutorHostCreateAction
	choices={terminals}
	{labels}
	actionId="new-terminal"
	hostIcon={SquareTerminal}
	{oncreate}
	{mode}
	{menuChoosesHost}
	{busy}
	{defaultExecutorId}
	{showLabel}
	{icon}
	{controlClass}
	{controlStyle}
	{windowId}
/>
