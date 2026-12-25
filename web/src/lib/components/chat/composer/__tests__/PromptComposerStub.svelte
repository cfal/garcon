<script lang="ts">
	import type { ComposerScriptPermissionSelection } from '../composer-toolbar-types';

	interface Props {
		onAbort?: (() => void) | null;
		onsubmit?: () => void;
		composerEditorOpenRequestId?: number;
		requiresQueuedSubmission?: boolean;
		scriptPermission?: ComposerScriptPermissionSelection;
		[key: string]: unknown;
	}

	let {
		onAbort = null,
		onsubmit,
		composerEditorOpenRequestId = 0,
		requiresQueuedSubmission = false,
		scriptPermission,
	}: Props = $props();
</script>

<button type="button" onclick={() => onAbort?.()}>Abort</button>
<button type="button" onclick={() => onsubmit?.()}>Submit prompt</button>
<div data-testid="composer-editor-open-request">{composerEditorOpenRequestId}</div>
<div data-testid="composer-requires-queued-submission">{String(requiresQueuedSubmission)}</div>
{#if scriptPermission}
	<div data-testid="composer-script-value">{typeof scriptPermission.value === 'string' ? scriptPermission.value : 'custom'}</div>
	<div data-testid="composer-script-disabled">{String(scriptPermission.disabled)}</div>
	<div data-testid="composer-script-busy">{String(scriptPermission.busy)}</div>
	<div data-testid="composer-script-reset-key">{scriptPermission.resetKey}</div>
	<div data-testid="composer-script-error">{scriptPermission.error ?? ''}</div>
	<button
		type="button"
		data-testid="composer-script-refresh"
		disabled={scriptPermission.busy}
		onclick={() => scriptPermission?.onRefresh?.()}
	>Refresh Script policy</button>
	<button
		type="button"
		data-testid="composer-script-open"
		disabled={scriptPermission.disabled || scriptPermission.busy}
		onclick={() => scriptPermission?.onRefresh?.()}
	>Open Script picker</button>
	<button
		type="button"
		data-testid="composer-script-change"
		aria-disabled={scriptPermission.disabled || scriptPermission.busy}
		aria-busy={scriptPermission.busy}
		disabled={scriptPermission.disabled}
		onclick={() => {
			if (!scriptPermission?.disabled && !scriptPermission?.busy) scriptPermission?.onChange('off');
		}}
	>Change Script policy</button>
{/if}
