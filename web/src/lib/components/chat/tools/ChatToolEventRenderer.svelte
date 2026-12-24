<script lang="ts">
	import type { ResolveMarkdownImageFile } from '$lib/chat/file-links/file-link-resolver.js';
	import {
		parseGarconScriptResultContent,
		type GarconScriptUpdateMessage,
		type ToolUseChatMessage,
		type PlanStep,
	} from '$shared/chat-types';
	import {
		SCRIPT_ACTIVITY_UNAVAILABLE,
		scriptCommandStatus,
		scriptCommandStatusLabel,
		type ScriptActivityState,
	} from '../transcript/script-command-status.js';
	import {
		TOOL_DISPLAY_REGISTRY,
		getToolDisplayLabel,
		getToolDisplayPayload,
	} from '$lib/chat/tools/tool-display-registry.js';
	import { resolveDisplayRule, resolveToolResultDisplayRule, shouldRenderToolResult } from '$lib/chat/tools/tool-display-policy.js';
	import type {
		ToolInputDisplayRule,
		ToolResultDisplayRule,
	} from '$lib/chat/tools/tool-display-contract.js';
	import ChatToolInlineEvent from './ChatToolInlineEvent.svelte';
	import ChatBashToolEvent from './ChatBashToolEvent.svelte';
	import ChatToolExpandableEvent from './ChatToolExpandableEvent.svelte';
	import ChatToolDiffView from './content/ChatToolDiffView.svelte';
	import ChatToolRichTextView from './content/ChatToolRichTextView.svelte';
	import ChatToolFileListView from './content/ChatToolFileListView.svelte';
	import ChatToolPlainTextView from './content/ChatToolPlainTextView.svelte';
	import ChatToolTodoListView from './content/ChatToolTodoListView.svelte';
	import CodeBlock from '$lib/components/rich-text/CodeBlock.svelte';
	import GarconScriptResultSummary from '../transcript/rows/GarconScriptResultSummary.svelte';
	import GarconScriptUpdateSummary from '../transcript/rows/GarconScriptUpdateSummary.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import type {
		ConversationDisclosureKind,
		ConversationDisclosureStatePort,
	} from '../transcript/ConversationFeedItemState.svelte.js';
	import type { ResolveChatReference } from '$lib/chat/transcript/chat-reference.js';

	interface ToolRendererProps {
		toolMessage: ToolUseChatMessage;
		toolResult?: Record<string, unknown>;
		mode: 'input' | 'result';
		resultAnchorId?: string;
		onFileOpen?: (filePath: string, diffInfo?: unknown) => void;
		projectBasePath?: string | null;
		chatProjectPath?: string | null;
		resolveChatReference?: ResolveChatReference;
		resolveImageFile?: ResolveMarkdownImageFile;
		autoExpandTools?: boolean;
		disclosureState?: ConversationDisclosureStatePort;
		acquireTransientActivity?: (close: () => void) => () => void;
		scriptUpdates?: readonly GarconScriptUpdateMessage[];
		scriptActivityState?: ScriptActivityState;
		scriptRequestViewId?: string | null;
		scriptRequestOrdinal?: number;
		showScriptStatus?: boolean;
	}

	let {
		toolMessage,
		toolResult,
		mode,
		resultAnchorId,
		onFileOpen,
		projectBasePath,
		chatProjectPath,
		resolveChatReference,
		resolveImageFile,
		autoExpandTools = false,
		disclosureState,
		acquireTransientActivity,
		scriptUpdates,
		scriptActivityState = SCRIPT_ACTIVITY_UNAVAILABLE,
		scriptRequestViewId,
		scriptRequestOrdinal,
		showScriptStatus = true,
	}: ToolRendererProps = $props();

	const toolName = $derived(getToolDisplayLabel(toolMessage));
	const toolId = $derived(toolMessage.toolId);

	let config = $derived(resolveDisplayRule(TOOL_DISPLAY_REGISTRY, toolMessage.type));
	let displayConfig = $derived(mode === 'input' ? config.input : resolveToolResultDisplayRule(config, toolResult, toolMessage));

	let parsedData = $derived(
		mode === 'input' ? getToolDisplayPayload(toolMessage) : (toolResult ?? {}),
	);

	function handleAction() {
		const cfg = displayConfig as ToolInputDisplayRule | undefined;
		if (cfg?.action === 'openFile' && onFileOpen) {
			const value = cfg.getValue?.(parsedData) || '';
			if (value) onFileOpen(value);
		}
	}

	let collapsibleTitle = $derived.by(() => {
		if (!displayConfig || displayConfig.mode !== 'collapsible') return '';
		return typeof displayConfig.title === 'function'
			? displayConfig.title(parsedData)
			: displayConfig.title || m.chat_tool_renderer_details();
	});

	let collapsibleDefaultOpen = $derived.by(() => {
		if (!displayConfig || displayConfig.mode !== 'collapsible') return false;
		if (autoExpandTools) return true;
		return displayConfig.defaultOpen ?? false;
	});

	let contentProps = $derived.by(() => {
		if (!displayConfig || displayConfig.mode !== 'collapsible') return {};
		return (
			displayConfig.getContentProps?.(parsedData, {
				projectPath: chatProjectPath,
				onFileOpen,
			}) || {}
		);
	});

	let shouldRenderCollapsedAsInline = $derived.by(() => {
		if (!displayConfig || displayConfig.mode !== 'collapsible') return false;
		if (mode === 'input' && config.input.inlineWhen?.(parsedData)) return true;
		if (displayConfig.contentKind !== 'diff') return false;
		if (!contentProps.diffUnavailable) return false;
		const files = (contentProps.files as string[] | undefined) || [];
		return files.length <= 1;
	});

	let collapsedInlineFilePath = $derived.by(() => {
		if (displayConfig?.contentKind !== 'diff') return '';
		const files = (contentProps.files as string[] | undefined) || [];
		return files[0] || '';
	});

	let handleTitleClick = $derived.by(() => {
		if (
			(toolMessage.type === 'edit-tool-use' ||
				toolMessage.type === 'write-tool-use' ||
				toolMessage.type === 'apply-patch-tool-use') &&
			contentProps.filePath &&
			onFileOpen
		) {
			return () =>
				onFileOpen!(contentProps.filePath as string, {
					old_string: contentProps.oldContent,
					new_string: contentProps.newContent,
				});
		}
		return undefined;
	});

	let inlineValue = $derived.by(() => {
		if (!displayConfig || displayConfig.mode !== 'inline') return '';
		const cfg = displayConfig as ToolInputDisplayRule;
		return cfg.getValue?.(parsedData) || '';
	});

	let inlineSecondary = $derived.by(() => {
		if (!displayConfig || displayConfig.mode !== 'inline') return undefined;
		const cfg = displayConfig as ToolInputDisplayRule;
		return cfg.getSecondary?.(parsedData);
	});

	let inlineLabel = $derived.by(() => {
		if (!displayConfig || displayConfig.mode !== 'inline') return undefined;
		const cfg = displayConfig as ToolInputDisplayRule;
		return cfg.getLabel?.(parsedData) ?? cfg.label;
	});

	let inlineLanguage = $derived.by(() => {
		if (!displayConfig || displayConfig.mode !== 'inline') return undefined;
		const cfg = displayConfig as ToolInputDisplayRule;
		return cfg.getLanguage?.(parsedData) ?? cfg.language;
	});

	let successMessage = $derived.by(() => {
		if (!displayConfig || displayConfig.mode !== 'collapsible') return '';
		if (displayConfig.contentKind !== 'successMessage') return '';
		return (
			(displayConfig as ToolResultDisplayRule).getMessage?.(parsedData) ||
			m.chat_tool_renderer_success()
		);
	});

	let inputAnchorId = $derived(mode === 'input' ? `tool-input-${toolId}` : undefined);
	const jumpTargetId = $derived.by(() => {
		if (mode !== 'input' || config.input.action !== 'jumpToResult' || !toolResult) return undefined;
		return shouldRenderToolResult(config, toolResult, toolMessage) ? resultAnchorId : undefined;
	});
	const disclosureKind: ConversationDisclosureKind = $derived(
		mode === 'input' ? 'tool-input' : 'tool-result',
	);
	let displayAnchorId = $derived(
		mode === 'input' ? inputAnchorId : (resultAnchorId ?? `tool-result-${toolId}`),
	);
	let displayOpen = $derived(
		disclosureState?.open(disclosureKind, toolId, collapsibleDefaultOpen),
	);
	let scriptOpen = $derived(disclosureState?.open(disclosureKind, toolId, true));

	const scriptSource = $derived(
		toolMessage.type === 'garcon-script-tool-use' ? toolMessage.source : null,
	);
	const scriptCode = $derived(
		scriptSource && !('unavailable' in scriptSource) ? scriptSource.code : null,
	);
	const scriptRejectedCode = $derived(
		scriptSource && 'unavailable' in scriptSource && scriptSource.unavailable === 'rejected'
			? scriptSource.code
			: undefined,
	);
	const scriptPlaceholderLabel = $derived(
		scriptSource && 'unavailable' in scriptSource
			? scriptSource.unavailable === 'redacted'
				? m.script_tool_source_redacted()
				: scriptRejectedCode
					? `${m.script_tool_unavailable()} (${scriptRejectedCode})`
					: m.script_tool_unavailable()
			: '',
	);
	const scriptResult = $derived(
		toolResult ? parseGarconScriptResultContent(toolResult.content) : null,
	);
	const scriptStatus = $derived(
		showScriptStatus && toolMessage.type === 'garcon-script-tool-use'
			? scriptCommandStatus(
					scriptActivityState,
					{
						toolId: toolMessage.toolId,
						requestViewId: scriptRequestViewId ?? null,
						requestOrdinal: scriptRequestOrdinal,
					},
					scriptResult,
				)
			: null,
	);
	const scriptStatusKind = $derived.by(() => {
		if (!scriptStatus) return '';
		return scriptStatus.kind === 'active' ? scriptStatus.phase : scriptStatus.kind;
	});
	const scriptStatusLabel = $derived(
		scriptStatus && scriptStatus.kind !== 'terminal' ? scriptCommandStatusLabel(scriptStatus) : '',
	);
	const scriptStatusAnnouncement = $derived(
		scriptStatus
			? m.script_tool_status_announcement({ status: scriptCommandStatusLabel(scriptStatus) })
			: '',
	);
</script>

{#if mode === 'input' && toolMessage.type === 'bash-tool-use'}
	<ChatBashToolEvent command={toolMessage.command} anchorId={inputAnchorId} />
{:else if mode === 'input' && toolMessage.type === 'garcon-script-tool-use'}
	<div id={displayAnchorId} class="scroll-mt-16" data-garcon-script-tool>
		<ChatToolExpandableEvent
			{toolName}
			toolId={displayAnchorId}
			title={scriptCode !== null ? 'garcon-script' : scriptPlaceholderLabel}
			defaultOpen={true}
			open={scriptOpen}
			onOpenChange={disclosureState
				? (open) => disclosureState.setOpen(disclosureKind, toolId, open, true)
				: undefined}
		>
			{#if scriptCode !== null}
				<CodeBlock lang="garcon-script" text={scriptCode} />
			{:else}
				<p class="wrap-anywhere text-xs text-muted-foreground">{scriptPlaceholderLabel}</p>
			{/if}
			{#if scriptResult}
				<div class="mt-1.5">
					<GarconScriptResultSummary content={scriptResult} />
				</div>
			{:else if scriptStatusLabel}
				<p class="mt-1 text-xs text-muted-foreground" data-script-command-status={scriptStatusKind}>
					{scriptStatusLabel}
				</p>
			{/if}
			{#if scriptUpdates?.length}
				<div class="mt-1.5 space-y-1" data-garcon-script-updates>
					{#each scriptUpdates as update, index (index)}
						<GarconScriptUpdateSummary {update} />
					{/each}
				</div>
			{/if}
		</ChatToolExpandableEvent>
		{#if scriptStatus}
			<span class="sr-only" role="status" aria-live="polite" aria-atomic="true" data-script-command-announcement>
				{scriptStatusAnnouncement}
			</span>
		{/if}
	</div>
{:else if displayConfig && displayConfig.mode !== 'hidden' && displayConfig.mode !== 'special'}
	<div id={displayAnchorId} class="scroll-mt-16">
		{#if displayConfig.mode === 'inline'}
			{@const cfg = displayConfig as ToolInputDisplayRule}
			<ChatToolInlineEvent
				{toolName}
				label={inlineLabel}
				value={inlineValue}
				secondary={inlineSecondary}
				pattern={cfg.getPattern?.(parsedData)}
				action={cfg.action === 'openFile' && !inlineValue ? 'none' : cfg.action}
				onAction={handleAction}
				style={cfg.style}
				wrapText={cfg.wrapText}
				language={inlineLanguage}
				colorScheme={cfg.colorScheme}
				resultId={jumpTargetId}
			/>
		{:else if displayConfig.mode === 'collapsible'}
			{#if shouldRenderCollapsedAsInline}
				<ChatToolInlineEvent
					{toolName}
					label={toolName}
					value={collapsedInlineFilePath || collapsibleTitle}
					action={collapsedInlineFilePath && onFileOpen ? 'openFile' : 'none'}
					onAction={collapsedInlineFilePath && onFileOpen
						? () => onFileOpen(collapsedInlineFilePath)
						: undefined}
				/>
			{:else}
				<ChatToolExpandableEvent
					{toolName}
					toolId={displayAnchorId}
					title={collapsibleTitle}
					defaultOpen={collapsibleDefaultOpen}
					open={displayOpen}
					onOpenChange={disclosureState
						? (open) =>
								disclosureState.setOpen(
									disclosureKind,
									toolId,
									open,
									collapsibleDefaultOpen,
								)
						: undefined}
					onTitleClick={handleTitleClick}
				>
					{#if displayConfig.contentKind === 'code'}
						<CodeBlock
							text={(contentProps.content as string) || ''}
							lang={(contentProps.language as string) || ''}
						/>
					{:else if displayConfig.contentKind === 'diff'}
						{#if contentProps.diffUnavailable}
							<ChatToolFileListView
								files={(contentProps.files as string[]) || []}
								onFileClick={onFileOpen}
								title={contentProps.title as string | undefined}
							/>
						{:else}
							<ChatToolDiffView
								oldContent={(contentProps.oldContent as string) || ''}
								newContent={(contentProps.newContent as string) || ''}
								filePath={(contentProps.filePath as string) || ''}
								showHeader={(contentProps.showHeader as boolean | undefined) ?? true}
								badge={contentProps.badge as string | undefined}
								badgeColor={contentProps.badgeColor as 'gray' | 'green' | undefined}
								onFileClick={contentProps.filePath && onFileOpen
									? () => onFileOpen?.(contentProps.filePath as string)
									: undefined}
							/>
						{/if}
					{:else if displayConfig.contentKind === 'markdown'}
						<ChatToolRichTextView
							content={(contentProps.content as string) || ''}
							{projectBasePath}
							{chatProjectPath}
							{onFileOpen}
							{resolveChatReference}
							{resolveImageFile}
							{acquireTransientActivity}
						/>
					{:else if displayConfig.contentKind === 'fileList'}
						<ChatToolFileListView
							files={(contentProps.files as string[]) || []}
							onFileClick={onFileOpen}
							title={contentProps.title as string | undefined}
						/>
					{:else if displayConfig.contentKind === 'text'}
						<ChatToolPlainTextView
							content={(contentProps.content as string) || ''}
							format={(contentProps.format as 'plain' | 'json' | 'code') || 'plain'}
							language={contentProps.language as string | undefined}
						/>
					{:else if displayConfig.contentKind === 'successMessage'}
						<div class="flex items-center gap-1.5 text-xs text-status-success-foreground">
							<svg class="w-3 h-3" fill="none" stroke="currentColor" viewBox="0 0 24 24">
								<path
									stroke-linecap="round"
									stroke-linejoin="round"
									stroke-width="2"
									d="M5 13l4 4L19 7"
								/>
							</svg>
							{successMessage}
						</div>
					{:else if displayConfig.contentKind === 'todoList'}
						<ChatToolTodoListView todos={contentProps.todos as PlanStep[] | undefined} />
					{:else if displayConfig.contentKind === 'task'}
						<ChatToolPlainTextView
							content={(contentProps.content as string) || ''}
							format="plain"
						/>
					{/if}
				</ChatToolExpandableEvent>
			{/if}
		{/if}
	</div>
{/if}
