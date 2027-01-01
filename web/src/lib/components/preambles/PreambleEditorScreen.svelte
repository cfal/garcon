<script lang="ts">
	import { ApiError } from '$lib/api/client.js';
	import { DraftRefinementController } from '$lib/prompt-editor/draft-refinement-controller.js';
	import { SNIPPET_TEMPLATE_VARIABLES, SNIPPET_TEMPLATE_MAX_LENGTH } from '$shared/snippets';
	import Sparkles from '@lucide/svelte/icons/sparkles';
	import Square from '@lucide/svelte/icons/square';
	import Search from '@lucide/svelte/icons/search';
	import { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
	import {
		PREAMBLE_ERROR_CODES,
		PREAMBLE_FILE_CONTEXT_SEPARATOR,
		PREAMBLE_CONTENT_MAX_LENGTH,
		PREAMBLE_CHAT_ID_TOKEN,
		PREAMBLE_SCRIPT_MAX_BYTES,
		type Preamble,
		type PreambleDefinitionInput,
	} from '$shared/preambles';
	import { onMount, onDestroy, untrack, tick } from 'svelte';
	import { Tabs } from 'bits-ui';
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
	import { sourceEditorSettings } from '$lib/files/editor/preference-definitions.js';
	import { WorkflowSourceView } from '$lib/workflows/source/workflow-source-view.svelte.js';
	import { rendererThemeIdFor } from '$lib/theme/themes.js';
	import {
		getAppShell,
		getTransientLayers,
		getNotifications,
		getExecutors,
		getLocalSettings,
		getModelCatalog,
		getPreambles,
		getSidebarSearch,
		getThemeRuntime,
	} from '$lib/context';
	import { canonicalLfText } from '$lib/workflows/source/workflow-source-offsets.js';
	import EditorSettingsMenu from '$lib/components/files/EditorSettingsMenu.svelte';
	import LibraryEditorHeader from '../shared/LibraryEditorHeader.svelte';
	import TemplateVariableMenu from '$lib/components/prompt-editor/TemplateVariableMenu.svelte';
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
	import { isManualOnly } from '$lib/preambles/preamble-filter.js';
	import { downloadPreamble } from './preamble-kind.js';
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
		readOnlyReason,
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
		readOnlyReason?: string;
		restorable: boolean;
		onBack: () => void;
		onSave: (
			definition: PreambleDefinitionInput,
			id: string | undefined,
		) => Promise<Preamble | undefined>;
		onRestore: () => void;
		onOpenChat: (chatId: string) => void;
	} = $props();

	const readOnly = $derived(readOnlyReason !== undefined);
	const appShell = getAppShell();
	const settings = getLocalSettings();
	const executors = getExecutors();
	const catalog = getModelCatalog();
	const search = getSidebarSearch();
	const theme = getThemeRuntime();
	const library = getPreambles();
	const form = untrack(
		() =>
			new PreambleFormState(
				preamble,
				python,
				(name) =>
					library.snapshot?.preambles.some(
						(entry) => entry.id !== preamble?.id && entry.snippetShortName === name,
					) ?? false,
			),
	);
	const { buffer, isScript } = form;
	let storage = $state<ReturnType<typeof PreambleStoragePanel>>();
	let textbox = $state<HTMLElement | null>(null);
	export const hasChanges = () => form.hasChanges || Boolean(storage?.hasChanges());
	export const writing = () => form.saving || Boolean(storage?.writing());
	const host = new CompositeRendererProvider();
	onMount(() => {
		void host.attach();
		if (file) void readFile(file);
		return () => host.detach();
	});
	buffer.onChange(() => (form.error = null));
	$effect(() => {
		void form.settingsKey;
		form.error = null;
	});
	const view = new WorkflowSourceView(buffer, {
		loadEditorRuntime: () => import('$lib/workflows/source/workflow-editor-runtime.js'),
		editorSettings: () => ({
			...sourceEditorSettings(settings, !isScript),
			editorThemeId: rendererThemeIdFor(theme.profile),
		}),
		onSave: () => void save(),
		text: isScript ? undefined : {},
	});
	const refinement = new DraftRefinementController({
		notifications: getNotifications(),
		transientLayers: getTransientLayers(),
		layer: 'snippet-template-refinement',
		target: 'snippet-template',
		maxLength: Math.min(SNIPPET_TEMPLATE_MAX_LENGTH, PREAMBLE_CONTENT_MAX_LENGTH),
		get startBlocked() {
			return isScript || form.readingFile || form.saving || !textbox || disabled;
		},
		get text() {
			return buffer.content;
		},
		read: () => buffer.bufferVersion,
		isCurrent: () => true,
		changed: (version, draft) => version !== buffer.bufferVersion || draft !== buffer.content,
		write: (_, text) => buffer.replaceContent(canonicalLfText(text)),
		focus: () => {
			if (tab === 'source') view.editor?.focus();
			return null;
		},
	});
	$effect(() => {
		buffer.readOnly = readOnly || refinement.pending;
		view.editor?.reconfigure();
	});
	onDestroy(() => {
		refinement.destroy();
		view.dispose();
	});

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
	const sourceChanged = $derived(preamble && (form.title !== preamble.title || buffer.dirty));
	const shortNameHelp = $derived(
		form.snippetShortName
			? m.preambles_snippet_short_name_help({
					name: form.snippetShortName,
					trigger: settings.snippetTrigger,
				})
			: m.preambles_alias_empty({ trigger: settings.snippetTrigger }),
	);
	const blocked = $derived(
		disabled || stale || refinement.pending || !form.canSave || !form.hasChanges,
	);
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
			if (!form.title.trim()) form.title = selected.name.replace(/\.(py|md|txt)$/iu, '');
		} catch {
			form.error = m.preambles_file_error();
		} finally {
			form.readingFile = false;
		}
	}
	async function find() {
		tab = 'source';
		await tick();
		view.editor?.run('find');
	}
	function saveOnEnter(event: KeyboardEvent) {
		if (event.isComposing || event.keyCode === 229) return;
		if (event.key !== 'Enter' || (!event.ctrlKey && !event.metaKey)) return;
		event.preventDefault();
		void save();
	}

	async function save(): Promise<void> {
		if (blocked || (form.enabled && !form.addTag())) return;
		const definition = form.buildDefinition();
		const text = buffer.content;
		form.saving = true;
		form.error = null;
		try {
			if (check && !(await check.run())) return;
			const saved = await onSave(definition, form.id);
			if (saved) {
				form.reset(saved);
				if (isManualOnly(saved)) tab = 'source';
			}
			buffer.markBaseline(text);
		} catch (error) {
			form.error =
				error instanceof ApiError && error.errorCode === PREAMBLE_ERROR_CODES.snippetNameConflict
					? m.preambles_alias_taken({ name: form.snippetShortName })
					: m.preambles_save_error({
							detail: error instanceof Error ? error.message : String(error),
						});
		} finally {
			form.saving = false;
		}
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
			disabled: readOnly || form.readingFile || form.saving || refinement.pending,
		},
		{
			icon: Download,
			label: m.preambles_script_export(),
			run: () => downloadPreamble(form.title, buffer.content, isScript),
		},
	]);
	const error = $derived(
		(readOnlyReason !== undefined ? m.preambles_read_only({ reason: readOnlyReason }) : null) ??
			form.error ??
			(form.enabled ? form.tagError : null) ??
			(stale ? m.preambles_edit_stale() : check?.problem) ??
			(form.hasChanges ? form.problem : textError),
	);
</script>

<LibraryEditorHeader
	{onBack}
	title={preamble ? m.preambles_edit_title() : m.preambles_add_title()}
	backLabel={m.preambles_back()}
	saved={!!preamble}
	{blocked}
	changed={form.hasChanges}
	saving={form.saving}
	onSave={() => void save()}
>
	<input
		class="min-w-0 flex-1 rounded-md border bg-background px-2.5 py-1.5 text-base font-medium sm:max-w-md sm:pointer-fine:text-sm"
		id="preamble-title"
		aria-label={m.preambles_title_label()}
		placeholder={m.preambles_title_label()}
		disabled={readOnly || form.saving}
		bind:value={form.title}
	/>
</LibraryEditorHeader>

<Tabs.Root class="flex min-h-0 flex-1 flex-col" bind:value={tab}>
	<div
		class="flex shrink-0 items-center justify-between gap-1 border-b px-2 sm:px-4"
		{@attach refinement.pending && refinement.layerAttachment}
	>
		<Tabs.List class="flex min-w-0 items-center gap-1 sm:gap-3" aria-label={m.preambles_title()}>
			<Tabs.Trigger value="source" class={TAB}
				>{isScript ? m.preambles_code() : m.preambles_text()}</Tabs.Trigger
			>
			{#if !isManualOnly(preamble)}
				<Tabs.Trigger value="settings" class={TAB}>{m.sidebar_actions_settings()}</Tabs.Trigger>
			{/if}
			{#if isScript}
				<Tabs.Trigger value="groups" class={TAB}>{m.preambles_groups()}</Tabs.Trigger>
				<Tabs.Trigger value="data" disabled={!preamble} class={TAB}
					>{m.preambles_data()}</Tabs.Trigger
				>
			{/if}
		</Tabs.List>
		<input
			disabled={readOnly}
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
		<div class="flex shrink-0 items-center gap-0 sm:gap-2 text-xs text-muted-foreground">
			{#if !isScript && tab === 'source'}
				<TemplateVariableMenu
					variables={SNIPPET_TEMPLATE_VARIABLES}
					target={view.editor}
					disabled={readOnly || refinement.pending || form.readingFile || !textbox}
				/>
				<button
					class="rounded-md p-2 hover:bg-accent disabled:opacity-50"
					disabled={!refinement.pending && !refinement.canStart}
					title={refinement.pending ? m.prompt_refinement_cancel() : m.prompt_refinement_refine()}
					aria-label={refinement.pending
						? m.prompt_refinement_cancel()
						: m.prompt_refinement_refine()}
					onclick={() => refinement.handleAction()}
				>
					{#if refinement.pending}<Square class="size-4" />{:else}<Sparkles class="size-4" />{/if}
				</button>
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
			{#if tab === 'source'}<EditorSettingsMenu text={!isScript} />{/if}
		</div>
	</div>
	<Tabs.Content value="source" class="min-h-0 flex-1" inert={form.readingFile}>
		<WorkflowSourceEditor
			{view}
			{host}
			primary
			describedBy={isScript ? undefined : helpId}
			bind:textbox
			label={isScript ? m.preambles_script_python() : m.preambles_content_label()}
		/>
	</Tabs.Content>
	{#if !isManualOnly(preamble)}
		<Tabs.Content
			value="settings"
			class="min-h-0 flex-1 overflow-y-auto px-4 py-5"
			data-slot="preambles-scroll-body"
		>
			<fieldset class="mx-auto max-w-3xl space-y-5" disabled={readOnly || form.saving}>
			{#snippet automaticScope()}<fieldset
				class="space-y-3"
				aria-describedby={form.scopeGroupError ? 'preamble-scope-error' : undefined}
			>
				<legend class="sr-only">{m.preambles_scope_label()}</legend>
				<div class="grid gap-2 sm:grid-cols-[10rem_minmax(0,1fr)] text-sm">
					<span aria-hidden="true" class="font-medium">{m.preambles_scope_label()}</span>
					<div class="flex flex-wrap gap-x-5 gap-y-2">
						<label class="flex cursor-pointer items-center gap-2"
							><input
								type="radio"
								name="preamble-scope"
								value="global"
								bind:group={form.scopeType}
							/>{m.preambles_scope_global()}</label
						>
						<label class="flex cursor-pointer items-center gap-2"
							><input
								type="radio"
								name="preamble-scope"
								value="project-paths"
								bind:group={form.scopeType}
							/>{m.preambles_scope_projects()}</label
						>
					</div>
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
							<div
								class="relative grid gap-2 rounded-md border p-3 sm:grid-cols-[minmax(0,1fr)_auto] sm:items-center"
							>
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
								<div class="flex min-w-0 gap-2 sm:col-span-2 sm:row-start-1">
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
								<label class="flex items-center gap-2 text-sm sm:row-start-2 sm:col-start-1">
									<input type="checkbox" bind:checked={rule.includeNested} />
									{m.preambles_apply_nested()}
								</label>
								<p
									id={`preamble-path-error-${rule.key}`}
									class="text-xs text-destructive empty:hidden sm:col-span-2"
								>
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
						<p
							id="preamble-scope-error"
							class="text-xs text-destructive empty:hidden sm:col-span-2"
						>
							{form.scopeGroupError ?? ''}
						</p>
					</div>
				{/if}
			</fieldset>{/snippet}

			<div class="grid gap-2 sm:grid-cols-[10rem_minmax(0,1fr)]">
				<label for="preamble-snippet-short-name" class="text-sm font-medium text-foreground">
					{m.preambles_snippet_short_name_label()}
				</label>
				<div class="space-y-1.5">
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
						{shortNameHelp}
					</p>
					<p id="preamble-snippet-short-name-error" class="empty:hidden text-xs text-destructive">
						{form.snippetShortNameError ?? ''}
					</p>
				</div>
			</div>

			{#if form.usesArguments}
				<label
					class="grid gap-2 text-sm font-medium sm:grid-cols-[10rem_minmax(0,1fr)]"
					for="preamble-default-arguments"
				>
					{m.snippets_default_arguments_label()}
					<textarea
						id="preamble-default-arguments"
						class="w-full rounded-md border bg-background px-3 py-2 text-base font-normal sm:pointer-fine:text-sm"
						rows="2"
						bind:value={form.defaultArguments}
						onkeydown={saveOnEnter}
						placeholder={m.snippets_default_arguments_placeholder()}></textarea>
				</label>
			{/if}
				<div class="flex items-center justify-between gap-3 border-t pt-4">
					<label class="text-sm font-medium" for="preamble-enabled"
						>{m.preambles_default_include_label()}</label
					>
					<Switch
						id="preamble-enabled"
						disabled={!form.enabled && source.includes(PREAMBLE_FILE_CONTEXT_SEPARATOR)}
						bind:checked={form.enabled}
					/>
				</div>
				{#if source.includes(PREAMBLE_FILE_CONTEXT_SEPARATOR)}
					<p class="text-xs text-destructive">{m.preambles_content_reserved_separator()}</p>
				{/if}

				{#if form.enabled}
					<p class="-mt-3 text-xs text-muted-foreground">{m.preambles_auto_note()}</p>
					{@render automaticScope()}

					<PreambleAutomaticFilters
						agents={agentOptions}
						{form}
						knownTags={search.allKnownTags}
						allowDirectChats={settings.allowDirectChats}
					/>
				{/if}
			</fieldset>
		</Tabs.Content>
	{/if}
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
						{readOnly}
						{preamble}
						{onOpenChat}
					/>{/if}
			</Tabs.Content>
		{/if}
	{/if}
</Tabs.Root>
<footer
	class="hidden max-h-[25%] shrink-0 flex-wrap items-center gap-x-4 gap-y-1 overflow-auto border-t px-4 py-2 text-xs text-muted-foreground has-[span]:flex"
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
	{#if !isScript && tab === 'source'}<span id={helpId} class:sr-only={!!error}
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
