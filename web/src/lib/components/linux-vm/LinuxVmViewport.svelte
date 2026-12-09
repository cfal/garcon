<script lang="ts">
	import Monitor from '@lucide/svelte/icons/monitor';
	import SquareTerminal from '@lucide/svelte/icons/square-terminal';
	import { getLocalSettings } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import type { LinuxVmController } from '$lib/linux-vm/session/linux-vm-controller.svelte.js';
	import { getSurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';

	let { controller }: { controller: LinuxVmController } = $props();

	const localSettings = getLocalSettings();
	const frame = getSurfaceFrameBridge();
	let consoleHost = $state<HTMLDivElement | null>(null);
	let desktopHost = $state<HTMLDivElement | null>(null);
	const showingDesktop = $derived(controller.view === 'desktop' && controller.desktop !== null);

	$effect(() => {
		controller.console?.applyFontSize(Number(localSettings.terminalFontSize) || 13);
	});

	$effect(() => {
		controller.console?.applyFontPreference(localSettings.terminalFont);
	});

	// The controller retains the console and desktop across hides and window moves;
	// this renderer only lends them a host while the surface is presented.
	$effect(() => {
		const terminal = controller.console;
		const desktop = controller.desktop;
		const consoleElement = consoleHost;
		const desktopElement = desktopHost;
		if (!consoleElement || !desktopElement) return;
		let lease: number | null = null;
		let observer: ResizeObserver | null = null;
		const detach = () => {
			observer?.disconnect();
			observer = null;
			if (terminal && lease !== null) terminal.park(lease);
			lease = null;
			desktop?.element.remove();
		};
		return frame.provideRenderer({
			attach: async () => {
				detach();
				if (desktop) desktopElement.append(desktop.element);
				if (!terminal) return;
				const attachment = terminal.attach(consoleElement);
				lease = attachment.lease;
				await attachment.ready;
				if (lease !== attachment.lease) return;
				observer = new ResizeObserver(() => terminal.scheduleFit());
				observer.observe(consoleElement);
			},
			detach,
			focusPrimary: () => {
				if (!showingDesktop) terminal?.focus();
			},
		});
	});
</script>

<div class="relative min-h-0 flex-1 bg-background" data-linux-vm-viewport>
	<div
		bind:this={consoleHost}
		class="absolute inset-0 overflow-hidden px-2 py-1"
		class:invisible={showingDesktop}
		aria-hidden={showingDesktop}
		data-linux-vm-console
	></div>
	<div
		bind:this={desktopHost}
		class="absolute inset-0 overflow-hidden bg-muted"
		class:invisible={!showingDesktop}
		aria-hidden={!showingDesktop}
		data-linux-vm-desktop-host
	></div>
	{#if !controller.console}
		<div
			class="absolute inset-0 flex flex-col items-center justify-center gap-2 px-6 text-center"
			data-linux-vm-idle
		>
			<SquareTerminal class="size-6 text-muted-foreground" aria-hidden="true" />
			<p class="max-w-md text-sm text-muted-foreground">{m.linux_vm_idle()}</p>
		</div>
	{:else if showingDesktop && controller.desktopWindowCount === 0}
		<div
			class="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-2 px-6 text-center"
			data-linux-vm-desktop-empty
		>
			<Monitor class="size-6 text-muted-foreground" aria-hidden="true" />
			<p class="max-w-md text-sm text-muted-foreground">{m.linux_vm_desktop_empty()}</p>
		</div>
	{/if}
</div>
