<script lang="ts">
	import { onMount, tick, untrack } from 'svelte';
	import { gotoChat } from '$lib/chat/actions/chat-navigation.js';
	import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
	import ScheduledPromptRemoveDialog from '$lib/components/settings/ScheduledPromptRemoveDialog.svelte';
	import ConfirmDialog from '$lib/components/shared/ConfirmDialog.svelte';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import {
		getAppShell,
		getChatSessions,
		getExecutors,
		getMinuteClock,
		getModelCatalog,
		getScheduledPrompts,
	} from '$lib/context';
	import { formatCompactTimeUntil, localCalendarDayOffset } from '$lib/scheduling/local-schedule';
	import { scheduledInstantLabel } from '$lib/scheduling/schedule-labels';
	import type { ScheduledPromptEditorRequest } from '$lib/scheduling/scheduled-prompt-editor';
	import {
		canOpenScheduledPromptInNewChat,
		scheduledPromptStartup,
	} from '$lib/scheduling/scheduled-prompt-new-chat';
	import { ScheduledPromptNewChatController } from '$lib/scheduling/scheduled-prompt-new-chat-controller.svelte';
	import type { ScheduledPrompt } from '$shared/scheduled-prompts';
	import ClipboardClock from '@lucide/svelte/icons/clipboard-clock';
	import Loader2 from '@lucide/svelte/icons/loader-2';
	import Plus from '@lucide/svelte/icons/plus';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import ScrollText from '@lucide/svelte/icons/scroll-text';
	import LibraryDialogContent from '../shared/LibraryDialogContent.svelte';
	import LibraryFilter from '../shared/LibraryFilter.svelte';
	import LibraryHeader from '../shared/LibraryHeader.svelte';
	import LibraryTable from '../shared/LibraryTable.svelte';
	import SortHeader from '../shared/SortHeader.svelte';
	import { createScheduleSort } from './schedule-sort';
	import * as m from '$lib/paraglide/messages.js';
	import ScheduledPromptEditorScreen from './ScheduledPromptEditorScreen.svelte';
	import ScheduledPromptLockedScreen from './ScheduledPromptLockedScreen.svelte';
	import ScheduledPromptRow from './ScheduledPromptRow.svelte';
	import ScheduledRunsScreen from './ScheduledRunsScreen.svelte';
	import {
		matchesScheduledPrompt,
		scheduledPromptViews,
		type ScheduledPromptFilter,
	} from './scheduled-prompt-view';

	interface Screen {
		kind: 'list' | 'runs' | 'edit' | 'locked';
		prompt?: ScheduledPrompt;
		chatId?: string | null;
	}

	let {
		request = null,
		onClose,
	}: { request?: ScheduledPromptEditorRequest | null; onClose: () => void } = $props();

	const appShell = getAppShell();
	const prompts = getScheduledPrompts();
	const sessions = getChatSessions();
	const executors = getExecutors();
	const modelCatalog = getModelCatalog();
	const minuteClock = getMinuteClock();
	const currentTime = $derived(minuteClock.currentTime);

	let first = $state.raw(untrack(() => initialScreen(request)));
	let screen = $state.raw(untrack(() => first));

	let query = $state('');
	let filter = $state<ScheduledPromptFilter>('all');
	let error = $state<string | null>(null);
	let working = $state(false);
	let toggling = $state<string | null>(null);
	let locked = $state<ReturnType<typeof ScheduledPromptLockedScreen>>();
	let removing = $state.raw<ScheduledPrompt | null>(null);
	let pendingLeave = $state.raw<{ leave: () => void; cancel?: () => void } | null>(null);
	let editor = $state<ReturnType<typeof ScheduledPromptEditorScreen>>();

	function initialScreen(request: ScheduledPromptEditorRequest | null): Screen {
		if (!request) return { kind: 'list' };
		if (request.kind === 'create') return { kind: 'edit', chatId: request.initialExistingChatId };
		if (request.kind === 'workflow-prompt')
			return { kind: 'locked', prompt: request.initialPrompt };
		return screenFor(request.initialPrompt);
	}
	function screenFor(prompt: ScheduledPrompt): Screen {
		const locked =
			prompts.isWorkflowPrompt(prompt.id) || prompt.target.type === 'published-workflow';
		return { kind: locked ? 'locked' : 'edit', prompt };
	}
	function show(next: Screen): void {
		error = null;
		screen = next;
	}
	onMount(() => prompts.watchDetails());

	const views = $derived(
		scheduledPromptViews(prompts.prompts, prompts.runLog, sessions.byId, executors, (id) =>
			prompts.isWorkflowPrompt(id),
		),
	);
	const unverified = $derived(!prompts.hasLoaded || prompts.detailsStale);
	const lockedView = $derived(
		views.find(({ prompt }) => prompt.id === screen.prompt?.id) ??
			(unverified && screen.prompt
				? scheduledPromptViews([screen.prompt], [], sessions.byId, executors, () => true)[0]
				: undefined),
	);
	const visible = $derived(views.filter((view) => matchesScheduledPrompt(view, query, filter)));
	const filtered = $derived(Boolean(query.trim()) || filter !== 'all');
	const sSort = createScheduleSort();
	let titleWidths = $state<Record<string, number>>({});
	const appliedSort = $derived($sSort && (titleWidths[$sSort.key] ?? 0) > 0 ? $sSort : null);
	const sortedViews = $derived(sSort.sort(visible, appliedSort));
	const next = $derived(
		views
			.filter(({ prompt }) => prompt.enabled)
			.toSorted((a, b) => a.prompt.schedule.nextRunAt.localeCompare(b.prompt.schedule.nextRunAt))
			.at(0),
	);
	const nextWhen = $derived.by(() => {
		if (!next) return '';
		const at = next.prompt.schedule.nextRunAt;
		const duration = formatCompactTimeUntil(at, currentTime);
		return duration && localCalendarDayOffset(at, currentTime) === 0
			? m.scheduled_prompts_runs_in({ duration })
			: scheduledInstantLabel(at, currentTime);
	});
	const focusPromptId = $derived(appShell.scheduledPromptFocusId);
	const missingFocus = $derived(
		focusPromptId && prompts.hasLoaded && !views.some(({ prompt }) => prompt.id === focusPromptId),
	);

	function executionPolicy(chat: ChatSessionRecord | undefined) {
		return (
			chat && modelCatalog.forExecutor(chat.executorId).getAgent(chat.agentId)?.executionPolicy
		);
	}
	const sourceChat = ({ target }: ScheduledPrompt) =>
		target.type === 'existing-chat' ? sessions.byId[target.chatId] : undefined;
	const newChat = new ScheduledPromptNewChatController({
		get newChatRequestId() {
			return appShell.newChatDialogRequestId;
		},
		startupFor(prompt) {
			const chat = sourceChat(prompt);
			return scheduledPromptStartup(prompt, chat, executionPolicy(chat));
		},
		open: (seed) => {
			onClose();
			appShell.openNewChatDialog(seed);
		},
	});
	const listError = $derived(error ?? newChat.error ?? prompts.error);
	const disabled = $derived(unverified || working || newChat.isOpening);
	$effect(() => {
		void appShell.newChatDialogRequestId;
		return () => newChat.cancel();
	});
	$effect(() => {
		const ids = new Set(
			views.flatMap(({ chat }) =>
				chat && executors.isReady(chat.executorId) ? [chat.executorId] : [],
			),
		);
		untrack(() => {
			for (const id of ids)
				void modelCatalog
					.forExecutor(id)
					.refreshIfStale()
					.catch(() => {});
		});
	});

	onMount(() => {
		appShell.scheduledPromptExit = (action, cancel) =>
			requestLeave(() => {
				action();
				query = '';
				filter = 'all';
				first = initialScreen(appShell.scheduledPromptEditor);
				show(first);
			}, cancel);
		return () => {
			appShell.scheduledPromptExit = null;
		};
	});
	function requestLeave(leave: () => void, cancel?: () => void): void {
		if (
			pendingLeave ||
			removing ||
			appShell.showPreambles ||
			editor?.writing() ||
			locked?.writing()
		)
			return cancel?.();
		if (screen.kind !== 'edit') return leave();

		if (editor?.hasChanges()) pendingLeave = { leave, cancel };
		else leave();
	}
	const openChat = (chatId: string) =>
		requestLeave(() => {
			onClose();
			void gotoChat(chatId);
		});
	function backToList(): void {
		const id = editor?.promptId() ?? screen.prompt?.id;
		const fallback = screen.kind === 'runs' ? 'scheduled-run-log' : 'new-scheduled-prompt';
		screen = { kind: 'list' };
		void tick().then(() => {
			const row = id && document.getElementById('scheduled-prompt-' + id);
			(row || document.getElementById(fallback))?.focus();
		});
	}
	async function change(run: () => Promise<unknown>, failure: () => string): Promise<void> {
		if (working) return;
		working = true;
		error = null;
		try {
			await run();
		} catch (cause) {
			error = cause instanceof Error ? cause.message : failure();
		} finally {
			working = false;
		}
	}
	function toggle(prompt: ScheduledPrompt): Promise<void> | undefined {
		if (prompts.isWorkflowPrompt(prompt.id)) show(screenFor(prompt));
		else {
			toggling = prompt.id;
			return change(
				() => prompts.setEnabled(prompt.id, !prompt.enabled),
				m.scheduled_prompts_toggle_error,
			).finally(() => {
				toggling = null;
			});
		}
	}
	const NEW =
		'flex items-center gap-1 rounded-md bg-primary px-3 py-1.5 text-sm font-medium text-primary-foreground disabled:opacity-50';
</script>

<Dialog.Root open requestClose={() => requestLeave(onClose)}>
	<LibraryDialogContent focusContent={screen.kind === 'list'}>
		<Dialog.Description class="sr-only">{m.scheduled_prompts_description()}</Dialog.Description>
		{#if screen.kind === 'runs'}
			<ScheduledRunsScreen prompt={screen.prompt} onBack={backToList} onOpenChat={openChat} />
		{:else}
			{#if screen.kind !== 'list' && unverified}
				<div class="border-b p-3 text-sm">
					{#if prompts.error}<span role="alert">{prompts.error}</span>
						<button class="underline" onclick={() => void prompts.refreshInBackground()}
							>{m.scheduled_prompts_retry()}</button
						>
					{:else}<span role="status">{m.scheduled_prompts_loading()}</span>{/if}
				</div>
			{/if}
			{#if screen.kind === 'edit'}
				{#key screen}<ScheduledPromptEditorScreen
						bind:this={editor}
						prompt={screen.prompt ?? null}
						initialExistingChatId={screen.chatId ?? null}
						{currentTime}
						onBack={() => requestLeave(backToList)}
						onRemove={(prompt) => (removing = prompt)}
						onOpenChat={openChat}
					/>
				{/key}{:else if screen.kind === 'locked' && lockedView}
				{#key screen}<ScheduledPromptLockedScreen
						bind:this={locked}
						initial={screen.prompt!}
						view={lockedView}
						{currentTime}
						onBack={() => requestLeave(backToList)}
						onRemove={(prompt) => (removing = prompt)}
						onOpenChat={openChat}
					/>
				{/key}{:else if screen.kind === 'locked'}
				<LibraryHeader backLabel={m.scheduled_prompts_back()} onBack={backToList}>
					<Dialog.Title class="min-w-0 truncate text-start text-base"
						>{m.scheduled_prompts_gone()}</Dialog.Title
					>
				</LibraryHeader>
			{:else}
				<Dialog.Header
					class="min-h-12 shrink-0 flex-row items-center gap-3 border-b py-2 ps-4 pe-12 sm:pe-19"
				>
					<Dialog.Title class="min-w-0 flex-1 truncate text-start text-base"
						>{m.scheduled_prompts_title()}</Dialog.Title
					>
					<button
						id="new-scheduled-prompt"
						class={NEW}
						{disabled}
						onclick={() => show({ kind: 'edit' })}
						><Plus class="size-4" />{m.workflow_library_action_new()}</button
					>
				</Dialog.Header>
				<LibraryFilter
					bind:query
					bind:filter
					label={m.scheduled_prompts_filter_label()}
					placeholder={m.scheduled_prompts_filter_placeholder()}
					options={[
						{ value: 'all', label: m.preambles_all_filter() },
						{ value: 'active', label: m.scheduled_prompts_active() },
						{ value: 'paused', label: m.scheduled_prompts_paused() },
						{
							value: 'problems',
							label: m.scheduled_prompts_problems(),
							count: views.filter((view) => view.problem).length,
						},
					]}
				/>
				<LibraryTable
					bodySlot="scheduled-prompts-scroll-body"
					columns="[--columns:minmax(0,1fr)_4.5rem_1.75rem] @min-[40rem]/library:[--columns:minmax(0,1fr)_24%_25%_4.5rem_2rem] @min-[60rem]/library:[--columns:minmax(0,1fr)_19%_19%_19%_4.5rem_2rem]"
				>
					{#snippet head()}
						<SortHeader
							sortKey="name"
							label={m.filetree_name()}
							sort={appliedSort}
							bind:width={titleWidths.name}
							onToggle={sSort.toggle}
						/>
						<SortHeader
							sortKey="target"
							label={m.scheduled_prompts_goes_to()}
							sort={appliedSort}
							bind:width={titleWidths.target}
							class="hidden @min-[60rem]/library:block"
							onToggle={sSort.toggle}
						/>
						<SortHeader
							sortKey="nextRun"
							label={m.scheduled_prompts_next_run()}
							sort={appliedSort}
							bind:width={titleWidths.nextRun}
							class="hidden @min-[40rem]/library:block"
							onToggle={sSort.toggle}
						/>
						<SortHeader
							sortKey="lastRun"
							label={m.scheduled_prompts_last_run_label()}
							sort={appliedSort}
							bind:width={titleWidths.lastRun}
							class="hidden @min-[40rem]/library:block"
							onToggle={sSort.toggle}
						/>
						<SortHeader
							sortKey="active"
							label={m.scheduled_prompts_active()}
							sort={appliedSort}
							bind:width={titleWidths.active}
							align="center"
							class="text-center"
							onToggle={sSort.toggle}
						/>
						<span></span>
					{/snippet}
					{#if listError}<p
							class="flex flex-wrap items-center gap-3 p-4 text-sm text-destructive"
							role="alert"
						>
							{listError}
							{#if !prompts.hasLoaded}<Button
									variant="secondary"
									size="sm"
									onclick={() => void prompts.loadInBackground()}
									>{m.scheduled_prompts_retry()}</Button
								>{/if}
						</p>{/if}
					{#if missingFocus}<p role="status" class="p-4 text-sm text-muted-foreground">
							{m.workflow_schedule_not_listed()}
						</p>{/if}
					{#if !prompts.hasLoaded && !prompts.error}<p class="flex gap-2 p-4 text-sm" role="status">
							<Loader2 class="size-4 animate-spin" />{m.scheduled_prompts_loading()}
						</p>
					{:else if prompts.hasLoaded && views.length === 0}
						<div
							class="flex min-h-full flex-col items-center justify-center gap-2 px-6 py-12 text-center"
						>
							<ClipboardClock class="size-8 text-muted-foreground" />
							<p class="text-sm font-medium">{m.scheduled_prompts_empty()}</p>
							<p class="max-w-sm text-sm text-muted-foreground">
								{m.scheduled_prompts_description()}
							</p>
							<button class={[NEW, 'my-3']} {disabled} onclick={() => show({ kind: 'edit' })}
								><Plus class="size-4" />{m.scheduled_prompts_new_first()}</button
							>
							<p class="text-xs text-muted-foreground">{m.scheduled_prompts_empty_hint()}</p>
						</div>
					{:else if prompts.hasLoaded && visible.length === 0}
						<p class="p-4 text-sm text-muted-foreground">{m.scheduled_prompts_no_matches()}</p>
					{/if}
					{#each sortedViews as view, index (view.prompt.id)}
						<svelte:boundary>
							<ScheduledPromptRow
								{view}
								{currentTime}
								{disabled}
								toggling={toggling === view.prompt.id}
								focal={focusPromptId === view.prompt.id}
								canMoveUp={!filtered && !appliedSort && index > 0}
								canMoveDown={!filtered && !appliedSort && index < sortedViews.length - 1}
								onOpen={() => show(screenFor(view.prompt))}
								onToggle={() => void sSort.keepFocus(() => toggle(view.prompt))}
								onRuns={() => show({ kind: 'runs', prompt: view.prompt })}
								onRemove={() => (removing = view.prompt)}
								onMove={(direction) =>
									void change(
										() => prompts.move(view.prompt.id, direction),
										m.scheduled_prompts_reorder_error,
									)}
								onOpenChat={openChat}
								onOpenInNewChat={canOpenScheduledPromptInNewChat(
									view.prompt,
									view.chat,
									executionPolicy(view.chat),
								)
									? () => void newChat.open(view.prompt)
									: undefined}
							/>
							{#snippet failed()}
								<div class="border-b p-3 text-sm text-destructive">
									{m.scheduled_prompts_row_error()}
								</div>
							{/snippet}
						</svelte:boundary>
					{/each}
				</LibraryTable>
				<footer
					class="flex shrink-0 items-center gap-x-1 border-t px-4 py-3 text-xs text-muted-foreground"
				>
					<span class="shrink-0 whitespace-nowrap"
						><span class="max-sm:hidden">{m.scheduled_prompts_title()} ·&nbsp;</span
						>{visible.length}</span
					>
					{#if next}<button
							class="min-w-0 truncate underline-offset-2 hover:underline"
							{disabled}
							onclick={() => show(screenFor(next.prompt))}
							>·&nbsp;{m.scheduled_prompts_next_named({
								title: next.title,
								when: nextWhen,
							})}</button
						>{/if}
					<button
						class="ms-auto flex shrink-0 items-center gap-2 disabled:opacity-60"
						disabled={!prompts.hasLoaded}
						id="scheduled-run-log"
						onclick={() => show({ kind: 'runs' })}
						><ScrollText class="size-4" />{m.scheduled_prompts_run_log()}</button
					>
					<button
						class="ms-2 shrink-0 disabled:opacity-60"
						aria-label={m.scheduled_prompts_refresh()}
						title={m.scheduled_prompts_refresh()}
						disabled={prompts.isRefreshing}
						onclick={() => {
							error = null;
							void prompts.refreshInBackground();
						}}><RefreshCw class={['size-4', prompts.isRefreshing && 'animate-spin']} /></button
					>
				</footer>
			{/if}
		{/if}
		{#if pendingLeave}
			<ConfirmDialog
				open
				compact
				title={m.preambles_discard_title()}
				description={m.preambles_discard_description()}
				cancelLabel={m.tickets_keep()}
				cancelVariant="secondary"
				confirmLabel={m.preamble_storage_discard()}
				onConfirm={() => {
					const leave = pendingLeave?.leave;
					pendingLeave = null;
					leave?.();
				}}
				onCancel={() => {
					pendingLeave?.cancel?.();
					pendingLeave = null;
				}}
			/>
		{/if}
		{#if removing}
			<ScheduledPromptRemoveDialog
				scheduledPrompt={removing}
				onRemoved={() => {
					removing = null;
					if (request && screen === first) onClose();
					else if (screen.kind !== 'list') backToList();
				}}
				onClose={() => (removing = null)}
			/>
		{/if}
	</LibraryDialogContent>
</Dialog.Root>
