<script lang="ts">

	import RetryButton from '$lib/components/shared/RetryButton.svelte';
	import { newChatPathFeedback, getOptionalWsLastConnectedAt } from '$lib/chat/new-chat/new-chat-path-recovery.svelte.js';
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
	import type { SnippetTrigger } from '$lib/chat/composer/snippet-trigger.js';
	import AttachedPreambleChips from '../composer/AttachedPreambleChips.svelte';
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
	const appShell = getAppShell();
	const controller = new NewChatFormController({
		getWsLastConnectedAt: getOptionalWsLastConnectedAt(),
		localSettings,
		appShell,
		modelCatalog: rootModelCatalog,
		executors,
		remoteSettings,
		sessions,
		notifications: getNotifications(),
		preambles: getPreambles(),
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
	onDestroy(() => {
		controller.dispose();
	});
	const { composer, form } = controller;
	let preamblePickerOpen = $state(false);
	let paletteReturn: { trigger: SnippetTrigger | null; caret?: number } = { trigger: null };

	function openThisChatFromPalette(): void {
		const trigger = composer.palette.trigger;
		paletteReturn = { trigger, caret: trigger?.end ?? composer.textarea?.selectionStart };
		composer.palette.dismiss();
		preamblePickerOpen = true;
	}

	function handlePreamblePickerSettled(applied: boolean): void {
		const { trigger, caret } = paletteReturn;
		paletteReturn = { trigger: null };
		void composer.finishPaletteSelection(applied, trigger, caret);
	}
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
					feedback={newChatPathFeedback(form)}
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
						bind:pickerOpen={preamblePickerOpen}
						onPickerSettled={handlePreamblePickerSettled}
						onClear={() => form.preambles.setExplicit([])}
					/>
					{#if form.preambles.previewError}
						<p class="mt-1 text-xs text-destructive" data-slot="new-chat-preambles-error">
							{form.preambles.previewError}
						</p>
					{/if}
				{/if}

				{#if form.displayedError}
					<div role="status" class="flex items-center gap-2 text-sm text-destructive">
						<span>{form.displayedError}</span>
						{#if form.executorReady && !form.modelCatalogValidated && controller.catalog.error}
							<RetryButton
								class="text-foreground underline"
								retrying={controller.catalog.isRefreshing && controller.catalog.error !== null}
								resetKey={form.executorId}
								onRetry={() => controller.retryCatalog()}
							/>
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
				<AttachedPreambleChips
					preambles={composer.attachedScripts}
					onRemove={(id) => {
						composer.detachScript(id);
						composer.focus();
					}}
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
					snippetPaletteOnlyPrompts={!composer.conversationInput}
					onOpenExpandedEditor={() => composer.openExpandedEditor()}
					onRefinePrompt={() => composer.refinePrompt()}
					canRefinePrompt={composer.refinement.canStart}
					isPromptRefinementPending={composer.refinement.pending}
					isPromptTransformPending={composer.transformPending}
					promptTransformStatus={composer.transformStatus}
					send={{
						enabled: controller.sendEnabled,
						title: m.chat_new_chat_start_session(),
						onSend: () => controller.submit(),
					}}
					side="bottom"
				/>

				<ComposerSnippetPalette
					open={composer.palette.isOpen}
					onOpenChange={(nextOpen) => {
						if (nextOpen) return composer.palette.reopen();
						composer.palette.hide();
						composer.expansion.cancelRequest();
					}}
					initialQuery={composer.palette.initialQuery}
					words={composer.palette.trigger?.words}
					interactionKey={composer.interactionKey}
					contextHint={form.nonblankPath ? null : m.snippets_palette_context_hint()}
					onlyPrompts={!composer.conversationInput}
					thisChatCount={composer.selectionCount}
					scriptAttach={composer.scriptAttach}
					onThisChat={composer.conversationInput ? openThisChatFromPalette : undefined}
					onInsert={(item, argumentsText) =>
						composer.expansion.insertFromPalette(composer.palette, item, argumentsText)}
					onCancelled={() => composer.cancelPaletteInsertion()}
					onReturnFocus={() => composer.focus()}
					onOpenLibrary={() => {
						composer.palette.dismiss();
						appShell.openPreambles(() => composer.focus());
					}}
					onEditItem={(item) => {
						composer.palette.dismiss();
						appShell.openPreambles(() => composer.focus(), item.id);
					}}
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
