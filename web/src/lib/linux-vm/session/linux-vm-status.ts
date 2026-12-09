import * as m from '$lib/paraglide/messages.js';
import type { LinuxVmBootProgress } from './linux-vm-machine.js';
import type { LinuxVmPhase, LinuxVmStartupState } from './linux-vm-controller.svelte.js';

export function bootProgressLabel(progress: LinuxVmBootProgress): string {
	switch (progress.stage) {
		case 'session':
			return m.linux_vm_stage_session();
		case 'download':
			return progress.total > 0
				? m.linux_vm_stage_download_percent({
						percent: Math.min(100, Math.floor((progress.loaded / progress.total) * 100)),
					})
				: m.linux_vm_stage_download();
		case 'compile':
			return m.linux_vm_stage_compile();
		case 'worker':
			return m.linux_vm_stage_worker();
		case 'memory':
			return m.linux_vm_stage_memory();
		case 'start':
			return m.linux_vm_stage_start();
	}
}

/** The status line beside the title, or null while nothing has run. */
export function phaseLabel(
	phase: LinuxVmPhase,
	progress: LinuxVmBootProgress | null,
): string | null {
	switch (phase) {
		case 'preparing':
		case 'booting':
			return bootProgressLabel(progress ?? { stage: 'session' });
		case 'running':
			return m.linux_vm_status_running();
		case 'stopping':
			return m.linux_vm_status_stopping();
		case 'stopped':
			return m.linux_vm_status_stopped();
		case 'failed':
			return m.linux_vm_boot_failed();
		case 'idle':
			return null;
	}
}

export function startupLabel(startup: LinuxVmStartupState | null): string | null {
	switch (startup?.status) {
		case 'running':
			return m.linux_vm_startup_running({ step: startup.step, total: startup.total });
		case 'succeeded':
			return m.linux_vm_startup_succeeded();
		case 'failed':
			return m.linux_vm_startup_failed({
				step: startup.step,
				total: startup.total,
				line: startup.line,
			});
		default:
			return null;
	}
}
