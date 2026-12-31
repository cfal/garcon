<script lang="ts">
	import ScheduledPromptTabs from './ScheduledPromptTabs.svelte';
	import { onDestroy, onMount, tick, untrack } from 'svelte';
	import { nonDirectAgentIds } from '$lib/agents/direct-agents.js';
	import { ApiMutationOutcomeUnknownError } from '$lib/api/client';
	import {
		getAppShell,
		getChatSessions,
		getExecutors,
		getLocalSettings,
		getModelCatalog,
		getRemoteSettings,
		getScheduledPrompts,
	} from '$lib/context';
	import ScheduledChatPickerDialog from '$lib/components/settings/ScheduledChatPickerDialog.svelte';
	import {
		ScheduledPromptFormState,
		type ScheduleIssue,
	} from '$lib/components/settings/scheduled-prompt-form-state.svelte';

	import ScheduledPromptSwitch from '../settings/ScheduledPromptSwitch.svelte';
	import { scheduledInstantLabel } from '$lib/scheduling/schedule-labels';
	import { sameSavedTask } from '$lib/scheduling/scheduled-prompt-editor';
	import type { ScheduledPrompt } from '$shared/scheduled-prompts';
	import LibraryEditorHeader from '../shared/LibraryEditorHeader.svelte';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import CircleCheck from '@lucide/svelte/icons/circle-check';
	import CircleDashed from '@lucide/svelte/icons/circle-dashed';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import Pause from '@lucide/svelte/icons/pause';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import * as m from '$lib/paraglide/messages.js';

	import ScheduledPromptText from './ScheduledPromptText.svelte';
	import ScheduledPromptWhen from './ScheduledPromptWhen.svelte';
	import ScheduledPromptWhere from './ScheduledPromptWhere.svelte';

	import { cadenceLabel, shortProjectPath } from './scheduled-prompt-view';

	let {
		prompt,
		initialExistingChatId,
		currentTime,
		onBack,
		onRemove,
		onOpenChat,
	}: {
		prompt: ScheduledPrompt | null;
		initialExistingChatId: string | null;
		currentTime: Date;
		onBack: () => void;
		onRemove: (prompt: ScheduledPrompt) => void;
		onOpenChat: (chatId: string) => void;
	} = $props();

	const appShell = getAppShell();
	const prompts = getScheduledPrompts();
	const rootModelCatalog = getModelCatalog();
	const executors = getExecutors();
	const localSettings = getLocalSettings();
	const remoteSettings = getRemoteSettings();
	const sessions = getChatSessions();

	let saved = $state.raw(untrack(() => prompt));
	let form = $state.raw(createForm());
	let toggling = $state(false);
	let pickerOpen = $state(false);
	let textarea = $state<HTMLTextAreaElement | null>(null);

	const current = $derived(saved && prompts.prompts.find((entry) => entry.id === saved?.id));
	const unverified = $derived(!prompts.hasLoaded || prompts.detailsStale);
	const gone = $derived(saved !== null && !unverified && !current);
	const stale = $derived(
		!unverified &&
			saved !== null &&
			!form.saving &&
			!toggling &&
			!!current &&
			!sameSavedTask(saved, current),
	);
	$effect(() => {
		if (!current || !saved || unverified || stale || form.saving || toggling || current === saved)
			return;
		if (current.schedule.nextRunAt !== saved.schedule.nextRunAt)
			untrack(() => form.followSchedule(current!));
		saved = current;
	});
	const draftKey = $derived(form.draftKey);
	$effect(() => {
		draftKey;
		untrack(() => {
			if (!form.creationUnconfirmed) form.error = null;
		});
	});
	export const hasChanges = () => form.hasChanges;
	export const writing = () => form.saving || toggling;
	export const promptId = () => saved?.id;

	function createForm(): ScheduledPromptFormState {
		return new ScheduledPromptFormState(rootModelCatalog, remoteSettings, sessions, {
			executors,
			get selectableAgentIds() {
				return selectableAgentIds;
			},
		});
	}
	function load(): void {
		const next = form;
		void next.initialize(saved, initialExistingChatId).catch((error) => {
			next.error = error instanceof Error ? error.message : m.scheduled_prompts_load_form_error();
		});
	}
	onMount(() => {
		if (!saved && !appShell.isMobile) textarea?.focus();
	});
	onDestroy(() => form.dispose());

	function selectableAgentsForExecutor(executorId: string) {
		const ids = rootModelCatalog.forExecutor(executorId).getSelectableAgents();
		return localSettings.allowDirectChats ? ids : nonDirectAgentIds(ids);
	}
	const selectableAgentIds = $derived(selectableAgentsForExecutor(form.startup.executorId));
	load();
	const chat = $derived(
		form.existingChatId &&
			sessions.hasChat(form.existingChatId) &&
			!sessions.isDraft(form.existingChatId)
			? sessions.byId[form.existingChatId]
			: undefined,
	);
	$effect(() => {
		const executorId = form.targetType === 'new-chat' ? form.startup.executorId : chat?.executorId;
		if (!executorId || !executors.isReady(executorId)) return;
		const catalog = rootModelCatalog.forExecutor(executorId);
		void catalog.version;
		untrack(() => void catalog.refreshIfStale());
	});
	const ISSUES: Record<ScheduleIssue, () => string> = {
		incomplete: m.scheduled_prompts_schedule_incomplete,
		past: m.scheduled_prompts_schedule_past,
		interval: m.scheduled_prompts_schedule_interval,
		'end-before-start': m.scheduled_prompts_schedule_end_before_start,
	};
	const preview = $derived(form.schedulePreview(3, currentTime));
	const issue = $derived(preview.issue && ISSUES[preview.issue]());
	const invalidField = $derived(preview.field && 'scheduled-prompt-' + preview.field);
	const cadence = $derived(
		cadenceLabel(
			{ type: form.scheduleType, intervalMinutes: form.intervalMinutes, endAt: preview.endAt },
			currentTime,
		),
	);
	type Reason = { tab: 'prompt' | 'schedule' | 'destination'; field?: string; text: string };
	const needs = $derived.by(() => {
		const parts: Reason[] = [];
		const need = (tab: Reason['tab'], field: string, text: string) =>
			parts.push({ tab, field, text });
		if (!form.prompt.trim())
			need('prompt', 'scheduled-prompt-text', m.scheduled_prompts_needs_prompt());
		if (form.targetType === 'existing-chat' && !form.existingChatId)
			need('destination', 'scheduled-prompt-chat', m.scheduled_prompts_needs_chat());
		if (form.targetType === 'new-chat' && !form.startup.nonblankPath)
			need('destination', 'scheduled-project-path', m.scheduled_prompts_needs_project());
		return parts;
	});
	const PLACES = {
		prompt: m.scheduled_prompts_prompt,
		schedule: m.scheduled_prompts_when,
		destination: m.scheduled_prompts_where,
	};
	const at = (tab: Reason['tab'], field: string | undefined, problem: string): Reason => ({
		tab,
		field,
		text: m.scheduled_prompts_problem_at({ place: PLACES[tab](), problem }),
	});
	const problem = $derived.by((): Reason | null => {
		const { startup } = form;
		if (form.nameError)
			return { tab: 'prompt', field: 'scheduled-prompt-name', text: form.nameError };
		if (form.prompt.trim() && form.promptError)
			return at('prompt', 'scheduled-prompt-text', form.promptError);
		if (issue) return at('schedule', invalidField, issue);
		if (form.targetType === 'existing-chat') {
			if (!form.existingChatId || chat) return null;
			return at('destination', 'scheduled-prompt-chat', m.scheduled_prompts_chat_gone());
		}
		if (!startup.executorReady && executors.hasSnapshot) {
			const executor = executors.label(startup.executorId);
			const offline = m.scheduled_prompts_executor_offline({ executor });
			return at('destination', 'scheduled-project-path', offline);
		}
		if (startup.validationStatus === 'invalid' || startup.validationStatus === 'error') {
			const text = startup.validationError ?? m.chat_new_chat_errors_invalid_directory();
			return at('destination', 'scheduled-project-path', text);
		}
		const targetError = startup.agentSelectionError ?? startup.modelSelectionError ?? startup.error;
		if (targetError) return at('destination', undefined, targetError);
		if (form.titleError) return at('destination', 'scheduled-chat-title', form.titleError);
		return null;
	});
	const paused = $derived(current ? !current.enabled : false);

	const canSave = $derived(
		!unverified && !gone && !stale && !toggling && form.hasChanges && form.canSaveAt(currentTime),
	);
	const schedule = $derived(
		preview.upcomingRuns[0] &&
			`${scheduledInstantLabel(preview.upcomingRuns[0], currentTime)} · ${cadence}`,
	);
	const destination = $derived(
		form.targetType === 'existing-chat'
			? chat?.title ||
					(form.existingChatId ? m.scheduled_prompts_chat_gone() : m.scheduled_prompts_needs_chat())
			: form.startup.nonblankPath
				? m.scheduled_prompts_new_chat_in({ project: shortProjectPath(form.startup.nonblankPath) })
				: m.scheduled_prompts_needs_project(),
	);
	const summary = $derived(schedule && `${schedule} · ${destination}`);
	let tab = $state('prompt');
	async function save(): Promise<void> {
		if (!canSave) return;
		const submitting = form;
		const definition = submitting.buildDefinition(currentTime);
		if (!definition) {
			submitting.error = m.scheduled_prompts_save_error();
			return;
		}
		const markSaved = submitting.captureSave();
		submitting.saving = true;
		submitting.error = null;
		try {
			const known = new Set(prompts.prompts.map((entry) => entry.id));
			const snapshot = saved
				? await prompts.update(saved.id, definition)
				: await prompts.create(definition);
			const next = snapshot.prompts.find((entry) =>
				saved ? entry.id === saved.id : !known.has(entry.id),
			);
			if (!next) throw new Error(m.scheduled_prompts_save_error());
			saved = next;
			markSaved(next);
		} catch (error) {
			if (!saved && error instanceof ApiMutationOutcomeUnknownError)
				submitting.creationUnconfirmed = true;
			submitting.error = error instanceof Error ? error.message : m.scheduled_prompts_save_error();
		} finally {
			submitting.saving = false;
		}
	}

	async function toggle(): Promise<void> {
		if (unverified || !current || stale || toggling) return;
		toggling = true;
		form.error = null;
		try {
			const toggled = await prompts.setEnabled(current.id, !current.enabled);
			if (toggled) {
				saved = toggled;
				form.followSchedule(toggled);
			}
		} catch (error) {
			form.error = error instanceof Error ? error.message : m.scheduled_prompts_toggle_error();
		} finally {
			toggling = false;
		}
	}

	function reload(): void {
		if (!current) return;
		saved = current;
		form.dispose();
		form = createForm();
		load();
	}

	function handleKeydown(event: KeyboardEvent): void {
		if (event.isComposing || event.keyCode === 229) return;
		if (event.key !== 'Enter' || (!event.ctrlKey && !event.metaKey)) return;
		event.preventDefault();
		void save();
	}
	async function show(reason: Reason) {
		tab = reason.tab;
		await tick();
		if (reason.field) document.getElementById(reason.field)?.focus();
	}
</script>

<LibraryEditorHeader
	{onBack}
	title={saved ? m.scheduled_prompts_edit_title() : m.scheduled_prompts_add_title()}
	backLabel={m.scheduled_prompts_back()}
	saved={!!saved}
	blocked={!canSave}
	changed={form.hasChanges}
	saving={form.saving}
	onSave={() => void save()}
>
	<input
		id="scheduled-prompt-name"
		class="min-w-0 flex-1 h-8 rounded-md border bg-background px-2.5 text-base font-medium placeholder:font-normal sm:max-w-md sm:pointer-fine:text-sm"
		aria-label={m.scheduled_prompts_task_name()}
		placeholder={m.scheduled_prompts_name_placeholder()}
		aria-invalid={form.nameError ? 'true' : undefined}
		onkeydown={handleKeydown}
		bind:value={form.taskName}
	/>
</LibraryEditorHeader>

<ScheduledPromptTabs
	bind:tab
	prompt={saved ?? undefined}
	recurring={form.scheduleType === 'recurring'}
	newChat={form.targetType === 'new-chat'}
	schedule={issue || schedule}
	{destination}
	{onOpenChat}
>
	{#snippet text()}
		<ScheduledPromptText
			bind:ref={textarea}
			{form}
			snippetContext={form.snippetContext}
			snippetContextKey={form.snippetContextKey}
			snippetTrigger={form.executionPolicy === 'conversation' ? localSettings.snippetTrigger : ''}
			onKeydown={handleKeydown}
		/>
	{/snippet}
	{#snippet when()}
		<ScheduledPromptWhen
			{form}
			{currentTime}
			upcomingRuns={preview.upcomingRuns}
			{cadence}
			{issue}
			{invalidField}
			{paused}
			recurringSaved={saved?.schedule.type === 'recurring'}
			onKeydown={handleKeydown}
		/>
	{/snippet}
	{#snippet where()}
		<ScheduledPromptWhere
			{form}
			getSelectableAgentIds={selectableAgentsForExecutor}
			{chat}
			onKeydown={handleKeydown}
			onSelectChat={() => (pickerOpen = true)}
			{onOpenChat}
		/>
	{/snippet}
</ScheduledPromptTabs>
<footer
	class="flex max-h-[25%] shrink-0 items-center justify-between gap-4 overflow-auto min-h-11 border-t px-4 py-2 text-xs text-muted-foreground"
>
	{#if saved}
		<label
			class="flex cursor-pointer items-center gap-2 text-xs text-muted-foreground"
			title={m.scheduled_prompts_toggle_immediate()}
		>
			<span class="hidden sm:inline">{m.scheduled_prompts_automatic_runs()}</span>
			<ScheduledPromptSwitch
				{toggling}
				title={form.taskName || form.prompt}
				enabled={current?.enabled ?? saved.enabled}
				disabled={toggling || stale || form.saving || !current || unverified}
				onToggle={() => void toggle()}
			/>
		</label>
	{/if}
	<div class="min-w-0 flex-1" aria-live="polite">
		{#if form.error && !gone && !stale}
			<span role="alert" class="flex gap-2 break-words text-destructive"
				><CircleAlert class="size-4 shrink-0" />{form.error}</span
			>
		{/if}
		{#if gone || stale}
			<span role="alert" class="flex flex-wrap items-center gap-x-3 gap-y-1 text-destructive">
				<span class="flex gap-2"
					><CircleAlert class="size-4 shrink-0" />{gone
						? m.scheduled_prompts_gone()
						: m.scheduled_prompts_stale()}</span
				>
				{#if stale}<button class="font-medium text-foreground underline" onclick={reload}
						>{m.scheduled_prompts_reload_task()}</button
					>{/if}
			</span>
		{:else if problem && !needs.length}
			<button
				class="flex gap-2 text-start text-destructive underline-offset-2 hover:underline"
				onclick={() => show(problem)}><CircleAlert class="size-4 shrink-0" />{problem.text}</button
			>
		{:else if needs.length}
			<button
				class="flex gap-2 text-start underline-offset-2 hover:underline"
				onclick={() => show(needs[0])}
				><CircleDashed class="size-4 shrink-0" />{m.scheduled_prompts_still_needed({
					parts: needs.map((need) => need.text).join(', '),
				})}</button
			>
		{:else if !form.targetValid}
			<span role="status" class="flex gap-2"
				><LoaderCircle
					class="size-4 shrink-0 animate-spin"
				/>{m.settings_gh_status_checking()}</span
			>
		{:else if !form.error && summary}
			<span class="flex gap-2"
				>{#if paused}<Pause class="size-4 shrink-0" />{:else}<CircleCheck
						class="size-4 shrink-0 text-status-success-foreground"
					/>{/if}<span>{paused ? `${m.scheduled_prompts_paused()} · ${summary}` : summary}</span
				></span
			>
		{/if}
	</div>
	{#if saved}<button
			class="flex shrink-0 items-center gap-2 hover:text-destructive disabled:opacity-60"
			disabled={form.saving || toggling || !current || unverified || stale}
			onclick={() => current && onRemove(current)}
			><Trash2 class="size-4" />{m.scheduled_prompts_remove()}</button
		>{/if}
</footer>

<ScheduledChatPickerDialog
	open={pickerOpen}
	onSelect={(chatId) => (form.existingChatId = chatId)}
	onClose={() => (pickerOpen = false)}
/>
