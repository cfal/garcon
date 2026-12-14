<script lang="ts">
	import PermissionDialog from '../PermissionDialog.svelte';

	let { onSave, target = 'one' }: {
		onSave: (target: string, value: string, signal: AbortSignal) => Promise<void>;
		target?: string;
	} = $props();

	let draft = $state<{ target: string; value: string }>();
	let trigger = $state<HTMLButtonElement>();
</script>

<button
	bind:this={trigger}
	onclick={() => { draft = { target, value: 'global' }; }}
>Permissions</button>

{#if draft && draft.target === target}
	{@const current = draft}
	<PermissionDialog
		title="Script permissions"
		description="Synthetic chat"
		onSave={(signal) => onSave(current.target, current.value, signal)}
		onClose={() => { draft = undefined; }}
		getFocusReturnTarget={() => current.target === target ? (trigger ?? null) : null}
	>
		{#snippet children(saving)}
			<label>
				Mode
				<select
					value={current.value}
					disabled={saving}
					onchange={(event) => { current.value = event.currentTarget.value; }}
				>
					<option value="global">Global</option>
					<option value="custom">Custom</option>
				</select>
			</label>
		{/snippet}
	</PermissionDialog>
{/if}
