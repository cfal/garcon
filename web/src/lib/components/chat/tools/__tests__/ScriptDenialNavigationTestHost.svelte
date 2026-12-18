<script lang="ts">
	import { untrack } from 'svelte';
	import { GarconScriptToolUseMessage, type ScriptResultContent } from '$shared/chat-types';
	import {
		setScriptPermissionDenialNavigation,
		type ScriptPermissionDenialNavigationController,
	} from '$lib/chat/conversation/script-permission-denial-navigation.svelte.js';
	import ChatToolEventRenderer from '../ChatToolEventRenderer.svelte';
	import GarconScriptResultRow from '../../transcript/rows/GarconScriptResultRow.svelte';
	import GarconScriptResultSummary from '../../transcript/rows/GarconScriptResultSummary.svelte';

	let {
		navigation,
		content,
		panelChatId = 'chat-1',
		mode = 'summary',
	}: {
		navigation: ScriptPermissionDenialNavigationController;
		content: ScriptResultContent;
		panelChatId?: string | null;
		mode?: 'summary' | 'orphan' | 'tool';
	} = $props();

	setScriptPermissionDenialNavigation(untrack(() => navigation));

	const renderedViewId = '3502b645-222b-49d2-ac39-1c91f9fb1174';

	const toolMessage = $derived(
		mode === 'tool'
			? new GarconScriptToolUseMessage(
					'',
					`garcon-script:${content.requestViewId}`,
					{ code: 'return 1' },
					'ordinary',
				)
			: null,
	);
</script>

{#snippet body()}
	{#if mode === 'summary'}
		<GarconScriptResultSummary {content} />
	{:else if mode === 'orphan'}
		<GarconScriptResultRow {content} {renderedViewId} />
	{:else if toolMessage}
		<ChatToolEventRenderer
			{toolMessage}
			toolResult={{ content, isError: content.status === 'error' }}
			mode="input"
		/>
	{/if}
{/snippet}

{#if panelChatId !== null}
	<div data-conversation-panel="surface-1" data-conversation-panel-chat-id={panelChatId}>
		{@render body()}
	</div>
{:else}
	{@render body()}
{/if}
