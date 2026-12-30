<script lang="ts">
	import { tick, untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch';
	import ConfirmDialog from '$lib/components/shared/ConfirmDialog.svelte';
	import DirectoryBrowser from '$lib/components/project-paths/DirectoryBrowser.svelte';
	import ExecutorSelector from '$lib/components/shared/ExecutorSelector.svelte';
	import PromptEditorDialog from '$lib/components/prompt-editor/PromptEditorDialog.svelte';
	import PromptTextField from '$lib/components/prompt-editor/PromptTextField.svelte';
	import TemplateVariableMenu from '$lib/components/prompt-editor/TemplateVariableMenu.svelte';
	import { RUNTIME_TEMPLATE_VARIABLES } from '$shared/template-tokens';
	import { PromptEditorDialogState } from '$lib/prompt-editor/prompt-editor-dialog-state.svelte.js';
	import {
		promptEditorSelectionFromTextarea,
		restorePromptEditorSelection,
		type PromptEditorSelection,
	} from '$lib/prompt-editor/prompt-editor-selection.js';
	import { getAppShell, getLocalSettings, getModelCatalog, getSidebarSearch, getExecutors } from '$lib/context';
	import {
		PREAMBLE_CHAT_ID_TOKEN,
		PREAMBLE_SCRIPT_MAX_BYTES,
		type Preamble,
		type PreambleDefinitionInput,
	} from '$shared/preambles';
	import Database from '@lucide/svelte/icons/database';
	import FolderOpen from '@lucide/svelte/icons/folder-open';
	import Plus from '@lucide/svelte/icons/plus';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import * as m from '$lib/paraglide/messages.js';
	import { previewScriptPreamble } from '$lib/api/preambles.js';
	import { PreambleFormState } from './preamble-form-state.svelte.js';
	import PreambleAutomaticFilters from './PreambleAutomaticFilters.svelte';
	import PreambleStorageDialog from './PreambleStorageDialog.svelte';

	interface Props {
		open: boolean;
		preamble: Preamble | null;
		isStale: boolean;
		disabled?: boolean;
		onSave: (definition: PreambleDefinitionInput) => Promise<void>;
		onOpenChat: (chatId: string) => void;
		onClose: () => void;
	}

	let { open, preamble, isStale, disabled = false, onSave, onOpenChat, onClose }: Props = $props();
	const appShell = getAppShell();
	const localSettings = getLocalSettings();
	const modelCatalog = getModelCatalog();
	const executors = getExecutors();
	const sidebarSearch = getSidebarSearch();
	const form = new PreambleFormState();
	const agentOptions = $derived(
		modelCatalog.getAgentMetadataList().map(({ id, label }) => ({ id, label })),
	);
	let pickerKey = $state<string | null>(null);
	let pickerFocusReturnTarget: HTMLElement | null = null;
	let contentTextarea = $state<HTMLTextAreaElement | null>(null);
	const contentEditor = new PromptEditorDialogState();
	let storageOpen = $state(false);
	let chatToOpen = $state<string | null>(null);

	let editorGeneration = $state(0);
	let fileRequest = 0;
	let pythonDraft = '';
	let markdownEnabled = true;

	function chooseMarkdown(): void {
		pythonDraft = form.script ?? '';
		form.script = undefined;
		form.enabled = markdownEnabled;
	}

	function choosePython(): void {
		markdownEnabled = form.enabled;
		form.importScript(pythonDraft, '');
	}

	async function readScript(input: HTMLInputElement): Promise<void> {
		const file = input.files?.[0];
		if (!file) return;
		input.value = '';
		if (file.size > PREAMBLE_SCRIPT_MAX_BYTES) {
			form.error = m.preambles_script_size_limit();
			return;
		}
		const request = ++fileRequest;
		form.readingFile = true;
		form.error = null;
		try {
			const source = await file.text();
			if (!open || request !== fileRequest) return;
			form.importScript(source, file.name);
			editorGeneration++;
		} catch {
			if (request === fileRequest) form.error = m.preambles_script_file_error();
		} finally {
			if (request === fileRequest) form.readingFile = false;
		}
	}

	$effect(() => {
		fileRequest++;
		if (!open) return;
		pythonDraft = '';
		markdownEnabled = true;
		const opened = preamble;
		untrack(() => form.reset(opened));
		pickerKey = null;
		pickerFocusReturnTarget = null;
		contentEditor.close();
	});

	function errorDetail(error: unknown): string {
		return error instanceof Error ? error.message : String(error);
	}

	async function save(): Promise<void> {
		if (isStale || disabled) return;
		const definition = form.buildDefinition();
		if (!definition || form.saving) return;
		form.saving = true;
		form.error = null;
		try {
			if (definition.script !== undefined) await previewScriptPreamble(definition.script);
			await onSave(definition);
			onClose();
		} catch (error) {
			form.error = m.preambles_save_error({ detail: errorDetail(error) });
		} finally {
			form.saving = false;
		}
	}

	function closeForm(): void {
		if (form.saving) return;
		pickerKey = null;
		pickerFocusReturnTarget = null;
		contentEditor.close();
		onClose();
	}

	function leaveForChat(chatId: string): void {
		if (form.hasChanges) chatToOpen = chatId;
		else onOpenChat(chatId);
	}

	function openPathPicker(key: string): void {
		pickerFocusReturnTarget =
			document.activeElement instanceof HTMLElement ? document.activeElement : null;
		pickerKey = key;
	}

	function closePathPicker(): void {
		pickerKey = null;
		const focusTarget = pickerFocusReturnTarget;
		pickerFocusReturnTarget = null;
		queueMicrotask(() => focusTarget?.focus({ preventScroll: true }));
	}

	function addPath(): void {
		form.scopeType = 'project-paths';
		const key = form.addPath(appShell.projectBasePath);
		if (key) openPathPicker(key);
	}

	function openExpandedEditor(): void {
		if (form.saving || !contentTextarea) return;
		const selection = promptEditorSelectionFromTextarea(contentTextarea);
		contentTextarea.focus({ preventScroll: true });
		contentEditor.show(selection);
	}

	async function closeExpandedEditor(): Promise<void> {
		const selection = contentEditor.selection;
		contentEditor.close();
		await tick();
		if (!open || !contentTextarea) return;
		restorePromptEditorSelection(contentTextarea, selection);
		contentTextarea.focus({ preventScroll: true });
	}

	function handleExpandedTextChange(text: string): void {
		if (open && form.content !== text) form.content = text;
	}

	function handleExpandedSelectionChange(selection: PromptEditorSelection): void {
		contentEditor.updateSelection(selection);
	}

	function handleFormKeyDown(event: KeyboardEvent): void {
		if (event.isComposing || event.keyCode === 229) return;
		if (event.key !== 'Enter' || (!event.ctrlKey && !event.metaKey)) return;
		event.preventDefault();
		void save();
	}
</script>

<Dialog.Root {open} requestClose={closeForm}>
	<Dialog.Content
		layout="sheet"
		class="sm:pointer-fine:top-[50%] sm:pointer-fine:h-[min(48rem,calc(var(--app-height)-2rem))] sm:pointer-fine:max-h-[48rem] sm:pointer-fine:w-[calc(var(--app-width,100%)-2rem)] sm:pointer-fine:max-w-3xl sm:pointer-fine:rounded-lg sm:pointer-fine:border"
		showCloseButton={false}
	>
		<Dialog.Header class="shrink-0 border-b border-border bg-background px-5 py-4 sm:px-6">
			<Dialog.Title>
				{preamble ? m.preambles_edit_title() : m.preambles_add_title()}
			</Dialog.Title>
			<Dialog.Description>{m.preambles_form_description()}</Dialog.Description>
		</Dialog.Header>

		<div
			data-slot="preambles-scroll-body"
			class="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-5 sm:px-6"
			inert={form.saving}
			aria-busy={form.saving}
		>
			<div class="flex items-center justify-between gap-4 rounded-md border border-border p-3">
				<div class="min-w-0">
					<label for="preamble-enabled" class="text-sm font-medium text-foreground">
						{m.preambles_default_include_label()}
					</label>
					<p class="text-xs text-muted-foreground">{m.preambles_default_include_description()}</p>
				</div>
				<Switch id="preamble-enabled" bind:checked={form.enabled} disabled={form.saving} />
			</div>

			<div class="space-y-1.5">
				<label for="preamble-title" class="text-sm font-medium text-foreground">
					{m.preambles_title_label()}
				</label>
				<input
					id="preamble-title"
					type="text"
					bind:value={form.title}
					autocomplete="off"
					aria-invalid={Boolean(form.titleError)}
					aria-describedby="preamble-title-error"
					class="h-10 w-full rounded-md border border-input bg-background px-3 text-base outline-none focus-visible:ring-2 focus-visible:ring-ring sm:pointer-fine:text-sm"
				/>
				<p id="preamble-title-error" class="min-h-4 text-xs text-destructive">
					{form.titleError ?? ''}
				</p>
			</div>

			{#if !preamble}
				<div class="flex gap-4 text-sm">
					<label><input type="radio" name="format" checked={form.script === undefined}
						disabled={form.saving || form.readingFile}
						onchange={chooseMarkdown} />
						{m.preambles_script_markdown()}</label>
					<label><input type="radio" name="format" checked={form.script !== undefined}
						disabled={form.saving}
						onchange={choosePython} />
						{m.preambles_script_python()}</label>
				</div>
			{/if}
			{#if form.script === undefined}
				<div class="space-y-1.5">
					<label for="preamble-snippet-short-name" class="text-sm font-medium text-foreground">
						{m.preambles_snippet_short_name_label()}
					</label>
					<input
						id="preamble-snippet-short-name"
						type="text"
						bind:value={form.snippetShortName}
						autocomplete="off"
						placeholder={m.preambles_snippet_short_name_placeholder()}
						aria-invalid={Boolean(form.snippetShortNameError)}
						aria-describedby="preamble-snippet-short-name-help preamble-snippet-short-name-error"
						class="h-10 w-full rounded-md border border-input bg-background px-3 text-base outline-none focus-visible:ring-2 focus-visible:ring-ring sm:pointer-fine:text-sm"
					/>
					<p id="preamble-snippet-short-name-help" class="text-xs text-muted-foreground">
						{m.preambles_snippet_short_name_help()}
					</p>
					<p id="preamble-snippet-short-name-error" class="min-h-4 text-xs text-destructive">
						{form.snippetShortNameError ?? ''}
					</p>
				</div>
			{/if}

			<fieldset
				class="space-y-3"
				aria-describedby={form.scopeGroupError ? 'preamble-scope-error' : undefined}
			>
				<legend class="text-sm font-medium text-foreground">{m.preambles_scope_label()}</legend>
				<div class="grid gap-2 sm:grid-cols-2">
					<label class="flex cursor-pointer gap-3 rounded-md border border-border p-3">
						<input type="radio" name="preamble-scope" value="global" bind:group={form.scopeType} />
						<span>
							<span class="block text-sm font-medium">{m.preambles_scope_global()}</span>
							<span class="block text-xs text-muted-foreground">
								{m.preambles_scope_global_description()}
							</span>
						</span>
					</label>
					<label class="flex cursor-pointer gap-3 rounded-md border border-border p-3">
						<input
							type="radio"
							name="preamble-scope"
							value="project-paths"
							bind:group={form.scopeType}
						/>
						<span>
							<span class="block text-sm font-medium">{m.preambles_scope_projects()}</span>
							<span class="block text-xs text-muted-foreground">
								{m.preambles_scope_projects_description()}
							</span>
						</span>
					</label>
				</div>

				{#if form.scopeType === 'project-paths'}
					<div class="space-y-3">
						{#each form.pathRules as rule (rule.key)}
							{@const pathError = form.pathRuleError(rule.key)}
							{@const executorId = rule.executorId ?? 'local'}
							{@const basePath = executorId === 'local' ? appShell.projectBasePath : executors.get(executorId)?.projectBasePath ?? ''}
							<div class="relative space-y-2 rounded-md border border-border p-3">
								<ExecutorSelector executors={executors} {executorId} service="agents" presentation="field"
									onSelect={(next) => { rule.executorId = next; closePathPicker(); }} />
								<div class="flex min-w-0 gap-2">
									<input
										type="text"
										bind:value={rule.projectPath}
										aria-label={m.preambles_project_path_label()}
										aria-invalid={Boolean(pathError)}
										aria-describedby={pathError ? `preamble-path-error-${rule.key}` : undefined}
										class="h-10 min-w-0 flex-1 rounded-md border border-input bg-background px-3 text-base outline-none focus-visible:ring-2 focus-visible:ring-ring sm:pointer-fine:text-sm"
									/>
									<Button
										type="button"
										variant="secondary"
										size="icon"
										onclick={() => {
											if (pickerKey === rule.key) closePathPicker();
											else openPathPicker(rule.key);
										}}
										aria-label={m.preambles_browse_path()}
										disabled={!executors.filesAvailable(executorId)}
										title={m.preambles_browse_path()}
									>
										<FolderOpen class="h-4 w-4" />
									</Button>
									<Button
										type="button"
										variant="ghost"
										size="icon"
										onclick={() => form.removePath(rule.key)}
										aria-label={m.preambles_remove_path()}
										title={m.preambles_remove_path()}
									>
										<Trash2 class="h-4 w-4" />
									</Button>
								</div>
								<label class="flex items-center gap-2 text-sm">
									<input type="checkbox" bind:checked={rule.includeNested} />
									{m.preambles_apply_nested()}
								</label>
								<p id={`preamble-path-error-${rule.key}`} class="min-h-4 text-xs text-destructive">
									{pathError ?? ''}
								</p>
								{#if pickerKey === rule.key && executors.filesAvailable(executorId)}
									<DirectoryBrowser
										{executorId}
										executorContextKey={executors.pathContextKey(executorId)}
										currentPath={rule.projectPath || basePath}
										{basePath}
										onSelect={(projectPath) => { if ((rule.executorId ?? 'local') === executorId) form.setPath(rule.key, projectPath); }}
										onClose={closePathPicker}
										isMobile={appShell.isMobile}
									/>
								{/if}
							</div>
						{/each}
						<Button type="button" variant="secondary" onclick={addPath} disabled={!form.canAddPath}>
							<Plus class="mr-2 h-4 w-4" />
							{m.preambles_add_path()}
						</Button>
						<p id="preamble-scope-error" class="min-h-4 text-xs text-destructive">
							{form.scopeGroupError ?? ''}
						</p>
					</div>
				{/if}
			</fieldset>

			<PreambleAutomaticFilters
				agents={agentOptions}
				selectedAgentIds={form.agentIds}
				tags={form.tagFilterTags}
				tagMatchMode={form.tagFilterMode}
				knownTags={sidebarSearch.allKnownTags}
				allowDirectChats={localSettings.allowDirectChats}
				disabled={form.saving}
				onToggleAgent={(agentId) => form.toggleAgent(agentId)}
				onAddTag={(tag) => form.addTag(tag)}
				onRemoveTag={(tag) => form.removeTag(tag)}
				onTagMatchModeChange={(mode) => (form.tagFilterMode = mode)}
			/>

			{#if preamble && preamble.script !== undefined}
				<Button variant="secondary" onclick={() => (storageOpen = true)}>
					<Database class="mr-2 h-4 w-4" />
					{m.preamble_storage_open()}
				</Button>
			{/if}
			{#if form.script !== undefined}
				<label class="grid gap-1 text-sm">
					{m.preambles_script_import()}
					<input type="file" accept=".py" disabled={form.readingFile || form.saving}
						onchange={(event) => void readScript(event.currentTarget)} />
				</label>
				{#key editorGeneration}
					{#await import('./ScriptPreambleEditor.svelte')}
						{m.preambles_loading()}
					{:then module}
						<module.default {form} />
					{:catch}
						<p role="alert">{m.preambles_load_error()}</p>
					{/await}
				{/key}
			{:else}
				<div class="space-y-1.5">
					<div class="flex items-center justify-between gap-2">
						<label for="preamble-content" class="text-sm font-medium text-foreground">
							{m.preambles_content_label()}
						</label>
						<TemplateVariableMenu variables={RUNTIME_TEMPLATE_VARIABLES} getInput={() => contentTextarea}
							onInsert={(value) => (form.content = value)} disabled={form.saving} />
					</div>
					<PromptTextField
						id="preamble-content"
						bind:ref={contentTextarea}
						bind:value={form.content}
						onkeydown={handleFormKeyDown}
						rows={3}
						placeholder={m.preambles_content_placeholder()}
						invalid={Boolean(form.contentError)}
						readOnly={false}
						describedBy="preamble-content-help preamble-content-error"
						textareaClass="font-mono"
						canExpand={!form.saving}
						expandLabel={m.preambles_expand_editor()}
						canRefinePrompt={false}
						isPromptRefinementPending={false}
						onExpand={openExpandedEditor}
						onRefinePrompt={() => {}}
					/>
					<p id="preamble-content-help" class="text-xs text-muted-foreground">
						{m.preambles_content_chat_id_help({ token: PREAMBLE_CHAT_ID_TOKEN })}
					</p>
					<p id="preamble-content-error" class="min-h-4 text-xs text-destructive">
						{form.contentError ?? ''}
					</p>
				</div>
			{/if}

			{#if isStale}
				<p role="alert" class="rounded-md bg-destructive/10 px-3 py-2 text-sm text-destructive">
					{m.preambles_edit_stale()}
				</p>
			{/if}
			{#if form.error}
				<p role="alert" class="rounded-md bg-destructive/10 px-3 py-2 text-sm text-destructive">
					{form.error}
				</p>
			{/if}
		</div>

		<Dialog.Footer class="shrink-0 border-t border-border bg-background px-5 py-4 sm:px-6">
			<Button variant="secondary" onclick={closeForm} disabled={form.saving}>
				{m.preambles_cancel()}
			</Button>
			<Button onclick={() => void save()} disabled={!form.canSave || isStale || disabled}>
				{form.saving ? m.preambles_saving() : m.preambles_save()}
			</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>

{#if open && preamble && storageOpen}
	<PreambleStorageDialog
		{preamble}
		onOpenChat={leaveForChat}
		onClose={() => (storageOpen = false)}
	/>
{/if}
{#if chatToOpen}
	{@const chatId = chatToOpen}
	<ConfirmDialog
		open
		compact
		title={m.preambles_discard_title()}
		description={m.preambles_discard_description()}
		cancelLabel={m.preambles_cancel()}
		cancelVariant="secondary"
		confirmLabel={m.preambles_discard_and_open_chat()}
		onConfirm={() => onOpenChat(chatId)}
		onCancel={() => (chatToOpen = null)}
	/>
{/if}

{#if open && contentEditor.open}
	<PromptEditorDialog
		title={m.preambles_editor_title()}
		editorLabel={m.preambles_content_label()}
		text={form.content}
		selection={contentEditor.selection}
		focusRequestId={contentEditor.focusRequestId}
		readOnly={false}
		canRefinePrompt={false}
		isPromptRefinementPending={false}
		onTextChange={handleExpandedTextChange}
		onSelectionChange={handleExpandedSelectionChange}
		onRefinePrompt={() => {}}
		onClose={() => void closeExpandedEditor()}
	/>
{/if}
