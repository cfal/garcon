<script lang="ts">
	import type { Component } from 'svelte';
	import { shouldChooseServiceHost } from '$lib/executors/executor-service-hosts.js';
	import type { HTMLButtonAttributes } from 'svelte/elements';
	import {
		DropdownMenu,
		DropdownMenuTrigger,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuSub,
		DropdownMenuSubTrigger,
		DropdownMenuSubContent,
	} from '$lib/components/ui/dropdown-menu';
	import type {
		ExecutorHostChoices,
		ExecutorHostCreateLabels,
	} from '$lib/executors/executor-service-hosts.js';

	let {
		choices,
		labels,
		actionId,
		hostIcon: HostIcon,
		oncreate,
		mode = 'inline',
		menuChoosesHost = false,
		busy = false,
		defaultExecutorId = 'local',
		showLabel = false,
		icon: Icon = HostIcon,
		controlClass = '',
		controlStyle,
		windowId,
	}: {
		choices: ExecutorHostChoices;
		labels: ExecutorHostCreateLabels;
		actionId: string;
		hostIcon: Component<{ class?: string }>;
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
	let open = $state(false);
	const chooseHost = $derived(
		mode === 'menu' ? menuChoosesHost : open || shouldChooseServiceHost(choices, defaultExecutorId),
	);
	const disabled = $derived(busy || (!chooseHost && !choices.canCreate(defaultExecutorId)));
	const label = $derived(
		busy
			? labels.creating
			: !chooseHost && choices.hosts.find((host) => host.id === defaultExecutorId)?.full
				? labels.limitReached
				: labels.create,
	);
	const buttonClass = $derived(
		controlClass ||
			`inline-flex h-8 shrink-0 items-center justify-center gap-2 rounded-md text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 aria-disabled:opacity-50 ${showLabel ? 'px-3' : 'w-8'}`,
	);

	function create(executorId?: string): void {
		if (busy || !choices.canCreate(executorId ?? defaultExecutorId)) return;
		open = false;
		oncreate(executorId);
	}
</script>

{#snippet hostItems()}
	{#each choices.hosts as host (host.id)}
		<DropdownMenuItem
			disabled={busy || !host.available || host.full}
			onSelect={() => create(host.id)}
		>
			<HostIcon class="h-4 w-4" />
			<span class="min-w-0 flex-1 truncate">{host.label}</span>
			{#if !host.available || host.full}<span class="text-xs text-muted-foreground"
					>{host.full ? labels.limitReached : labels.unavailable}</span
				>{/if}
		</DropdownMenuItem>
	{/each}
{/snippet}

{#if mode === 'menu'}
	{#if chooseHost}
		<DropdownMenuSub bind:open>
			<DropdownMenuSubTrigger disabled={busy} data-workspace-window-add-action={actionId}>
				<HostIcon />{label}
			</DropdownMenuSubTrigger>
			<DropdownMenuSubContent class="w-64">{@render hostItems()}</DropdownMenuSubContent>
		</DropdownMenuSub>
	{:else}
		<DropdownMenuItem
			{disabled}
			aria-busy={busy || undefined}
			onSelect={() => create()}
			data-workspace-window-add-action={actionId}
		>
			<HostIcon />{label}
		</DropdownMenuItem>
	{/if}
{:else}
	<DropdownMenu bind:open>
		<DropdownMenuTrigger
			class={buttonClass}
			style={controlStyle}
			aria-disabled={disabled || undefined}
			aria-busy={busy || undefined}
			aria-label={label}
			title={label}
			data-workspace-window-add-inline={windowId ? actionId : undefined}
			data-workspace-window-add-action={windowId ? actionId : undefined}
		>
			{#snippet child({ props })}
				{@const buttonProps = props as HTMLButtonAttributes}
				<button
					{...props}
					aria-haspopup={chooseHost ? 'menu' : undefined}
					aria-expanded={chooseHost ? open : undefined}
					onpointerdown={chooseHost && !busy ? buttonProps.onpointerdown : undefined}
					onpointerup={chooseHost && !busy ? buttonProps.onpointerup : undefined}
					onkeydown={chooseHost && !busy ? buttonProps.onkeydown : undefined}
					onclick={(event) => {
						if (busy) return;
						if (chooseHost) buttonProps.onclick?.(event);
						else create();
					}}
				>
					<Icon class="h-4 w-4" />{#if showLabel}{label}{/if}
				</button>
			{/snippet}
		</DropdownMenuTrigger>
		<DropdownMenuContent align="end" class="w-64">{@render hostItems()}</DropdownMenuContent>
	</DropdownMenu>
{/if}
