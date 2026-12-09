<script lang="ts">
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import FileCode from '@lucide/svelte/icons/file-code';
	import HardDrive from '@lucide/svelte/icons/hard-drive';
	import Info from '@lucide/svelte/icons/info';
	import Play from '@lucide/svelte/icons/play';
	import RotateCw from '@lucide/svelte/icons/rotate-cw';
	import Square from '@lucide/svelte/icons/square';
	import Cpu from '@lucide/svelte/icons/cpu';
	import * as Select from '$lib/components/ui/select/index.js';
	import ExecutorSelector from '$lib/components/shared/ExecutorSelector.svelte';
	import ResponsiveSurfaceActions, {
		type ResponsiveSurfaceAction,
	} from '$lib/components/shared/ResponsiveSurfaceActions.svelte';
	import { getExecutors, getNotifications } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import { LINUX_VM_DISTROS, type LinuxVmDistro } from '$shared/linux-vm';
	import type { LinuxVmController } from '$lib/linux-vm/session/linux-vm-controller.svelte.js';
	import { isLinuxVmDistro } from '$lib/linux-vm/session/linux-vm-preferences.js';
	import { phaseLabel, startupLabel } from '$lib/linux-vm/session/linux-vm-status.js';
	import type { PresentationHostId } from '$lib/workspace/surface-types';
	import { cn } from '$lib/utils/cn';
	import LinuxVmViewport from './LinuxVmViewport.svelte';
	import LinuxVmStartupScriptDialog from './LinuxVmStartupScriptDialog.svelte';
	import LinuxVmResetDiskDialog from './LinuxVmResetDiskDialog.svelte';

	let {
		controller,
		presentation,
	}: { controller: LinuxVmController; presentation: PresentationHostId } = $props();

	const executors = getExecutors();
	const notifications = getNotifications();
	let startupDialogOpen = $state(false);
	let resetDialogOpen = $state(false);
	const titleId = $derived(`linux-vm-title-${presentation.replace(/[^a-zA-Z0-9_-]/g, '-')}`);
	const status = $derived(phaseLabel(controller.phase, controller.progress));
	const startupStatus = $derived(startupLabel(controller.startup));
	const busy = $derived(controller.phase === 'preparing' || controller.phase === 'booting');
	const running = $derived(controller.phase === 'running');
	// An unready executor only blocks a boot; a running machine keeps the network it has.
	const showExecutorUnavailable = $derived(
		!controller.active && executors.hasSnapshot && !controller.executorAvailable,
	);

	function distroLabel(distro: LinuxVmDistro): string {
		return distro === 'alpine' ? m.linux_vm_distro_alpine() : m.linux_vm_distro_debian();
	}

	const actions = $derived.by<ResponsiveSurfaceAction[]>(() => {
		const list: ResponsiveSurfaceAction[] = [];
		if (controller.active) {
			list.push({
				id: 'stop',
				label: m.linux_vm_stop(),
				icon: Square,
				onclick: () => void controller.stop(),
				disabled: controller.phase === 'stopping',
				busy: controller.phase === 'stopping',
				showLabel: true,
				priority: 1,
			});
			list.push({
				id: 'restart',
				label: m.linux_vm_restart(),
				icon: RotateCw,
				onclick: () => void controller.restart(),
				disabled: !running || !controller.executorAvailable,
				priority: 2,
			});
		} else {
			list.push({
				id: 'boot',
				label: m.linux_vm_boot(),
				icon: Play,
				onclick: () => void controller.boot(),
				disabled: !controller.canBoot,
				showLabel: true,
				variant: 'primary',
				priority: 1,
			});
		}
		list.push({
			id: 'startup-script',
			label: m.linux_vm_startup_script(),
			icon: FileCode,
			onclick: () => (startupDialogOpen = true),
			priority: 3,
		});
		list.push({
			id: 'reset-disk',
			label: m.linux_vm_reset_disk(),
			icon: HardDrive,
			onclick: () => (resetDialogOpen = true),
			disabled: !controller.canResetDisk,
			variant: 'destructive',
			priority: 4,
		});
		return list;
	});

	async function resetDisk(): Promise<void> {
		await controller.resetDisk();
		notifications.info(m.linux_vm_reset_disk_done());
	}
</script>

<section
	class="flex h-full min-h-0 min-w-0 flex-col bg-background text-foreground"
	aria-labelledby={titleId}
	aria-busy={busy}
	data-linux-vm-panel
	data-presentation={presentation}
	data-phase={controller.phase}
>
	<header
		class="surface-toolbar flex shrink-0 flex-wrap items-center gap-2 border-b border-border bg-card px-2 py-1.5"
		style="container-name: surface-toolbar; container-type: inline-size;"
	>
		<div class="flex min-w-0 items-center gap-2">
			<Cpu class="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
			<h1 id={titleId} class="text-sm font-semibold">{m.workspace_surface_linux_vm()}</h1>
			{#if status}
				<span class="truncate text-xs text-muted-foreground" role="status">{status}</span>
			{/if}
		</div>

		<div class="flex min-w-0 flex-1 flex-wrap items-center justify-end gap-1.5">
			<Select.Root
				type="single"
				value={controller.distro}
				disabled={controller.active}
				onValueChange={(value) => {
					if (isLinuxVmDistro(value)) controller.selectDistro(value);
				}}
			>
				<Select.Trigger class="h-8 w-28 text-xs" size="sm" aria-label={m.linux_vm_distro()}>
					<span class="truncate">{distroLabel(controller.distro)}</span>
				</Select.Trigger>
				<Select.Content>
					{#each LINUX_VM_DISTROS as distro (distro)}
						<Select.Item value={distro} label={distroLabel(distro)}
							>{distroLabel(distro)}</Select.Item
						>
					{/each}
				</Select.Content>
			</Select.Root>
			<ExecutorSelector
				{executors}
				executorId={controller.executorId}
				service="network"
				disabled={controller.active}
				onSelect={(executorId) => controller.selectExecutor(executorId)}
				align="end"
			/>
			{#if controller.desktop}
				<div
					class="inline-flex h-8 items-center rounded-lg border border-border p-0.5"
					role="group"
					aria-label={m.linux_vm_view()}
				>
					{#each ['console', 'desktop'] as const as view (view)}
						<button
							type="button"
							class={cn(
								'h-full rounded-md px-2 text-xs font-medium text-muted-foreground hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
								controller.view === view && 'bg-accent text-accent-foreground',
							)}
							aria-pressed={controller.view === view}
							onclick={() => controller.showView(view)}
						>
							{view === 'console' ? m.linux_vm_view_console() : m.linux_vm_view_desktop()}
						</button>
					{/each}
				</div>
			{/if}
			<ResponsiveSurfaceActions
				class="min-w-0 max-w-full justify-end"
				{actions}
				menuLabel={m.workspace_surface_actions()}
			/>
		</div>
	</header>

	{#if controller.unsupported}
		<div
			role="alert"
			class="linux-vm-banner border-destructive/40 bg-destructive/10 text-destructive"
		>
			<CircleAlert class="mt-0.5 size-4 shrink-0" aria-hidden="true" />
			<div class="min-w-0">
				<p>{m.linux_vm_unsupported()}</p>
				{#if controller.support?.problems.length}
					<p class="text-xs opacity-80">{controller.support.problems.join(' ')}</p>
				{/if}
			</div>
		</div>
	{/if}
	{#if controller.error}
		<div
			role="alert"
			class="linux-vm-banner border-destructive/40 bg-destructive/10 text-destructive"
		>
			<CircleAlert class="mt-0.5 size-4 shrink-0" aria-hidden="true" />
			<div class="min-w-0">
				<p>{m.linux_vm_boot_failed()}</p>
				<p class="text-xs opacity-80">{controller.error}</p>
			</div>
		</div>
	{/if}
	{#if showExecutorUnavailable}
		<div role="status" class="linux-vm-banner border-border bg-muted text-muted-foreground">
			<Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />
			<p>{m.linux_vm_executor_unavailable({ executor: executors.label(controller.executorId) })}</p>
		</div>
	{/if}
	{#if controller.desktopError}
		<div
			role="alert"
			class="linux-vm-banner border-destructive/40 bg-destructive/10 text-destructive"
		>
			<CircleAlert class="mt-0.5 size-4 shrink-0" aria-hidden="true" />
			<p>{m.linux_vm_desktop_failed({ message: controller.desktopError })}</p>
		</div>
	{/if}
	{#if controller.dataDisk === 'memory' && controller.active}
		<div role="status" class="linux-vm-banner border-border bg-muted text-muted-foreground">
			<Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />
			<p>{m.linux_vm_disk_memory()}</p>
		</div>
	{/if}
	{#if controller.lastExit && controller.phase === 'stopped'}
		<div role="status" class="linux-vm-banner border-border bg-muted text-muted-foreground">
			<Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />
			<p>
				{m.linux_vm_exited({ reason: controller.lastExit.reason, code: controller.lastExit.code })}
			</p>
		</div>
	{/if}
	{#if startupStatus}
		<p
			class={cn(
				'shrink-0 border-b border-border px-3 py-1 text-xs',
				controller.startup?.status === 'failed' ? 'text-destructive' : 'text-muted-foreground',
			)}
			role="status"
			data-linux-vm-startup={controller.startup?.status}
		>
			{startupStatus}
		</p>
	{/if}

	<LinuxVmViewport {controller} />
</section>

{#if startupDialogOpen}
	<LinuxVmStartupScriptDialog
		distro={controller.distro}
		distroLabel={distroLabel(controller.distro)}
		script={controller.startupScript(controller.distro)}
		onSave={(text) => controller.saveStartupScript(controller.distro, text)}
		onClose={() => (startupDialogOpen = false)}
	/>
{/if}
{#if resetDialogOpen}
	<LinuxVmResetDiskDialog onConfirm={resetDisk} onClose={() => (resetDialogOpen = false)} />
{/if}

<style>
	.linux-vm-banner {
		display: flex;
		flex-shrink: 0;
		align-items: flex-start;
		gap: 0.5rem;
		border-bottom-width: 1px;
		padding: 0.5rem 0.75rem;
		font-size: 0.875rem;
		line-height: 1.25rem;
	}
</style>
