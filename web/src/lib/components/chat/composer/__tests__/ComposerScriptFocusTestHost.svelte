<script lang="ts">
	import ComposerBottomBar from '../ComposerBottomBar.svelte';
	import type { ComponentProps } from 'svelte';
	import type { ScriptPermissions, EffectiveScriptPolicy } from '$shared/script-permissions';
	import { SCRIPT_PERMISSION_KEYS } from '$shared/script-permissions';

	let { onChange }: { onChange: (value: ScriptPermissions) => void } = $props();
	let value = $state<ScriptPermissions>({ mode: 'executor' });
	let busy = $state(false);
	let revision = $state('policy-1');
	const ceiling = Object.fromEntries(
		SCRIPT_PERMISSION_KEYS.map((key) => [key, { value: 'allow' }]),
	) as EffectiveScriptPolicy;
	const permission = {
		options: [],
		selected: 'default',
		onSelect: () => {},
	} satisfies ComponentProps<typeof ComposerBottomBar>['permission'];
	const effort = {
		options: [],
		selected: 'none',
		onSelect: () => {},
	} satisfies ComponentProps<typeof ComposerBottomBar>['effort'];

	export function updatePolicy(next: ScriptPermissions, nextRevision: string): void {
		value = next;
		revision = nextRevision;
		busy = false;
	}
</script>

<ComposerBottomBar
	{permission}
	{effort}
	scriptPermission={{
		value,
		ceiling,
		busy,
		resetKey: `chat-1:view-1:epoch-1:local:${revision}`,
		onRefresh: () => {},
		onChange: (next) => {
			value = next;
			busy = true;
			onChange(next);
		},
	}}
/>
