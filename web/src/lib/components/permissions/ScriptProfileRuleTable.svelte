<script lang="ts">
	import type { ScriptPermissionKey, ScriptProfileRules } from '$shared/script-permissions';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import { readOnlyScriptProfileGroups } from './script-profile-groups';

	let {
		rules,
		reviewRules,
		onReviewRule,
	}: {
		rules: ScriptProfileRules;
		reviewRules?: readonly ScriptPermissionKey[];
		onReviewRule?: (rule: ScriptPermissionKey) => void;
	} = $props();

	const id = $props.id();
	const groups = $derived(readOnlyScriptProfileGroups(rules));
</script>

<div class="grid min-w-0 gap-2">
	{#each groups as group (group.id)}
		<section aria-labelledby={`${id}-${group.id}`} class="min-w-0">
			<h4 id={`${id}-${group.id}`} class="text-xs font-semibold text-muted-foreground">
				{group.label}
			</h4>
			<div class="mt-1 grid gap-1">
				{#each group.rows as row (row.id)}
					{@const rowId = `${id}-${group.id}-${row.id}`}
					<fieldset
						data-profile-rule={row.id}
						tabindex="-1"
						aria-describedby={`${rowId}-effective`}
						class="min-w-0 rounded-sm py-1 text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
					>
						<legend class="min-w-0 break-words px-0 text-sm">{row.label}</legend>
						<div
							id={`${rowId}-effective`}
							class="flex min-w-0 flex-wrap items-center justify-between gap-2"
						>
							<span>{row.effective}</span>
							{#if reviewRules?.includes(row.id) && onReviewRule}
								<Button
									type="button"
									variant="outline"
									size="sm"
									class="min-h-11 sm:min-h-9"
									onclick={() => onReviewRule?.(row.id)}
								>
									{m.settings_permissions_rules_review({ rule: row.label })}
								</Button>
							{/if}
						</div>
					</fieldset>
				{/each}
			</div>
		</section>
	{/each}
</div>
