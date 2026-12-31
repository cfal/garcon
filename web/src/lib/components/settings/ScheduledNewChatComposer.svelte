<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import RetryButton from '$lib/components/shared/RetryButton.svelte';
	import {
		newChatPathFeedback,
		getOptionalWsLastConnectedAt,
		mountPathValidationRecovery,
	} from '$lib/chat/new-chat/new-chat-path-recovery.svelte.js';
	import ComposerBottomBar from '$lib/components/chat/composer/ComposerBottomBar.svelte';
	import ChatTagEditor from '$lib/components/chat/ChatTagEditor.svelte';
	import Plus from '@lucide/svelte/icons/plus';
	import ProjectPathField from '$lib/components/project-paths/ProjectPathField.svelte';
	import ProjectPinnedPathList from '$lib/components/project-paths/ProjectPinnedPathList.svelte';
	import GitWorktreePickerModal from '$lib/components/git/GitWorktreePickerModal.svelte';
	import ExecutorSelector from '$lib/components/shared/ExecutorSelector.svelte';
	import NewChatPreambleControls from '$lib/components/preambles/NewChatPreambleControls.svelte';
	import { newChatToolbarSettings } from '$lib/components/chat/new-chat/new-chat-toolbar-settings';
	import type { ModelSelectorChange } from '$lib/components/model-selector/model-selector-types';
	import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
	import * as m from '$lib/paraglide/messages.js';
	import {
		getAppShell,
		getChatSessions,
		getExecutors,
		getLocalSettings,
		getModelCatalog,
		getRemoteSettings,
	} from '$lib/context';
	import type { ScheduledPromptFormState } from './scheduled-prompt-form-state.svelte';
	import ScheduledChatTitleField from './ScheduledChatTitleField.svelte';

	let {
		form,
		getSelectableAgentIds,
		onKeydown,
	}: {
		form: ScheduledPromptFormState;
		getSelectableAgentIds: (executorId: string) => readonly SessionAgentId[];
		onKeydown: (event: KeyboardEvent) => void;
	} = $props();
	const { startup } = $derived(form);
	const appShell = getAppShell();
	const sessions = getChatSessions();
	const catalogs = getModelCatalog();
	const remoteSettings = getRemoteSettings();
	const modelCatalog = $derived(catalogs.forExecutor(startup.executorId));
	const knownTags = $derived(
		Array.from(new Set(sessions.orderedChats.flatMap((chat) => chat.tags))).sort(),
	);
	const executors = getExecutors();
	const localSettings = getLocalSettings();
	const pathFeedback = $derived(newChatPathFeedback(startup));
	const getWsLastConnectedAt = getOptionalWsLastConnectedAt();
	onMount(() => mountPathValidationRecovery(() => startup, getWsLastConnectedAt));

	$effect(() => {
		void startup.nonblankPath;
		void startup.pathContextKey;
		untrack(() => startup.validateChangedPath());
	});
	$effect(() => {
		void modelCatalog.version;
		void startup;
		untrack(() => startup.validateAllModelsAgainstLive());
	});
	$effect(() => {
		const agentIds = getSelectableAgentIds(startup.executorId);
		untrack(() => startup.reconcileAgentSelection(agentIds));
	});

	const toolbarSettings = $derived(
		newChatToolbarSettings({
			form: startup,
			modelCatalog,
			remoteSettings,
			getSelectableAgentIds,
			onModelChange: handleModelChange,
		}),
	);

	function handlePathKeydown(event: KeyboardEvent): void {
		if (event.key === 'Tab' && startup.filesAvailable) {
			event.preventDefault();
			void startup.handleTabCompletion();
			return;
		}
		if (event.key !== 'Enter' || event.isComposing || event.keyCode === 229) return;
		event.preventDefault();
		startup.showBrowser = false;
	}

	function handlePathFocus(event: FocusEvent & { currentTarget: HTMLInputElement }): void {
		if (appShell.isMobile && startup.filesAvailable) event.currentTarget.blur();
		startup.handlePathFocus();
	}

	function handleModelChange(next: ModelSelectorChange): void {
		if (next.executorId !== startup.executorId) return;
		startup.selectAgent(next.agentId);
		startup.selectModel(next.modelValue, next);
	}
</script>

<div
	class="space-y-3 pt-1"
	data-slot="scheduled-new-chat-configuration"
	inert={!startup.settingsLoaded}
>
	{#if executors.hasRemoteExecutors}
		<div class="property">
			<span>{m.executors_label()}</span>
			<ExecutorSelector
				{executors}
				executorId={startup.executorId}
				service="agents"
				presentation="field"
				class="w-full justify-start sm:pointer-fine:h-9"
				onSelect={(executorId) => startup.selectExecutor(executorId)}
			/>
		</div>
	{/if}
	<div class="property top">
		<label for="scheduled-project-path">{m.scheduled_prompts_project()}</label>
		<div class="space-y-1.5">
			<ProjectPathField
				id="scheduled-project-path"
				bind:value={startup.projectPath}
				readonly={startup.isUpdatingPinnedPath}
				onfocus={handlePathFocus}
				oninput={() => {
					startup.clearError();
					startup.resetTabCompletions();
				}}
				onkeydown={handlePathKeydown}
				placeholder={startup.projectBasePath}
				class="sm:pointer-fine:h-9"
				validationStatus={startup.validationStatus}
				validationError={startup.validationError}
				pin={{
					isPinned: startup.isPinnedPath,
					disabled: !startup.nonblankPath || startup.isUpdatingPinnedPath,
					loading: startup.isUpdatingPinnedPath,
					onToggle: () => startup.togglePinnedPath(),
				}}
				browser={{
					open: startup.filesAvailable && startup.showBrowser && !startup.isUpdatingPinnedPath,
					executorId: startup.executorId,
					executorContextKey: startup.pathContextKey,
					currentPath: startup.nonblankPath || startup.browseStartPath || startup.projectBasePath,
					basePath: startup.projectBasePath,
					isMobile: appShell.isMobile,
					onSelect: (path) => startup.selectProjectPath(path),
					onClose: () => (startup.showBrowser = false),
				}}
				feedback={startup.validationError ? { ...pathFeedback, worktree: undefined } : undefined}
			/>
			{#if pathFeedback.worktree || startup.pinnedProjectPaths.length}
				<div class="flex min-h-7 flex-wrap items-center gap-2">
					{#if pathFeedback.worktree}{@const { disabled, onOpen } = pathFeedback.worktree}<button
							class="text-xs text-interactive-accent hover:underline disabled:opacity-50"
							{disabled}
							onclick={onOpen}>{m.chat_new_chat_select_different_worktree()}</button
						>{/if}
					<ProjectPinnedPathList
						pinnedProjectPaths={startup.pinnedProjectPaths.filter(
							(path) => path !== startup.projectPath,
						)}
						selectedPath={startup.projectPath}
						pathLabel={(path) => path.split(/[\\/]/u).filter(Boolean).at(-1) ?? path}
						disabled={startup.isUpdatingPinnedPath}
						onSelect={(path) => startup.selectProjectPath(path)}
					/>
				</div>
			{/if}
		</div>
	</div>
	<div class="property top">
		<span>{m.model_selector_agent()}</span>
		<div>
			<div class="agent">
				<ComposerBottomBar
					{...toolbarSettings}
					modelControlsLeft={localSettings.modelControlsLeft}
					side="bottom"
				/>
			</div>
			{#if startup.modelSelectionError}
				<div role="status" class="mt-1 flex items-center gap-2 text-xs text-destructive">
					<span>{startup.modelSelectionError}</span>
					{#if startup.executorReady && !startup.modelCatalogValidated && modelCatalog.error}
						<RetryButton
							class="text-foreground underline"
							retrying={modelCatalog.isRefreshing && modelCatalog.error !== null}
							resetKey={startup.executorId}
							onRetry={() => void modelCatalog.forceRefresh()}
						/>
					{/if}
				</div>
			{:else if startup.modelSelectionPending}
				<p role="status" class="mt-1 text-xs text-muted-foreground">
					{m.chat_composer_loading_models()}
				</p>
			{/if}
		</div>
	</div>
	{#if form.executionPolicy === 'conversation'}
		<div class="property">
			<span>{m.preambles_title()}</span>
			<div
				class="preambles"
				data-slot="scheduled-new-chat-preambles"
				title={startup.preambles.choice.mode === 'defaults'
					? m.scheduled_prompts_preamble_defaults_hint()
					: m.scheduled_prompts_preamble_explicit_hint()}
			>
				<NewChatPreambleControls
					selection={startup.preambles}
					pickerDescription={m.scheduled_prompts_preamble_selection_description()}
					summaryReadyLabel=""
					summaryEmptyLabel={m.scheduled_prompts_preamble_none_current()}
					onOpenCatalog={(returnFocus) => appShell.openPreamblesOverScheduledPrompts(returnFocus)}
				/>
			</div>
		</div>
	{/if}
	<div class="property">
		<span class="self-start">{m.scheduled_prompts_chat_title()}</span>
		<ScheduledChatTitleField {form} onkeydown={onKeydown} />
	</div>
	<div class="property">
		<span>{m.chat_board_column_tags()}</span>
		<div class="flex min-h-7 flex-wrap items-center gap-2">
			<ChatTagEditor
				tags={startup.chatTags}
				{knownTags}
				open={startup.showTagInput}
				onAdd={(raw) => startup.addTag(raw)}
				onRemove={(tag) => startup.removeTag(tag)}
				onClose={() => (startup.showTagInput = false)}
			/>
			{#if !startup.showTagInput}<button
					class="flex h-7 items-center gap-1 rounded-full border border-dashed px-2.5 text-xs text-muted-foreground hover:bg-accent hover:text-foreground"
					onclick={() => startup.toggleTagInput()}
					><Plus class="size-3" />{m.chat_new_chat_tags_add()}</button
				>{/if}
		</div>
	</div>
</div>

{#if startup.worktreePicker.isOpen}
	<GitWorktreePickerModal session={startup.worktreePicker} description={form.prompt} />
{/if}

<style>
	.agent > :global([data-slot='composer-bottom-bar']) {
		margin-top: 0;
		padding: 0;
	}
	.preambles > :global(div > [data-slot='new-chat-preambles-row']) {
		height: 2.25rem;
		border-radius: var(--radius-md);
		padding-inline: 0.625rem 0.125rem;
	}
</style>
