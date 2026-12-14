<script lang="ts">
	import { tick } from 'svelte';
	import { compareChatOrderNewestFirst } from '$shared/chat-order-sort';
	import Network from '@lucide/svelte/icons/network';
	import { getChatSessions } from '$lib/context';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as Popover from '$lib/components/ui/popover';
	import { Input } from '$lib/components/ui/input';
	import * as m from '$lib/paraglide/messages.js';
	import ChatSummary from './ChatSummary.svelte';

	let {
		parentChatId,
		isMobile,
		onSelect,
	}: {
		parentChatId: string;
		isMobile: boolean;
		onSelect: (chatId: string) => void;
	} = $props();

	const sessions = getChatSessions();
	const uid = $props.id();
	const Root = $derived(isMobile ? Dialog.Root : Popover.Root);
	const Trigger = $derived(isMobile ? Dialog.Trigger : Popover.Trigger);
	let trigger = $state<HTMLButtonElement | null>(null);
	let input = $state<HTMLInputElement | null>(null);
	let owner = $state<{ id: string; mobile: boolean } | null>(null);
	const open = $derived(owner?.id === parentChatId && owner.mobile === isMobile);
	let query = $state('');
	let selected = $state<string | null>(null);
	let restoreFocus = false;
	const children = $derived(sessions.childrenByParent.get(parentChatId) ?? []);
	const byActivity = compareChatOrderNewestFirst('activity');
	const byCreation = compareChatOrderNewestFirst('created');
	const sorted = $derived(
		open
			? [...children].sort(
					(a, b) => byActivity(a, b) || byCreation(a, b) || b.id.localeCompare(a.id),
				)
			: [],
	);
	const matches = $derived.by(() => {
		const text = query.trim().toLowerCase();
		if (!text) return sorted;
		return sorted.filter((chat) =>
			(chat.title || m.sidebar_chats_new_chat()).toLowerCase().includes(text),
		);
	});
	const index = $derived(matches.findIndex((chat) => chat.id === selected));
	const active = $derived(matches[index]?.id);

	$effect.pre(() => {
		if (index < 0) selected = matches[0]?.id ?? null;
	});
	$effect(() => {
		if (owner && !open) close();
	});
	$effect(() => {
		if (open && index >= 0 && active)
			document.getElementById(`${uid}-${active}`)?.scrollIntoView?.({ block: 'nearest' });
	});

	export function close() {
		restoreFocus = false;
		owner = null;
	}

	function changeOpen(next: boolean) {
		restoreFocus = !next && open;
		query = '';
		owner = next ? { id: parentChatId, mobile: isMobile } : null;
		selected = matches[0]?.id ?? null;
	}

	async function choose(id: string) {
		if (!open || sessions.byId[id]?.parentChatId !== parentChatId) return;
		const source = parentChatId;
		const mobile = isMobile;
		close();
		await tick();
		if (
			source === parentChatId &&
			mobile === isMobile &&
			sessions.byId[id]?.parentChatId === source
		)
			onSelect(id);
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
			if (!matches.length) return;
			const step = event.key === 'ArrowDown' ? 1 : -1;
			selected = matches[(index + step + matches.length) % matches.length].id;
		}
	}

	function focusSearch(event: Event) {
		event.preventDefault();
		input?.focus({ preventScroll: true });
	}
	function onCloseAutoFocus(event: Event) {
		if (!restoreFocus) event.preventDefault();
	}
</script>

{#snippet picker()}
	<Input
		bind:ref={input}
		value={query}
		oninput={(event) => {
			query = event.currentTarget.value;
			selected = matches[0]?.id ?? null;
		}}
		onkeydown={keydown}
		role="combobox"
		aria-label={m.delegated_chats_search()}
		placeholder={m.delegated_chats_search()}
		aria-expanded={open}
		aria-controls={uid}
		aria-autocomplete="list"
		autocomplete="off"
		aria-activedescendant={active ? `${uid}-${active}` : undefined}
		class="shrink-0"
	/>
	<div
		id={uid}
		role="listbox"
		aria-label={m.delegated_chats()}
		class="min-h-0 overflow-y-auto overscroll-contain"
	>
		{#each matches as chat (chat.id)}
			<button
				type="button"
				role="option"
				id={`${uid}-${chat.id}`}
				data-delegated-chat-id={chat.id}
				aria-selected={active === chat.id}
				tabindex="-1"
				onclick={() => choose(chat.id)}
				onpointerdown={(event) => event.preventDefault()}
				class="block w-full min-w-0 rounded-md px-2 py-2 text-left hover:bg-accent aria-selected:bg-accent"
			>
				<ChatSummary
					session={chat}
					variant="sidebar"
					chatItemLayout="single-line"
					showProjectPath={false}
				>
					{#snippet titleBadge()}
						{#if chat.isArchived}<span class="shrink-0 text-xs text-muted-foreground"
								>{m.sidebar_section_archived()}</span
							>{/if}
					{/snippet}
				</ChatSummary>
			</button>
		{/each}
	</div>
	{#if !matches.length}<p role="status" class="p-2 text-sm text-muted-foreground">
			{children.length ? m.chat_parent_no_matches() : m.delegated_chats_empty()}
		</p>{/if}
{/snippet}

<Root {open} onOpenChange={changeOpen}>
	<Trigger
		bind:ref={trigger}
		type="button"
		data-delegated-chats-trigger
		aria-label={m.delegated_chats()}
		aria-describedby={`${uid}-count`}
		title={m.delegated_chats()}
		class="inline-flex shrink-0 items-center gap-1 rounded-md px-1.5 py-1 text-xs tabular-nums hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring"
	>
		<Network class="size-3.5" /><span id={`${uid}-count`}>{children.length}</span>
	</Trigger>
	{#if isMobile}
		<Dialog.Content
			class="safe-viewport-dialog top-[var(--app-viewport-center-y)] flex max-h-[calc(var(--app-height)-1rem)] flex-col gap-2 p-4"
			onOpenAutoFocus={focusSearch}
			{onCloseAutoFocus}
		>
			<Dialog.Title class="pe-8">{m.delegated_chats()}</Dialog.Title>
			{@render picker()}
		</Dialog.Content>
	{:else}
		<Popover.Content
			side="top"
			align="start"
			aria-label={m.delegated_chats()}
			getFocusReturnTarget={() => trigger}
			class="flex max-h-[min(24rem,var(--bits-popover-content-available-height))] w-80 max-w-[calc(100vw-1rem)] flex-col gap-2 p-2"
			onOpenAutoFocus={focusSearch}
			{onCloseAutoFocus}
		>
			{@render picker()}
		</Popover.Content>
	{/if}
</Root>
