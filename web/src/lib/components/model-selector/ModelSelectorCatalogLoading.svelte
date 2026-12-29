<script lang="ts">
	import Loader2 from '@lucide/svelte/icons/loader-2';
	import * as m from '$lib/paraglide/messages.js';
</script>

<div
	role="status"
	class="flex min-h-0 min-w-0 flex-1 items-center justify-center gap-2 px-3 py-8 text-center text-sm text-muted-foreground"
>
	<Loader2 class="size-4 shrink-0 animate-spin" aria-hidden="true" />
	<span>{m.chat_composer_loading_models()}</span>
</div>
