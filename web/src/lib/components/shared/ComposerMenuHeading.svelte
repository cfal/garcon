<script lang="ts">
	let { label }: { label: string } = $props();
</script>

<div
	aria-hidden="true"
	class="-mx-(--menu-padding) -mt-(--menu-padding) mb-(--menu-padding) border-b px-3 py-2.5 text-sm font-semibold wrap-anywhere"
>
	{label}
</div>
