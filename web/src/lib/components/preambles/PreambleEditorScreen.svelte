<script lang="ts">
	import Search from '@lucide/svelte/icons/search';
	import { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
	import {
		PREAMBLE_CONTENT_MAX_LENGTH,
		PREAMBLE_CHAT_ID_TOKEN,
		PREAMBLE_SCRIPT_MAX_BYTES,
	} from '$shared/preambles';
	import { onMount, onDestroy, untrack, tick } from 'svelte';
	import { Tabs } from 'bits-ui';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuSeparator,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import DirectoryBrowser from '$lib/components/project-paths/DirectoryBrowser.svelte';
	import ExecutorSelector from '$lib/components/shared/ExecutorSelector.svelte';
	import WorkflowSourceEditor from '$lib/components/workflows/WorkflowSourceEditor.svelte';
	import {
		sourceEditorSettings,
		WorkflowSourceView,
	} from '$lib/workflows/source/workflow-source-view.svelte.js';
	import { rendererThemeIdFor } from '$lib/theme/themes.js';
	import {
		getAppShell,
		getExecutors,
		getLocalSettings,
		getModelCatalog,
		getSidebarSearch,
		getThemeRuntime,
		getOptionalWorkspaceShortcuts,
	} from '$lib/context';
	import { RUNTIME_TEMPLATE_VARIABLES } from '$shared/template-tokens';
	import type { Preamble, PreambleDefinitionInput } from '$shared/preambles';
	import { canonicalLfText } from '$lib/workflows/source/workflow-source-offsets.js';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import Braces from '@lucide/svelte/icons/braces';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import CircleCheck from '@lucide/svelte/icons/circle-check';
	import Download from '@lucide/svelte/icons/download';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import FolderOpen from '@lucide/svelte/icons/folder-open';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import Plus from '@lucide/svelte/icons/plus';
	import RotateCcw from '@lucide/svelte/icons/rotate-ccw';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import Upload from '@lucide/svelte/icons/upload';
	import * as m from '$lib/paraglide/messages.js';
	import { PreambleFormState, ScriptCheck } from './preamble-form-state.svelte.js';
	import { isManualOnly } from './preamble-kind.js';
	import PreambleAutomaticFilters from './PreambleAutomaticFilters.svelte';
	import PreambleStoragePanel from './PreambleStoragePanel.svelte';

	let {
		preamble,
		textError,
		python,
		file,
		data,
		stale,
		disabled,
		restorable,
		onBack,
		onSave,
		onRestore,
		onOpenChat,
	}: {
		preamble: Preamble | null;
		textError?: string;
		python: boolean;
		file?: File;
		data?: boolean;
		stale: boolean;
		disabled: boolean;
		restorable: boolean;
		onBack: () => void;
		onSave: (definition: PreambleDefinitionInput) => Promise<Preamble | undefined>;
		onRestore: () => void;
		onOpenChat: (chatId: string) => void;
	} = $props();

	const appShell = getAppShell();
	const settings = getLocalSettings();
	const executors = getExecutors();
	const catalog = getModelCatalog();
	const search = getSidebarSearch();
	const theme = getThemeRuntime();
	const shortcuts = getOptionalWorkspaceShortcuts();
	const form = untrack(() => new PreambleFormState(preamble, python));
	const { buffer, isScript } = form;
	let storage = $state<ReturnType<typeof PreambleStoragePanel>>();
	export const hasChanges = () => form.hasChanges || Boolean(storage?.hasChanges());
	export const writing = () => form.saving || Boolean(storage?.writing());
	let backButton: HTMLButtonElement;
	const host = new CompositeRendererProvider();
	onMount(() => {
		void host.attach();
		backButton.focus();
		if (file) void readFile(file);
		return () => host.detach();
	});
	buffer.onChange(() => (form.error = null));
	const view = new WorkflowSourceView(buffer, {
		loadEditorRuntime: () => import('$lib/workflows/source/workflow-editor-runtime.js'),
		editorSettings: () => ({
			...sourceEditorSettings(settings, !isScript),
			editorThemeId: rendererThemeIdFor(theme.profile),
		}),
		onSave: () => void save(),
	});
	$effect(() => {
		void theme.profile;
		untrack(() => view.editor?.reconfigure());
	});
	onDestroy(() => view.dispose());

	const helpId = $props.id();
	const source = $derived(buffer.content);
	const check = $derived(isScript && !form.contentError ? new ScriptCheck(source) : null);
	const preview = $derived(check?.preview);
	$effect(() => {
		const current = check;
		const timer = setTimeout(() => void current?.run(), 350);
		return () => clearTimeout(timer);
	});

	let tab = $state(untrack(() => (data ? 'data' : 'source')));
	let input: HTMLInputElement;
	const TAB =
		'min-w-0 h-11 border-b-2 border-transparent px-1 text-xs font-medium text-muted-foreground hover:text-foreground data-[state=active]:border-primary data-[state=active]:text-foreground sm:px-2 sm:text-sm';
	const sourceChanged = $derived(
		preamble &&
			(form.title !== preamble.title ||
				buffer.dirty ||
				form.snippetShortName !== (preamble.snippetShortName ?? '')),
	);
	const blocked = $derived(disabled || stale || !form.canSave || !form.hasChanges);
	async function readFile(selected: File) {
		form.error = null;
		tab = 'source';
		if (selected.size > (isScript ? PREAMBLE_SCRIPT_MAX_BYTES : PREAMBLE_CONTENT_MAX_LENGTH * 3)) {
			form.error = isScript ? m.preambles_script_size_limit() : m.preambles_content_too_long();
			return;
		}
		form.readingFile = true;
		try {
			buffer.replaceContent(canonicalLfText(await selected.text()));
			if (isScript && !form.title.trim()) form.title = selected.name.replace(/\.py$/iu, '');
		} catch {
			form.error = m.preambles_file_error();
		} finally {
			form.readingFile = false;
		}
	}
	function editorShortcut(event: KeyboardEvent) {
		if (event.defaultPrevented || event.isComposing) return;
		const editor = view.editor;
		if (!editor) return;
		if (shortcuts?.matchesGlobalShortcut('editor-find', event)) {
			event.preventDefault();
			editor.run('find');
		} else if (shortcuts?.matchesGlobalShortcut('editor-replace', event)) {
			event.preventDefault();
			editor.run('replace');
		}
	}
	async function find() {
		tab = 'source';
		await tick();
		view.editor?.run('find');
	}
	async function save(): Promise<void> {
		if (blocked) return;
		const definition = form.buildDefinition();
		const text = buffer.content;
		form.saving = true;
		form.error = null;
		try {
			if (check && !(await check.run())) return;
			const saved = await onSave(definition);
			if (saved) form.reset(saved);
			buffer.markBaseline(text);
		} catch (error) {
			form.error = m.preambles_save_error({
				detail: error instanceof Error ? error.message : String(error),
			});
		} finally {
			form.saving = false;
		}
	}
	function download(): void {
		const link = document.createElement('a');
		link.href = URL.createObjectURL(
			new Blob([buffer.content], { type: isScript ? 'text/x-python' : 'text/markdown' }),
		);
		link.download = `${form.title.trim().replace(/[^a-z0-9_-]+/giu, '-') || 'preamble'}.${isScript ? 'py' : 'md'}`;
		link.click();
		setTimeout(() => URL.revokeObjectURL(link.href), 1000);
	}
	const agentOptions = $derived(
		catalog.getAgentMetadataList().map(({ id, label }) => ({ id, label })),
	);
	let pickerKey = $state<string | null>(null);
	let pickerFocusReturnTarget: HTMLElement | null = null;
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

	const importLabel = $derived(
		isScript ? m.preambles_script_import() : m.workflow_library_action_import(),
	);
	const actions = $derived([
		{ icon: Search, label: m.editor_command_find(), run: () => void find() },
		{
			icon: Upload,
			label: importLabel,
			run: () => input.click(),
			disabled: form.readingFile || form.saving,
		},
		{
			icon: Download,
			label: isScript ? m.preambles_script_export() : m.workflow_export(),
			run: download,
		},
	]);
	const error = $derived(
		form.error ??
			(stale ? m.preambles_edit_stale() : check?.problem) ??
			(form.hasChanges ? form.problem : textError),
	);
</script>

<Dialog.Header
	class="min-h-12 shrink-0 flex-row items-center gap-2 border-b py-2 ps-3 pe-12 sm:gap-4 sm:pe-20"
>
	<Dialog.Title class="sr-only"
		>{preamble ? m.preambles_edit_title() : m.preambles_add_title()}</Dialog.Title
	>
	<button
		bind:this={backButton}
		class="grid size-8 shrink-0 place-items-center rounded-md border hover:bg-muted"
		aria-label={m.preambles_back()}
		onclick={onBack}><ArrowLeft class="size-4" /></button
	>
	<input
		class="min-w-0 flex-1 rounded-md border bg-background px-2.5 py-1.5 text-base font-medium sm:max-w-md sm:pointer-fine:text-sm"
		id="preamble-title"
		aria-label={m.preambles_title_label()}
		placeholder={m.preambles_title_label()}
		disabled={form.saving}
		bind:value={form.title}
	/>
	<span class="hidden flex-1 text-xs text-muted-foreground sm:block"
		>{form.hasChanges ? m.canvas_unsaved() : preamble ? m.canvas_saved() : ''}</span
	>
	<Button size="sm" disabled={blocked} onclick={() => void save()}
		>{form.saving ? m.common_saving() : m.common_save()}</Button
	>
</Dialog.Header>

<Tabs.Root class="flex min-h-0 flex-1 flex-col" bind:value={tab}>
	<div class="flex shrink-0 items-center justify-between gap-1 border-b px-2 sm:px-4">
		<Tabs.List class="flex min-w-0 items-center gap-1 sm:gap-3" aria-label={m.preambles_title()}>
			<Tabs.Trigger value="source" class={TAB}>{m.workflow_editor_tab_editor()}</Tabs.Trigger>
			<Tabs.Trigger value="settings" class={TAB}>{m.sidebar_actions_settings()}</Tabs.Trigger>
			{#if isScript}
				<Tabs.Trigger value="groups" class={TAB}
					><span class="sm:hidden">{m.preambles_groups()}</span><span class="hidden sm:inline"
						>{m.preambles_script_preview()}</span
					></Tabs.Trigger
				>
				{#if preamble}<Tabs.Trigger value="data" class={TAB}
						><span class="sm:hidden">{m.preambles_data()}</span><span class="hidden sm:inline"
							>{m.preamble_storage_open()}</span
						></Tabs.Trigger
					>{/if}
			{/if}
		</Tabs.List>
		<input
			aria-label={importLabel}
			hidden
			type="file"
			accept={isScript ? '.py' : '.md,.txt'}
			bind:this={input}
			onchange={() => {
				const selected = input.files?.[0];
				input.value = '';
				if (selected) void readFile(selected);
			}}
		/>
		<div class="flex shrink-0 items-center gap-2 text-xs text-muted-foreground">
			{#if !isScript && tab === 'source'}
				<DropdownMenu>
					<DropdownMenuTrigger
						disabled={form.readingFile}
						class="p-1"
						aria-label={m.template_variable_insert()}><Braces class="size-4" /></DropdownMenuTrigger
					>
					<DropdownMenuContent align="end">
						{#each RUNTIME_TEMPLATE_VARIABLES as variable (variable)}
							<DropdownMenuItem onSelect={() => view.editor?.insertAtSelection(`{{${variable}}}`)}
								><code>{`{{${variable}}}`}</code></DropdownMenuItem
							>
						{/each}
					</DropdownMenuContent>
				</DropdownMenu>
			{/if}

			<div class="hidden items-center gap-3 sm:flex">
				{#each actions as action (action.label)}
					<button class="flex items-center gap-1" disabled={action.disabled} onclick={action.run}>
						<action.icon class="size-4" />{action.label}
					</button>
				{/each}
			</div>
			<DropdownMenu>
				<DropdownMenuTrigger
					class={restorable ? 'p-2' : 'p-2 sm:hidden'}
					aria-label={m.sidebar_actions_more()}><Ellipsis class="size-4" /></DropdownMenuTrigger
				>
				<DropdownMenuContent align="end">
					{#each actions as action (action.label)}
						<DropdownMenuItem class="sm:hidden" disabled={action.disabled} onSelect={action.run}>
							{action.label}
						</DropdownMenuItem>
					{/each}
					{#if restorable}<DropdownMenuSeparator class="sm:hidden" /><DropdownMenuItem
							disabled={disabled || stale}
							onSelect={onRestore}
							><RotateCcw class="size-4" />{m.preambles_restore_built_in()}</DropdownMenuItem
						>{/if}
				</DropdownMenuContent></DropdownMenu
			>
		</div>
	</div>
	<Tabs.Content
		value="source"
		onkeydown={editorShortcut}
		class="min-h-0 flex-1"
		inert={form.readingFile}
	>
		<WorkflowSourceEditor
			{view}
			{host}
			primary
			describedBy={isScript ? undefined : helpId}
			wrapNarrow
			label={isScript ? m.preambles_script_python() : m.preambles_content_label()}
		/>
	</Tabs.Content>
	<Tabs.Content
		value="settings"
		class="min-h-0 flex-1 overflow-y-auto px-4 py-5"
		data-slot="preambles-scroll-body"
	>
		<fieldset class="mx-auto max-w-2xl space-y-5" disabled={form.saving}>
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
							{@const basePath =
								executorId === 'local'
									? appShell.projectBasePath
									: (executors.get(executorId)?.projectBasePath ?? '')}
							<div class="relative space-y-2 rounded-md border border-border p-3">
								<ExecutorSelector
									{executors}
									{executorId}
									service="agents"
									presentation="field"
									onSelect={(next) => {
										rule.executorId = next;
										closePathPicker();
									}}
								/>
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
										onSelect={(projectPath) => {
											if ((rule.executorId ?? 'local') === executorId)
												rule.projectPath = projectPath;
										}}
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

			{#if !isManualOnly(preamble)}
				<div class="flex items-center justify-between gap-3 border-t pt-4">
					<label class="text-sm font-medium" for="preamble-enabled"
						>{m.preambles_default_include_label()}</label
					>
					<Switch id="preamble-enabled" bind:checked={form.enabled} />
				</div>
				{#if form.enabled}
					<PreambleAutomaticFilters
						agents={agentOptions}
						{form}
						knownTags={search.allKnownTags}
						allowDirectChats={settings.allowDirectChats}
					/>
				{/if}{/if}
			{#if !isScript}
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
						{m.preambles_snippet_short_name_help({
							name: form.snippetShortName || 'review',
							trigger: settings.snippetTrigger,
						})}
					</p>
					<p id="preamble-snippet-short-name-error" class="min-h-4 text-xs text-destructive">
						{form.snippetShortNameError ?? ''}
					</p>
				</div>
			{/if}
		</fieldset></Tabs.Content
	>
	{#if isScript}
		<Tabs.Content value="groups" class="min-h-0 flex-1 overflow-y-auto px-5 py-5">
			{#if preview}<section class="mx-auto max-w-3xl">
					<h2 class="font-semibold">{preview.name} {preview.version ?? ''}</h2>
					<p class="mb-4 text-sm text-muted-foreground">{preview.description ?? ''}</p>
					{#each Object.entries(preview.groups) as [name, group] (name)}
						<details class="border-t py-3" open={name === 'default'}>
							<summary class="text-sm font-medium">{name}</summary>
							<p class="my-3 text-sm whitespace-pre-wrap">{group.guidance}</p>
							<pre class="text-xs break-words whitespace-pre-wrap">{group.signatures.join(
									'\n',
								)}</pre>
						</details>
					{/each}
				</section>{/if}
		</Tabs.Content>
		{#if preamble}
			<Tabs.Content value="data" class="min-h-0 flex-1">
				{#if tab === 'data' || storage}<PreambleStoragePanel
						bind:this={storage}
						{preamble}
						{onOpenChat}
					/>{/if}
			</Tabs.Content>
		{/if}
	{/if}
</Tabs.Root>
<footer
	class="flex max-h-[25%] shrink-0 flex-wrap items-center gap-x-4 gap-y-1 overflow-auto border-t px-4 py-2 text-xs text-muted-foreground"
>
	{#if error}<span role="alert" class="flex min-w-0 gap-2 break-words text-destructive"
			><CircleAlert class="size-4 shrink-0" />{error}</span
		>
	{:else if check?.checking}<span role="status" class="flex gap-2"
			><LoaderCircle class="size-4 animate-spin" />{m.settings_gh_status_checking()}</span
		>
	{:else if preview}<span role="status" class="flex gap-2"
			><CircleCheck class="size-4 text-status-success-foreground" />{m.preambles_valid()}</span
		>
	{/if}
	{#if !isScript}<span id={helpId} class:sr-only={!!error}
			>{m.preambles_content_chat_id_help({ token: PREAMBLE_CHAT_ID_TOKEN })}</span
		>{/if}
	{#if preamble?.builtIn}<span class="sm:ms-auto"
			>{sourceChanged
				? m.preambles_becomes_yours()
				: isScript
					? m.preambles_updates()
					: m.preambles_text_updates()}</span
		>
	{:else if isScript}<span>{m.preambles_script_warning()}</span>{/if}
</footer>
