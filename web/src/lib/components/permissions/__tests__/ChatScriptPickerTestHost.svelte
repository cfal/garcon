<script lang="ts">
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import { setTransientLayers } from '$lib/context';
	import { OverflowMenuState } from '$lib/components/shared/overflow-menu-state.svelte';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
	import type { EffectiveScriptPolicy, ScriptPermissions } from '$shared/script-permissions';
	import { scriptPolicyFixture } from '../../../../test/script-policy';
	import ChatScriptPicker from '../ChatScriptPicker.svelte';

	const allowCeiling = scriptPolicyFixture('allow');

	let {
		value = 'executor',
		ceiling = allowCeiling,
		disabled = false,
		variant = 'icon',
		resetKey = 'target-one',
		disableDuringSave = false,
		limitsAvailable = true,
		limitsLoading = false,
		presetsRequireLimits,
		onRetryLimits,
		error = null,
		onOpen,
		onChange,
	}: {
		value?: ScriptPermissions;
		ceiling?: EffectiveScriptPolicy;
		disabled?: boolean;
		variant?: 'icon' | 'menu';
		resetKey?: string;
		disableDuringSave?: boolean;
		limitsAvailable?: boolean;
		limitsLoading?: boolean;
		presetsRequireLimits?: boolean;
		onRetryLimits?: () => void;
		error?: string | null;
		onOpen?: () => void;
		onChange: (value: ScriptPermissions) => void;
	} = $props();

	const transientLayers = new TransientLayerRegistry(new WorkspaceInteractionGate());
	setTransientLayers(transientLayers);
	const overflow = new OverflowMenuState();
	let picker = $state<ChatScriptPicker>();
	let pickerOpen = $state(false);
	let anchor = $state<HTMLElement | null>(null);
	let saving = $state(false);
	const presentedCeiling = $derived(limitsAvailable ? ceiling : undefined);

	export function completeSave(): void {
		saving = false;
	}

	function change(next: ScriptPermissions): void {
		if (disableDuringSave) saving = true;
		onChange(next);
	}
</script>

<svelte:window onkeydowncapture={(event) => transientLayers.handleEscape(event)} />

{#if variant === 'menu'}
	<DropdownMenu open={overflow.open} onOpenChange={overflow.setOpen}>
		<DropdownMenuTrigger bind:ref={anchor}>More settings</DropdownMenuTrigger>
		<DropdownMenuContent
			getFocusReturnTarget={() => anchor}
			onCloseAutoFocus={overflow.onCloseAutoFocus}
		>
			<DropdownMenuItem onSelect={() => overflow.closeThen(() => picker?.openPicker())}>
				Script permissions: {picker?.menuSelection().summary ?? ''}
			</DropdownMenuItem>
		</DropdownMenuContent>
	</DropdownMenu>
{/if}

<ChatScriptPicker
	bind:this={picker}
	{value}
	ceiling={presentedCeiling}
	disabled={disabled || saving}
	{variant}
	{resetKey}
	{limitsLoading}
	{presetsRequireLimits}
	{onRetryLimits}
	{error}
	{onOpen}
	onChange={change}
	open={variant === 'menu' ? pickerOpen : undefined}
	onOpenChange={variant === 'menu' ? (next) => (pickerOpen = next) : undefined}
	getAnchor={variant === 'menu' ? () => anchor : undefined}
/>
