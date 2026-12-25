<script lang="ts">
	import {
		ChatReconnectCoordinator,
		type ChatReconnectCoordinatorOptions,
	} from '../reconnect-coordinator.svelte.js';

	let {
		options,
		onCreated,
	}: {
		options: ChatReconnectCoordinatorOptions;
		onCreated?: (coordinator: ChatReconnectCoordinator) => void;
	} = $props();

	function mountCoordinator(): void {
		const coordinator = new ChatReconnectCoordinator(options);
		onCreated?.(coordinator);
		coordinator.mount();
	}

	mountCoordinator();
</script>
