<script lang="ts">
	import Languages from '@lucide/svelte/icons/languages';
	import LanguageSelect from '$lib/components/shared/LanguageSelect.svelte';
	import * as m from '$lib/paraglide/messages.js';
</script>

<div class="flex items-center justify-center gap-2 text-muted-foreground">
	<Languages class="size-4 shrink-0" aria-hidden="true" />
	<LanguageSelect id="auth-language" aria-label={m.settings_language()} />
</div>
