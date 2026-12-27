<script lang="ts">

	import { RetryButtonState } from '$lib/components/shared/retry-button-state.svelte.js';
	import { getOptionalWsLastConnectedAt } from '$lib/chat/new-chat/new-chat-path-recovery.svelte.js';
	import { onDestroy, onMount } from 'svelte';
	import ComposerInputSurface from '../composer/ComposerInputSurface.svelte';
	import type { NewChatConfig } from '$lib/chat/sessions/chat-session-types.js';
	import type { NewChatDialogSeed } from '$lib/chat/new-chat/new-chat-seed';
	import ComposerBottomBar from '../composer/ComposerBottomBar.svelte';
	import PromptEditorDialog from '$lib/components/prompt-editor/PromptEditorDialog.svelte';
	import ComposerAttachmentList from '../composer/ComposerAttachmentList.svelte';
	import ComposerAttachmentBadge from '../composer/ComposerAttachmentBadge.svelte';
	import { chatViewSurfaceId } from '$lib/workspace/surface-types.js';
	import ComposerSnippetPalette from '../composer/ComposerSnippetPalette.svelte';
	import NewChatPreambleControls from '../../preambles/NewChatPreambleControls.svelte';
	import ChatTagEditor from '../ChatTagEditor.svelte';
	import ChatTagToggleButton from '../ChatTagToggleButton.svelte';
	import {
		getLocalSettings,
		getAppShell,
		getNewChatPromptDrafts,
		getModelCatalog,
		getExecutors,
		getRemoteSettings,
		getChatSessions,
		getNotifications,
		getPreambles,
		getSnippets,
		getTransientLayers,
		getWorkspaceLayout,
		getOptionalWorkspaceShortcuts,
	} from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import ProjectPathField from '$lib/components/project-paths/ProjectPathField.svelte';
	import NewChatPinnedPaths from './NewChatPinnedPaths.svelte';
	import GitWorktreePickerModal from '$lib/components/git/GitWorktreePickerModal.svelte';
	import Loader2 from '@lucide/svelte/icons/loader-2';
	import X from '@lucide/svelte/icons/x';
	import ExecutorSelector from '$lib/components/shared/ExecutorSelector.svelte';
	import type { ChatId } from '$shared/chat-id';
	import { NewChatFormController } from './new-chat-form-controller.svelte.js';
	import { newChatToolbarSettings } from './new-chat-toolbar-settings';

	interface Props {
		seed?: NewChatDialogSeed | null;
		onStartChat: (config: NewChatConfig, chatId: ChatId) => void;
		onCancel?: () => void;
	}

	let { seed = null, onStartChat, onCancel }: Props = $props();

	const localSettings = getLocalSettings();
	const rootModelCatalog = getModelCatalog();
	const executors = getExecutors();
	const remoteSettings = getRemoteSettings();
	const sessions = getChatSessions();
	const workspaceLayout = getWorkspaceLayout();
	const controller = new NewChatFormController({
		getWsLastConnectedAt: getOptionalWsLastConnectedAt(),
		localSettings,
		appShell: getAppShell(),
		modelCatalog: rootModelCatalog,
		executors,
		remoteSettings,
		sessions,
		notifications: getNotifications(),
		preambles: getPreambles(),
		snippets: getSnippets(),
		transientLayers: getTransientLayers(),
		workspaceShortcuts: getOptionalWorkspaceShortcuts(),
		promptDrafts: getNewChatPromptDrafts(),
		get seed() {
			return seed;
		},
		get onStartChat() {
			return onStartChat;
		},
		get onCancel() {
			return onCancel;
		},
	});
	onMount(() => controller.mount());
	const catalogRetry = new RetryButtonState();
	const retryingCatalog = $derived(controller.catalog.isRefreshing && controller.catalog.error !== null);
	const catalogBusy = $derived(retryingCatalog || catalogRetry.coolingDown);
	$effect(() => catalogRetry.sync(retryingCatalog));
	onDestroy(() => {
		catalogRetry.destroy();
		controller.dispose();
	});
	const { composer, form } = controller;
	const toolbarSettings = $derived(
		newChatToolbarSettings({
			form,
			modelCatalog: rootModelCatalog,
			remoteSettings,
			getSelectableAgentIds: (executorId) => controller.selectableAgentsFor(executorId),
			scriptPermissions: form.scriptPermissions,
			onModelChange: (next) => controller.changeModel(next),
		}),
	);
	const allKnownTags = $derived(
		Array.from(new Set(sessions.orderedChats.flatMap((c) => c.tags))).sort(),
	);
	const newChatSurfaceId = $derived(chatViewSurfaceId(workspaceLayout.defaultWindowId));
</script>

<div
	class="min-w-0 p-2 sm:p-4"
	{@attach composer.expansion.pending && composer.expansionLayer}
	{@attach composer.refinement.pending &&
		!composer.editor.open &&
		composer.refinement.layerAttachment}
>
	<div class="relative">
		<div
			data-slot="new-chat-form-content"
			class:invisible={!form.settingsLoaded}
			class:pointer-events-none={!form.settingsLoaded}
			inert={!form.settingsLoaded}
			aria-hidden={!form.settingsLoaded}
		>
			<div class="space-y-2">
				<ProjectPathField
					id="project-path-input"
					aria-label={m.chat_new_chat_project_path()}
					bind:ref={controller.pathInput}
					bind:value={form.projectPath}
					readonly={form.isUpdatingPinnedPath}
					inputmode={controller.isMobile && form.filesAvailable ? 'none' : undefined}
					placeholder={form.projectBasePath}
					class="h-[42px] sm:pointer-fine:h-[38px]"
					validationStatus={form.validationStatus}
					validationError={form.validationError}
					onfocus={(event) => controller.focusProjectPath(event)}
					onclick={() => controller.tapProjectPath()}
					oninput={() => controller.editProjectPath()}
					onkeydown={(event) => controller.pressProjectPathKey(event)}
					pin={{
						isPinned: form.isPinnedPath,
						disabled: !form.nonblankPath || form.isUpdatingPinnedPath,
						loading: form.isUpdatingPinnedPath,
						onToggle: () => form.togglePinnedPath(),
					}}
					browser={{
						open: form.filesAvailable && form.showBrowser && !form.isUpdatingPinnedPath,
						executorId: form.executorId,
						executorContextKey: form.pathContextKey,
						currentPath: form.nonblankPath || form.browseStartPath || form.projectBasePath,
						basePath: form.projectBasePath,
						isMobile: controller.isMobile,
						onSelect: (path) => controller.selectBrowsedPath(path),
						onClose: (reason) => controller.closeFileBrowser(reason),
					}}
					feedback={{
						class: '-mt-1',
						error: form.validationStatus === 'invalid' || form.validationStatus === 'error' || form.retryingPathValidation
							? form.validationError
							: null,
						retry: form.validationStatus === 'error' || form.retryingPathValidation
							? { retrying: form.retryingPathValidation, onclick: () => form.retryPathValidation() }
							: undefined,
						worktree:
							form.gitAvailable && form.gitRepoStatus === 'git'
								? { disabled: form.isUpdatingPinnedPath, onOpen: () => void form.worktreePicker.open() }
								: undefined,
					}}
				>
					{#snippet leading()}
						<ExecutorSelector
							{executors}
							executorId={form.executorId}
							service="agents"
							presentation="field"
							class="h-[42px] w-full sm:pointer-fine:h-[38px] @min-[32rem]/project-target:w-auto @min-[32rem]/project-target:max-w-44"
							onSelect={(executorId) => form.selectExecutor(executorId)}
						/>
					{/snippet}
					<ChatTagToggleButton
						active={form.chatTags.length > 0}
						onToggle={() => form.toggleTagInput()}
					/>
					{#if onCancel}
						<button
							type="button"
							onclick={() => controller.cancel()}
							class="px-3 py-2 text-sm border border-border rounded-lg hover:bg-muted/50 transition-colors"
							title={m.editor_actions_close()}
							aria-label={m.editor_actions_close()}
						>
							<X class="w-4 h-4 text-muted-foreground" aria-hidden="true" />
						</button>
					{/if}
				</ProjectPathField>

				<NewChatPinnedPaths {form} onPathSelected={() => composer.focus()} />

				<ChatTagEditor
					tags={form.chatTags}
					knownTags={allKnownTags}
					open={form.showTagInput}
					onAdd={(raw) => form.addTag(raw)}
					onRemove={(tag) => form.removeTag(tag)}
					onClose={() => (form.showTagInput = false)}
				/>

				{#if composer.conversationInput}
					<NewChatPreambleControls
						selection={form.preambles}
						nonblankPath={form.nonblankPath}
						validationStatus={form.validationStatus}
						onClear={() => form.preambles.setExplicit([])}
					/>
				{/if}

				{#if form.displayedError}
					<div role="status" class="flex items-center gap-2 text-sm text-destructive">
						<span>{form.displayedError}</span>
						{#if form.executorReady && !form.modelCatalogValidated && controller.catalog.error}
							<button
								type="button"
								class="text-foreground underline focus-visible:ring-2 focus-visible:ring-ring"
								disabled={catalogRetry.coolingDown}
								aria-busy={catalogBusy ? 'true' : undefined}
								onclick={() => catalogRetry.trigger(() => controller.retryCatalog())}
							>
								{catalogBusy ? m.common_retrying() : m.common_retry()}
							</button>
						{:else if form.scriptPermissions.limitsStatus === 'error'}
							<button
								type="button"
								class="text-foreground underline focus-visible:ring-2 focus-visible:ring-ring"
								onclick={() => form.scriptPermissions.retryLimits()}>{m.common_retry()}</button
							>
						{/if}
					</div>
				{:else if form.modelSelectionPending}
					<p role="status" class="text-sm text-muted-foreground">{m.chat_composer_loading_models()}</p>
				{/if}
			</div>

			<div
				data-slot="new-chat-composer"
				data-composer=""
				class="relative mt-3 border border-border rounded-lg [--composer-input-max-height:300px]"
				aria-busy={composer.transformPending}
			>
				<input
					bind:this={controller.imageInput}
					type="file"
					accept={controller.attachmentAccept}
					multiple
					disabled={composer.transformPending}
					class="hidden"
					onchange={(event) => controller.addPickedAttachments(event)}
				/>
				<ComposerInputSurface
					bind:textarea={composer.textarea}
					text={form.firstMessage}
					draft={composer.draft}
					disabled={false}
					busy={composer.transformPending}
					sourceReadOnly={composer.refinement.pending}
					visible={form.settingsLoaded}
					controller={composer.markdown}
					placeholder={form.placeholder}
					allowFileMentions={false}
					onComposerKeydown={(event) => controller.pressPromptKey(event)}
					onCompletionKeydown={() => false}
					onInput={(event) => composer.type(event)}
					onPaste={(event) => controller.paste(event)}
				/>

				<ComposerBottomBar
					{...toolbarSettings}
					modelControlsLeft={localSettings.modelControlsLeft}
					image={{
						supported: controller.canAttach,
						unavailableReason: m.chat_composer_image_attachments_unavailable(),
						onSelect: () => controller.pickAttachment(),
					}}
					onOpenSnippetPalette={() => void composer.markdown.openSnippets()}
					onOpenExpandedEditor={() => composer.openExpandedEditor()}
					onRefinePrompt={() => composer.refinePrompt()}
					canRefinePrompt={composer.refinement.canStart}
					isPromptRefinementPending={composer.refinement.pending}
					isPromptTransformPending={composer.transformPending}
					promptTransformStatus={composer.transformStatus}
					send={{
						enabled: form.canSubmit,
						title: m.chat_new_chat_start_session(),
						onSend: () => controller.submit(),
					}}
					side="bottom"
				/>

				<ComposerSnippetPalette
					open={composer.palette.isOpen}
					triggerPrefix={composer.snippetTrigger}
					onOpenChange={(nextOpen) => {
						if (!nextOpen) composer.palette.hide();
					}}
					initialQuery={composer.palette.initialQuery}
					interactionKey={composer.interactionKey}
					contextHint={form.nonblankPath ? null : m.snippets_palette_context_hint()}
					onInsert={(snippet, argumentsText) =>
						composer.expansion.insertFromPalette(composer.palette, snippet, argumentsText)}
					onCancelled={() => composer.cancelPaletteInsertion()}
					onReturnFocus={() => composer.focus()}
					onEditSnippets={() => composer.editSnippets()}
				/>
			</div>

			<ComposerAttachmentList
				files={form.attachedImages}
				previewUrls={form.attachmentPreviewUrls}
				disabled={composer.transformPending}
				class="mt-6 p-2 bg-muted/40 rounded-lg"
				onRemove={(index) => form.removeImage(index)}
			/>
		</div>

		{#if !form.settingsLoaded}
			<div class="absolute inset-0 flex items-center justify-center">
				<div
					role="status"
					aria-label={m.chat_new_chat_loading_defaults()}
					class="flex h-10 w-10 items-center justify-center rounded-full border border-border bg-muted/30 text-muted-foreground"
				>
					<Loader2 class="h-5 w-5 animate-spin" />
				</div>
			</div>
		{/if}
	</div>
</div>

{#if form.worktreePicker.isOpen}
	<GitWorktreePickerModal session={form.worktreePicker} description={form.firstMessage} />
{/if}

{#if composer.editor.open}
	{#snippet expandedEditorHeaderStatus()}
		<ComposerAttachmentBadge count={form.attachedImages.length} />
	{/snippet}
	<PromptEditorDialog
		title={m.chat_composer_expanded_editor_title()}
		editorLabel={m.chat_composer_expanded_editor_label()}
		text={form.firstMessage}
		selection={composer.editor.selection}
		focusRequestId={composer.editor.focusRequestId}
		readOnly={composer.transformPending}
		surfaceId={newChatSurfaceId}
		headerStatus={expandedEditorHeaderStatus}
		canRefinePrompt={composer.refinement.canStart}
		isPromptRefinementPending={composer.refinement.pending}
		onTextChange={(text) => composer.typeInExpandedEditor(text)}
		onSelectionChange={(selection) => composer.editor.updateSelection(selection)}
		onRefinePrompt={() => composer.refinement.handleAction()}
		onClose={() => void composer.closeExpandedEditor()}
	/>
{/if}
