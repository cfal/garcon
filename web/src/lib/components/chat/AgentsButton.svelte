<script lang="ts">
	import { tick } from 'svelte';
	import type { SubagentManagementEntry } from '$lib/chat/transcript/subagent-management';
	import { attachProcessingPulse } from '$lib/chat/sessions/processing-pulse';
	import {
		agentCounts,
		agentSections,
		canNavigate,
		sortDelegatedChats,
		statusTone,
		type AgentOption,
	} from './agent-picker';
	import CornerDownLeft from '@lucide/svelte/icons/corner-down-left';
	import Network from '@lucide/svelte/icons/network';
	import { getChatSessions } from '$lib/context';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as Popover from '$lib/components/ui/popover';
	import { Input } from '$lib/components/ui/input';
	import * as m from '$lib/paraglide/messages.js';
	import ChatSummary from './ChatSummary.svelte';

	let {
		counts: providedCounts,
		compact = false,
		folded = false,
		overflowAnchor,
		parentChatId,
		isMobile,
		onSelect,
		subagents,
		onJumpToTool,
	}: {
		counts?: ReturnType<typeof agentCounts>;
		compact?: boolean;
		folded?: boolean;
		overflowAnchor?: HTMLElement | null;
		parentChatId: string;
		isMobile: boolean;
		onSelect: (chatId: string) => void;
		subagents: readonly SubagentManagementEntry[];
		onJumpToTool: (anchorId: string) => void;
	} = $props();

	const sessions = getChatSessions();
	const uid = $props.id();
	const Root = $derived(isMobile ? Dialog.Root : Popover.Root);
	const Trigger = $derived(isMobile ? Dialog.Trigger : Popover.Trigger);
	let trigger = $state<HTMLButtonElement | null>(null);
	let input = $state<HTMLInputElement | null>(null);
	let owner = $state<{ id: string; mobile: boolean } | null>(null);
	const children = $derived(sessions.childrenByParent.get(parentChatId) ?? []);
	const { total, running } = $derived(providedCounts ?? agentCounts(children, subagents));
	const counts = $derived(m.chat_agents_counts({ active: running, total }));
	const open = $derived(total > 0 && owner?.id === parentChatId && owner.mobile === isMobile);
	let query = $state('');
	let selectedKey = $state<string | null>(null);
	let restoreFocus = false;
	const sortedChats = $derived(open ? sortDelegatedChats(children) : []);
	const sections = $derived(open ? agentSections(sortedChats, subagents, query) : []);
	const rows = $derived(sections.flatMap((section) => section.rows));
	const choices = $derived(rows.filter(canNavigate));
	const choiceIndex = $derived(choices.findIndex((row) => row.key === selectedKey));
	const active = $derived(choices[choiceIndex]);
	const activeId = $derived(active ? `${uid}-${active.key}` : undefined);
	const activeRowIndex = $derived(active ? rows.indexOf(active) : -1);

	$effect.pre(() => {
		if (choiceIndex < 0) selectedKey = choices[0]?.key ?? null;
	});
	$effect(() => {
		if (owner && !open) close();
	});
	$effect(() => {
		if (open && activeRowIndex >= 0 && activeId)
			document.getElementById(activeId)?.scrollIntoView?.({ block: 'nearest' });
	});

	export function openPicker() {
		if (total > 0) changeOpen(true);
	}

	export function close() {
		restoreFocus = false;
		owner = null;
	}

	function changeOpen(next: boolean) {
		restoreFocus = !next && open;
		owner = next ? { id: parentChatId, mobile: isMobile } : null;
		setQuery('');
	}

	function setQuery(value: string) {
		query = value;
		selectedKey = choices[0]?.key ?? null;
	}

	async function choose(row: AgentOption) {
		if (!open || !canNavigate(row)) return;
		const source = parentChatId;
		const mobile = isMobile;
		const origin = overflowAnchor ?? trigger;
		const search = input;
		const jumpToTool = onJumpToTool;
		const anchorId = 'subagent' in row ? row.subagent.anchorId : undefined;
		close();
		await tick();
		if (source !== parentChatId || mobile !== isMobile) return;
		if ('chat' in row) {
			if (sessions.byId[row.chat.id]?.parentChatId === source) onSelect(row.chat.id);
			return;
		}

		if (!anchorId) return;
		const stillAvailable = subagents.some(
			(entry) => entry.id === row.subagent.id && entry.anchorId === anchorId,
		);
		if (!stillAvailable) return;

		jumpToTool(anchorId);
		if (
			origin?.isConnected &&
			origin === (overflowAnchor ?? trigger) &&
			jumpToTool === onJumpToTool &&
			(document.activeElement === document.body || document.activeElement === search)
		) {
			origin.focus({ preventScroll: true });
		}
	}

	function keydown(event: KeyboardEvent) {
		if (
			event.isComposing ||
			event.keyCode === 229 ||
			event.altKey ||
			event.ctrlKey ||
			event.metaKey
		)
			return;
		if (event.key === 'Enter') {
			event.preventDefault();
			if (active) void choose(active);
		} else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
			event.preventDefault();
			if (!choices.length) return;
			const step = event.key === 'ArrowDown' ? 1 : -1;
			selectedKey = choices[(choiceIndex + step + choices.length) % choices.length].key;
		}
	}

	function focusSearch(event: Event) {
		event.preventDefault();
		input?.focus({ preventScroll: true });
	}

	function onCloseAutoFocus(event: Event) {
		if (!restoreFocus) event.preventDefault();
		else if (overflowAnchor) {
			event.preventDefault();
			overflowAnchor.focus({ preventScroll: true });
		}
	}
</script>

{#snippet picker()}
	<Input
		bind:ref={input}
		value={query}
		oninput={(event) => setQuery(event.currentTarget.value)}
		onkeydown={keydown}
		role="combobox"
		aria-label={m.chat_agents_search()}
		placeholder={m.chat_agents_search()}
		aria-expanded={open}
		aria-controls={uid}
		aria-autocomplete="list"
		autocomplete="off"
		aria-activedescendant={activeId}
		class="shrink-0"
	/>
	<div
		id={uid}
		role="listbox"
		aria-label={m.chat_subagent_management_label()}
		class="min-h-0 overflow-y-auto overscroll-contain"
	>
		{#each sections as section (section.id)}
			<div role="group" aria-label={section.label}>
				<h3 class="px-2 pt-2 pb-1 text-xs font-medium text-muted-foreground">{section.label}</h3>
				{#each section.rows as row (row.key)}
					<button
						type="button"
						role="option"
						id={`${uid}-${row.key}`}
						data-delegated-chat-id={'chat' in row ? row.chat.id : undefined}
						data-subagent-id={'subagent' in row ? row.subagent.id : undefined}
						aria-selected={active?.key === row.key}
						disabled={!canNavigate(row)}
						tabindex="-1"
						onclick={() => choose(row)}
						onpointerdown={(event) => event.preventDefault()}
						class="block w-full min-w-0 rounded-md px-2 py-2 text-left enabled:hover:bg-accent aria-selected:bg-accent disabled:cursor-default"
					>
						{#if 'chat' in row}
							<ChatSummary
								session={row.chat}
								variant="sidebar"
								chatItemLayout="single-line"
								showProjectPath={false}
							>
								{#snippet titleBadge()}
									{#if row.chat.isArchived}<span class="shrink-0 text-xs text-muted-foreground"
											>{m.sidebar_section_archived()}</span
										>{/if}
								{/snippet}
							</ChatSummary>
						{:else}
							{@const entry = row.subagent}
							{@const detail = [entry.statusLabel, entry.model, entry.path]
								.filter(Boolean)
								.join(' · ')}
							<div class="flex items-center gap-2">
								<span
									class={`size-2 shrink-0 rounded-full bg-current ${statusTone(entry.status)}`}
									aria-hidden="true"
								></span>
								<div class="min-w-0 flex-1">
									<div class="truncate text-sm font-medium" title={entry.name}>{entry.name}</div>
									<div class="truncate text-xs text-muted-foreground" title={detail}>{detail}</div>
								</div>
								{#if entry.anchorId}<CornerDownLeft
										class="size-3.5 shrink-0 text-muted-foreground"
										aria-hidden="true"
									/>{/if}
							</div>
						{/if}
					</button>
				{/each}
			</div>
		{/each}
	</div>
	{#if !rows.length}<p role="status" class="p-2 text-sm text-muted-foreground">
			{m.chat_agents_empty()}
		</p>{/if}
{/snippet}

{#if total > 0}
	<span class="sr-only" id={`${uid}-count`}>{counts}</span>
	<Root {open} onOpenChange={changeOpen}>
		<Trigger
			bind:ref={trigger}
			type="button"
			hidden={folded}
			data-composer-control="agents"
			data-agents-trigger
			data-agents-active={running > 0 ? '' : undefined}
			{@attach running > 0 ? attachProcessingPulse : undefined}
			aria-label={m.chat_subagent_management_label()}
			aria-describedby={`${uid}-count`}
			title={counts}
			class="inline-flex h-[32px] {compact || !running ? 'w-[32px]' : 'px-1.5'} shrink-0 items-center justify-center gap-1 rounded-md border border-border bg-background/70 text-xs leading-none tabular-nums transition-colors hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
		>
			<Network class="size-3.5" />{#if running > 0 && !compact}<span>{running}</span>{/if}
		</Trigger>
		{#if isMobile}
			<Dialog.Content
				class="safe-viewport-dialog top-[var(--app-viewport-center-y)] flex max-h-[calc(var(--app-height)-1rem)] flex-col gap-2 p-4"
				onOpenAutoFocus={focusSearch}
				{onCloseAutoFocus}
			>
				<Dialog.Title class="pe-8">{m.chat_subagent_management_label()}</Dialog.Title>
				{@render picker()}
			</Dialog.Content>
		{:else}
			<Popover.Content
				side="top"
				align="end"
				aria-label={m.chat_subagent_management_label()}
				customAnchor={overflowAnchor ?? undefined}
				getFocusReturnTarget={() => overflowAnchor ?? trigger}
				class="flex max-h-[min(24rem,var(--bits-popover-content-available-height))] w-80 max-w-[calc(100vw-1rem)] flex-col gap-2 p-2"
				onOpenAutoFocus={focusSearch}
				{onCloseAutoFocus}
			>
				{@render picker()}
			</Popover.Content>
		{/if}
	</Root>
{/if}
