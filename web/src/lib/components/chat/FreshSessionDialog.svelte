<script lang="ts">
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import type { NativeSessionRecovery } from '$lib/chat/conversation/native-session-recovery.svelte.js';
	import * as m from '$lib/paraglide/messages.js';

	let { recovery }: { recovery: NativeSessionRecovery } = $props();
</script>

<Dialog.Root open={recovery.confirming} onOpenChange={(open) => { if (!open) recovery.cancel(); }}>
	<Dialog.Content class="sm:max-w-lg">
		<Dialog.Header>
			<Dialog.Title>{m.chat_session_fresh()}</Dialog.Title>
			<Dialog.Description>{m.chat_session_confirm()}</Dialog.Description>
		</Dialog.Header>
		<Dialog.Footer>
			<Button variant="outline" onclick={() => recovery.cancel()}>{m.sidebar_actions_cancel()}</Button>
			<Button onclick={() => recovery.confirm()}>{m.chat_session_fresh()}</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
