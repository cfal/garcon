<script lang="ts">
	import { onMount } from 'svelte';
	import { getOptionalWsLastConnectedAt, mountPathValidationRecovery } from '$lib/chat/new-chat/new-chat-path-recovery.svelte.js';
	import ComposerBottomBar from '$lib/components/chat/composer/ComposerBottomBar.svelte';
	import ChatTagEditor from '$lib/components/chat/ChatTagEditor.svelte';
	import ChatTagToggleButton from '$lib/components/chat/ChatTagToggleButton.svelte';
	import ProjectPathField from '$lib/components/project-paths/ProjectPathField.svelte';
	import ProjectPinnedPathList from '$lib/components/project-paths/ProjectPinnedPathList.svelte';
	import GitWorktreePickerModal from '$lib/components/git/GitWorktreePickerModal.svelte';
	import ExecutorSelector from '$lib/components/shared/ExecutorSelector.svelte';
	import NewChatPreambleControls from '$lib/components/preambles/NewChatPreambleControls.svelte';
	import ScheduledPromptField from './ScheduledPromptField.svelte';
	import type { PromptTemplateVariables } from './prompt-template-variables';
	import type { NewChatFormState } from '$lib/chat/new-chat/new-chat-form-state.svelte.js';
	import { newChatToolbarSettings } from '$lib/components/chat/new-chat/new-chat-toolbar-settings';
	import type { ModelSelectorChange } from '$lib/components/model-selector/model-selector-types';
	import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
	import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
	import type { ScheduledSnippetExpansionContext } from '$shared/snippets';
	import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import { getAppShell, getExecutors, getLocalSettings } from '$lib/context';

	interface Props {
		startup: NewChatFormState;
		modelCatalog: ModelCatalogStore;
		remoteSettings: RemoteSettingsStore;
		getSelectableAgentIds: (executorId: string) => readonly SessionAgentId[];
		prompt: string;
		promptVariables: PromptTemplateVariables;
		conversationInput: boolean;
		promptError: string | null;
		knownTags: string[];
		isMobile: boolean;
		onPromptChange: (value: string) => void;
		onPromptKeydown: (event: KeyboardEvent) => void;
		snippetContext?: ScheduledSnippetExpansionContext | null;
		snippetContextKey?: string;
		snippetTrigger?: string;
		onSnippetPendingChange?: (pending: boolean) => void;
	}

	let {
		startup,
		modelCatalog,
		remoteSettings,
		getSelectableAgentIds,
		prompt,
		promptVariables,
		conversationInput,
		promptError,
		knownTags,
		isMobile,
		onPromptChange,
		onPromptKeydown,
		snippetContext,
		snippetContextKey,
		snippetTrigger,
		onSnippetPendingChange,
	}: Props = $props();
	let textarea: HTMLTextAreaElement | null = $state(null);
	const appShell = getAppShell();
	const executors = getExecutors();
	const localSettings = getLocalSettings();
	const getWsLastConnectedAt = getOptionalWsLastConnectedAt();
	onMount(() => mountPathValidationRecovery(() => startup, getWsLastConnectedAt));

	const toolbarSettings = $derived(newChatToolbarSettings({
		form: startup,
		modelCatalog,
		remoteSettings,
		getSelectableAgentIds,
		onModelChange: handleModelChange,
	}));

	function handlePathKeydown(event: KeyboardEvent): void {
		if (event.key === 'Tab' && startup.filesAvailable) {
			event.preventDefault();
			void startup.handleTabCompletion();
			return;
		}
		if (event.key !== 'Enter') return;
		event.preventDefault();
		startup.showBrowser = false;
		textarea?.focus();
	}

	function handlePathFocus(event: FocusEvent & { currentTarget: HTMLInputElement }): void {
		if (isMobile && startup.filesAvailable) event.currentTarget.blur();
		startup.handlePathFocus();
	}

	function handleModelChange(next: ModelSelectorChange): void {
		if (next.executorId !== startup.executorId) return;
		startup.selectAgent(next.agentId);
		startup.selectModel(next.modelValue, next);
	}
</script>

<div class="space-y-4 pt-1" data-slot="scheduled-new-chat-configuration">
	<div class="space-y-2">
		<label for="scheduled-project-path" class="block text-sm font-medium text-muted-foreground">
			{m.chat_new_chat_project_path()}
		</label>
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
			class="h-[42px] sm:pointer-fine:h-[38px]"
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
				isMobile,
				onSelect: (path) => {
					startup.selectProjectPath(path);
				},
				onClose: () => (startup.showBrowser = false),
			}}
			feedback={{
				class: '-mt-1',
				error: startup.validationStatus === 'invalid' || startup.validationStatus === 'error' || startup.retryingPathValidation
					? startup.validationError
					: null,
				retry: startup.validationStatus === 'error' || startup.retryingPathValidation
					? { retrying: startup.retryingPathValidation, onclick: () => startup.retryPathValidation() }
					: undefined,
				worktree:
					startup.gitAvailable && startup.gitRepoStatus === 'git'
						? { disabled: startup.isUpdatingPinnedPath, onOpen: () => startup.worktreePicker.open() }
						: undefined,
			}}
		>
			{#snippet leading()}
				<ExecutorSelector
					{executors}
					executorId={startup.executorId}
					service="agents"
					presentation="field"
					class="h-[42px] w-full sm:pointer-fine:h-[38px] @min-[32rem]/project-target:w-auto @min-[32rem]/project-target:max-w-44"
					onSelect={(executorId) => startup.selectExecutor(executorId)}
				/>
			{/snippet}
			<ChatTagToggleButton
				active={startup.chatTags.length > 0}
				onToggle={() => startup.toggleTagInput()}
			/>
		</ProjectPathField>

		<ProjectPinnedPathList
			pinnedProjectPaths={startup.pinnedProjectPaths}
			selectedPath={startup.projectPath}
			emptyLabel={m.chat_new_chat_star_bookmark()}
			disabled={startup.isUpdatingPinnedPath}
			onSelect={(path) => {
				startup.selectProjectPath(path);
			}}
		/>

		<ChatTagEditor
			tags={startup.chatTags}
			{knownTags}
			open={startup.showTagInput}
			onAdd={(raw) => startup.addTag(raw)}
			onRemove={(tag) => startup.removeTag(tag)}
			onClose={() => (startup.showTagInput = false)}
		/>

		{#if startup.modelSelectionError}
			<div role="status" class="flex items-center gap-2 text-sm text-destructive">
				<span>{startup.modelSelectionError}</span>
				{#if startup.executorReady && modelCatalog.error}
					<button
						type="button"
						class="text-foreground underline focus-visible:ring-2 focus-visible:ring-ring"
						onclick={() => void modelCatalog.forceRefresh()}>{m.common_retry()}</button
					>
				{/if}
			</div>
		{:else if startup.modelSelectionPending}
			<p role="status" class="text-sm text-muted-foreground">{m.chat_composer_loading_models()}</p>
		{/if}
	</div>

	{#if conversationInput}
	<div class="space-y-1.5" data-slot="scheduled-new-chat-preambles">
		<NewChatPreambleControls
			selection={startup.preambles}
			nonblankPath={startup.nonblankPath}
			validationStatus={startup.validationStatus}
			pickerDescription={m.scheduled_prompts_preamble_selection_description()}
			summaryReadyLabel={m.scheduled_prompts_preamble_preview_label()}
			summaryEmptyLabel={m.scheduled_prompts_preamble_none_current()}
			onOpenCatalog={(returnFocus) => appShell.openPreamblesOverScheduledPrompts(returnFocus)}
		/>
		<p class="px-1 text-xs text-muted-foreground" data-slot="scheduled-new-chat-preamble-hint">
			{startup.preambles.choice.mode === 'defaults'
				? m.scheduled_prompts_preamble_defaults_hint()
				: m.scheduled_prompts_preamble_explicit_hint()}
		</p>
	</div>

	{/if}
	<ScheduledPromptField
		bind:ref={textarea}
		{prompt}
		{promptError}
		variables={promptVariables}
		surface="composer"
		{onPromptChange}
		{onPromptKeydown}
		{snippetContext}
		{snippetContextKey}
		{snippetTrigger}
		{onSnippetPendingChange}
		onEditSnippets={(returnFocus) => appShell.openSnippetsOverScheduledPrompts(returnFocus)}
	>
		{#snippet controls()}
			<ComposerBottomBar {...toolbarSettings} modelControlsLeft={localSettings.modelControlsLeft} side="bottom" />
		{/snippet}
	</ScheduledPromptField>
</div>

{#if startup.worktreePicker.isOpen}
	<GitWorktreePickerModal session={startup.worktreePicker} description={prompt} />
{/if}
