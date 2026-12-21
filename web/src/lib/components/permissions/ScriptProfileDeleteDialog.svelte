<script lang="ts">
	import type {
		ScriptPermissionProfile,
		WorkspaceScriptPolicySnapshot,
	} from '$shared/script-permissions';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as m from '$lib/paraglide/messages.js';
	import { scriptProfileName } from './script-profile-names';

	let {
		profile,
		base,
		disabled = false,
		onDelete,
		onClose,
	}: {
		profile: ScriptPermissionProfile;
		base: WorkspaceScriptPolicySnapshot;
		disabled?: boolean;
		onDelete: (
			base: WorkspaceScriptPolicySnapshot,
			profile: ScriptPermissionProfile,
		) => Promise<void>;
		onClose: () => void;
	} = $props();

	let saving = $state(false);
	let error = $state<string | null>(null);
	const profileName = $derived(scriptProfileName(profile));

	async function remove(): Promise<void> {
		if (saving || disabled) return;
		saving = true;
		error = null;
		let failed = false;
		try {
			await onDelete(base, profile);
		} catch (cause) {
			failed = true;
			error = cause instanceof Error ? cause.message : m.settings_save_failed();
		}
		saving = false;
		if (!failed) onClose();
	}
</script>

<Dialog.Root
	open
	requestClose={() => {
		if (!saving) onClose();
	}}
>
	<Dialog.Content class="sm:max-w-md" showCloseButton={!saving}>
		<Dialog.Header class="min-w-0 pe-8">
			<Dialog.Title class="wrap-anywhere">{m.permission_profile_editor_delete_title()}</Dialog.Title
			>
			<Dialog.Description class="wrap-anywhere">
				{m.permission_profile_editor_delete_confirmation({ name: profileName })}
			</Dialog.Description>
		</Dialog.Header>
		{#if error}
			<p role="alert" class="wrap-anywhere text-sm text-destructive">{error}</p>
		{/if}
		<Dialog.Footer>
			<Button
				type="button"
				variant="outline"
				class="min-h-11 sm:min-h-9"
				disabled={saving}
				onclick={onClose}
			>
				{m.common_cancel()}
			</Button>
			<Button
				type="button"
				variant="destructive"
				class="min-h-11 sm:min-h-9"
				disabled={saving || disabled}
				onclick={remove}
			>
				{saving ? m.common_saving() : m.permission_profile_editor_delete_confirm()}
			</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
