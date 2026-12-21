<script lang="ts">
	let {
		reserveMobileToolbar,
		isVisible,
		onRegisterPrepareHide,
	}: {
		reserveMobileToolbar: boolean;
		isVisible: boolean;
		onRegisterPrepareHide?: (prepare: (() => void) | null) => void;
	} = $props();

	let prepareHideCount = $state(0);
	$effect(() => {
		onRegisterPrepareHide?.(() => {
			prepareHideCount += 1;
		});
		return () => onRegisterPrepareHide?.(null);
	});
</script>

<div
	data-testid="conversation-workspace-stub"
	data-reserve-mobile-toolbar={reserveMobileToolbar}
	data-visible={isVisible}
	data-prepare-hide-count={prepareHideCount}
></div>
