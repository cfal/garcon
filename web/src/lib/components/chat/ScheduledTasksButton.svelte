<script lang="ts">
	import { TRAY_ACTION_BUTTON_CLASS } from '$lib/chat/composer/composer-status-bar';
	import { tick, untrack } from 'svelte';
	import CalendarClock from '@lucide/svelte/icons/calendar-clock';
	import Plus from '@lucide/svelte/icons/plus';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as Popover from '$lib/components/ui/popover';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { getAppShell, getChatSessions, getMinuteClock, getScheduledPrompts } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import { recurringCadenceLabel, scheduledInstantLabel, scheduledPromptTitle } from '$lib/scheduling/schedule-labels';

	let { chatId, totalCount, draft, isMobile, compact = false, enabledCount }: {
		compact?: boolean;
		enabledCount: number;
		chatId: string;
		totalCount: number;
		draft: boolean;
		isMobile: boolean;
	} = $props();

	const prompts = getScheduledPrompts();
	const clock = getMinuteClock();
	const sessions = getChatSessions();
	const appShell = getAppShell();
	const uid = $props.id();
	const Root = $derived(isMobile ? Dialog.Root : Popover.Root);
	const Trigger = $derived(isMobile ? Dialog.Trigger : Popover.Trigger);
	let trigger = $state<HTMLButtonElement | null>(null);
	let input = $state<HTMLInputElement | null>(null);
	let owner = $state<{ chatId: string; mobile: boolean } | null>(null);
	let query = $state('');
	let selectedId = $state<string | null>(null);
	let restoreFocus = false;
	let awaitingSearch = false;
	let generation = 0;
	const open = $derived(owner?.chatId === chatId && owner.mobile === isMobile);
	const tasks = $derived(open ? prompts.promptsByChatId.get(chatId) ?? [] : []);
	const waitingForTasks = $derived(!prompts.hasLoaded || (prompts.detailsStale && !tasks.length));
	$effect(() => {
		if (open && !draft) return untrack(() => prompts.watchDetails());
	});
	const counts = $derived(m.chat_scheduled_tasks_counts({
		enabled: enabledCount, paused: totalCount - enabledCount, total: totalCount,
	}));
	const rows = $derived(open ? tasks.map((task) => ({
		task, title: task.name ?? scheduledPromptTitle(task.prompt),
	})) : []);
	const needle = $derived(query.trim().toLowerCase());
	const matches = $derived(rows.filter(({ title }) => title.toLowerCase().includes(needle)));
	const selected = $derived(matches.find((row) => row.task.id === selectedId) ?? matches[0]);
	$effect.pre(() => {
		if (selected) selectedId = selected.task.id;
	});
	const activeId = $derived(selected ? uid + '-' + selected.task.id : undefined);

	$effect(() => {
		if (owner && !open) close();
	});
	$effect(() => {
		if (open && input && awaitingSearch) {
			awaitingSearch = false;
			input.focus({ preventScroll: true });
		}
	});
	$effect(() => {
		if (activeId) document.getElementById(activeId)?.scrollIntoView?.({ block: 'nearest' });
	});

	export function close() {
		generation++;
		restoreFocus = false;
		owner = null;
	}

	function changeOpen(next: boolean) {
		generation++;
		awaitingSearch = false;
		restoreFocus = !next && open;
		owner = next ? { chatId, mobile: isMobile } : null;
		query = '';
		selectedId = null;
	}

	function captureReturnFocus(origin: HTMLButtonElement, source: string) {
		const pickerFocus = document.activeElement;
		const panel = origin.closest<HTMLElement>('[data-conversation-panel]');
		return () => {
			const focused = document.activeElement;
			if (focused && focused !== document.body && focused !== pickerFocus) return;
			if (panel && panel.dataset.conversationPanelChatId !== source) return;
			const target = origin.isConnected && origin === trigger
				? origin
				: panel?.querySelector<HTMLElement>('[data-composer-status-bar] button:enabled:not([hidden])') ?? panel;
			target?.focus({ preventScroll: true });
		};
	}

	async function choose(taskId: string | null) {
		if (!open || draft || !prompts.hasLoaded || prompts.detailsStale || !trigger) return;
		const origin = trigger;
		const source = chatId;
		const mobile = isMobile;
		const returnFocus = captureReturnFocus(origin, source);
		close();
		const token = generation;
		await tick();
		if (generation !== token || source !== chatId || mobile !== isMobile) return;
		if (prompts.detailsStale || origin !== trigger || !origin.isConnected || !sessions.hasChat(source) || sessions.isDraft(source)) {
			returnFocus();
			return;
		}
		if (taskId === null) {
			appShell.openScheduledPromptEditor({ kind: 'create', initialExistingChatId: source }, returnFocus);
			return;
		}
		const task = prompts.promptsByChatId.get(source)?.find((item) => item.id === taskId);
		if (!task) {
			returnFocus();
			return;
		}
		const kind = prompts.isWorkflowPrompt(task.id) ? 'workflow-prompt' : 'edit';
		appShell.openScheduledPromptEditor({ kind, initialPrompt: task }, returnFocus);
	}

	function keydown(event: KeyboardEvent) {
		if (event.isComposing || event.keyCode === 229 || event.altKey || event.ctrlKey || event.metaKey) return;
		if (event.key === 'Enter') {
			event.preventDefault();
			if (selected) void choose(selected.task.id);
		} else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
			event.preventDefault();
			if (!selected) return;
			const delta = event.key === 'ArrowDown' ? 1 : -1;
			selectedId = matches[(matches.indexOf(selected) + delta + matches.length) % matches.length].task.id;
		}
	}

	function focusSearch(event: Event) {
		if (!input) {
			awaitingSearch = waitingForTasks && !draft;
			return;
		}
		event.preventDefault();
		input.focus({ preventScroll: true });
	}

	function onCloseAutoFocus(event: Event) {
		if (!restoreFocus) event.preventDefault();
	}
</script>

{#snippet picker()}
	{#if draft}
		<p role="status" class="p-2 text-sm text-muted-foreground">{m.chat_scheduled_tasks_draft()}</p>
	{:else}
		{#if prompts.error}
			<div role="alert" class="space-y-2 p-2 text-sm text-destructive">
				<p>{prompts.error}</p>
				<Button variant="secondary" onclick={() => void prompts.refreshInBackground()}>
					{m.scheduled_prompts_retry()}
				</Button>
			</div>
		{/if}
		{#if waitingForTasks}
			{#if !prompts.error}<p role="status" class="p-2 text-sm">{m.scheduled_prompts_loading()}</p>{/if}
		{:else if !tasks.length}
			<p role="status" class="p-2 text-sm text-muted-foreground">{m.chat_scheduled_tasks_none()}</p>
		{:else}
			<Input
				bind:ref={input}
				value={query}
				oninput={(event) => { query = event.currentTarget.value; selectedId = null; }}
				onkeydown={keydown}
				role="combobox"
				aria-label={m.chat_scheduled_tasks_search()}
				placeholder={m.chat_scheduled_tasks_search()}
				aria-expanded={open}
				aria-controls={uid}
				aria-autocomplete="list"
				autocomplete="off"
				aria-activedescendant={activeId}
				class="shrink-0"
			/>
			<div id={uid} role="listbox" aria-label={m.chat_scheduled_tasks()} class="min-h-0 overflow-y-auto overscroll-contain">
				{#each matches as { task, title } (task.id)}
					<svelte:boundary>
						{@const cadence = task.schedule.type === 'once' ? m.scheduled_prompts_once() : recurringCadenceLabel(task.schedule.intervalMinutes)}
						<button
							type="button"
							role="option"
							id={uid + '-' + task.id}
							disabled={prompts.detailsStale}
							aria-selected={selected?.task.id === task.id}
							tabindex="-1"
							onclick={() => choose(task.id)}
							onpointerdown={(event) => event.preventDefault()}
							class="block w-full rounded-md p-2 text-left hover:bg-accent aria-selected:bg-accent"
						>
							<span class="block truncate text-sm font-medium" {title}>{title}</span>
							<span class="block text-xs text-muted-foreground">
								{cadence} · {task.enabled ? scheduledInstantLabel(task.schedule.nextRunAt, clock.currentTime) : m.scheduled_prompts_paused()}
							</span>
							{#if prompts.isWorkflowPrompt(task.id)}
								<span class="block text-xs text-muted-foreground">{m.scheduled_prompts_workflow_restriction()}</span>
							{/if}
						</button>
						{#snippet failed()}<p class="text-sm text-destructive">{m.scheduled_prompts_row_error()}</p>{/snippet}
					</svelte:boundary>
				{/each}
			</div>
			{#if !matches.length}<p role="status" class="p-2 text-sm">{m.chat_scheduled_tasks_no_matches()}</p>{/if}
		{/if}
	{/if}
	<Button class="shrink-0" disabled={draft || !prompts.hasLoaded || prompts.detailsStale} onclick={() => choose(null)}>
		<Plus class="size-4" />{m.chat_scheduled_tasks_create()}
	</Button>
{/snippet}

<span class="sr-only" id={uid + '-count'}>{counts}</span>
<Root {open} onOpenChange={changeOpen}>
	<Trigger
		bind:ref={trigger}
		type="button"
		data-scheduled-tasks-trigger
		aria-label={m.chat_scheduled_tasks()}
		aria-describedby={uid + '-count'}
		title={counts}
		class="{TRAY_ACTION_BUTTON_CLASS} {compact || !enabledCount ? 'w-[32px]' : 'px-1.5'} shrink-0 gap-1 tabular-nums"
	>
		<CalendarClock class="size-3.5" />{#if enabledCount > 0 && !compact}<span>{enabledCount}</span>{/if}
	</Trigger>
	{#if isMobile}
		<Dialog.Content
			class="safe-viewport-dialog top-[var(--app-viewport-center-y)] flex max-h-[calc(var(--app-height)-1rem)] flex-col gap-2 p-4"
			onOpenAutoFocus={focusSearch}
			{onCloseAutoFocus}
		>
			<Dialog.Title class="pe-8">{m.chat_scheduled_tasks()}</Dialog.Title>
			{@render picker()}
		</Dialog.Content>
	{:else}
		<Popover.Content
			side="top"
			align="end"
			aria-label={m.chat_scheduled_tasks()}
			getFocusReturnTarget={() => trigger}
			class="flex max-h-[min(24rem,var(--bits-popover-content-available-height))] w-80 max-w-[calc(var(--app-width,100vw)-1rem)] flex-col gap-2 p-2"
			onOpenAutoFocus={focusSearch}
			{onCloseAutoFocus}
		>
			{@render picker()}
		</Popover.Content>
	{/if}
</Root>
