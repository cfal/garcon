<script lang="ts" generics="T extends string">
	let {
		name,
		label,
		value,
		options,
		disabled = false,
		full = false,
		compact = false,
		onChange,
	}: {
		name: string;
		label: string;
		value: T;
		options: readonly { value: T; label: string; count?: number }[];
		disabled?: boolean;
		full?: boolean;
		compact?: boolean;
		onChange: (value: T) => void;
	} = $props();
</script>

<div
	role="radiogroup"
	aria-label={label}
	class={[
		'flex rounded-lg bg-muted p-1',
		full ? 'w-full' : compact ? 'max-w-full max-sm:w-full overflow-x-auto' : 'max-sm:w-full',
	]}
>
	{#each options as option (option.value)}
		<label
			class={[
				'cursor-pointer rounded-md text-center text-xs font-medium whitespace-nowrap has-focus-visible:ring-2 has-focus-visible:ring-ring has-disabled:cursor-default has-disabled:opacity-60',
				compact
					? 'flex min-h-11 shrink-0 items-center justify-center px-1.5 py-1 sm:min-h-0 sm:px-2'
					: 'px-2 py-1.5 sm:px-3',
				compact ? 'flex-auto' : full ? 'flex-1' : 'flex-1 sm:flex-none',
				value === option.value
					? 'bg-background text-foreground shadow-sm'
					: 'text-muted-foreground',
			]}
		>
			<input
				type="radio"
				value={option.value}
				class="sr-only"
				{name}
				{disabled}
				checked={value === option.value}
				onchange={() => onChange(option.value)}
			/>{option.label}{#if option.count}<span class="ms-1 tabular-nums">{option.count}</span>{/if}
		</label>
	{/each}
</div>
