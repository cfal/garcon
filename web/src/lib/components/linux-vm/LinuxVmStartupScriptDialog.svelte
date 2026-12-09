<script lang="ts">
	import { untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import { Textarea } from '$lib/components/ui/textarea';
	import * as m from '$lib/paraglide/messages.js';
	import type { LinuxVmDistro } from '$shared/linux-vm';
	import { STARTUP_SCRIPT_MAX_LENGTH } from '$lib/linux-vm/startup/startup-script.js';

	let {
		distro,
		distroLabel,
		script,
		onSave,
		onClose,
	}: {
		distro: LinuxVmDistro;
		distroLabel: string;
		script: string;
		onSave: (text: string) => void;
		onClose: () => void;
	} = $props();

	// The parent mounts this dialog per opening, so the draft starts from the saved script.
	let draft = $state(untrack(() => script));
	const textareaId = $derived(`linux-vm-startup-script-${distro}`);
	const placeholder = $derived(
		distro === 'alpine'
			? m.linux_vm_startup_script_placeholder_alpine()
			: m.linux_vm_startup_script_placeholder_debian(),
	);

	function save(): void {
		onSave(draft);
		onClose();
	}
</script>

<Dialog.Root open requestClose={onClose}>
	<Dialog.Content class="sm:max-w-2xl">
		<form
			class="grid gap-4"
			onsubmit={(event) => {
				event.preventDefault();
				save();
			}}
		>
			<Dialog.Header>
				<Dialog.Title>{m.linux_vm_startup_script_title({ distro: distroLabel })}</Dialog.Title>
				<Dialog.Description>{m.linux_vm_startup_script_description()}</Dialog.Description>
			</Dialog.Header>
			<label class="sr-only" for={textareaId}>{m.linux_vm_startup_script_label()}</label>
			<Textarea
				id={textareaId}
				bind:value={draft}
				autoSize={false}
				rows={10}
				maxlength={STARTUP_SCRIPT_MAX_LENGTH}
				spellcheck={false}
				autocomplete="off"
				{placeholder}
				class="min-h-48 font-mono"
				onkeydown={(event) => {
					if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
						event.preventDefault();
						save();
					}
				}}
			/>
			<Dialog.Footer>
				<Button type="button" variant="outline" onclick={onClose}>{m.common_cancel()}</Button>
				<Button type="submit">{m.linux_vm_startup_script_save()}</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
