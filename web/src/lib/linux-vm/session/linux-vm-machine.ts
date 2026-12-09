import type { LinuxVmDistro } from '$shared/linux-vm';
import type { StartupScriptHost } from '$lib/linux-vm/startup/startup-script-runner.js';

/** Boot progress, in order; `download` repeats while the kernel streams. */
export type LinuxVmBootProgress =
	| { readonly stage: 'session' }
	| { readonly stage: 'download'; readonly loaded: number; readonly total: number }
	| { readonly stage: 'compile' }
	| { readonly stage: 'worker' }
	| { readonly stage: 'memory' }
	| { readonly stage: 'start' };

export interface LinuxVmBootRequest {
	readonly distro: LinuxVmDistro;
	readonly kernelUrl: string;
	/** Identifies the kernel bytes across sessions, whose URLs differ, so a compiled kernel is reused. */
	readonly kernelKey: string;
	readonly distroUrl: string;
	readonly networkUrl: string;
	readonly consoleSize: { readonly cols: number; readonly rows: number };
	/** Boots with the Wayland relay and shared memory the desktop needs. */
	readonly desktop: boolean;
	readonly signal: AbortSignal;
	onOutput(bytes: Uint8Array): void;
	onProgress(progress: LinuxVmBootProgress): void;
}

export interface LinuxVmExit {
	readonly code: number;
	readonly reason: string;
}

/**
 * Where the guest's root changes go: the persistent disk, or memory only while
 * another browser tab holds the persistent disk.
 */
export type LinuxVmDataDisk = 'persistent' | 'memory';

export interface LinuxVmDesktop {
	/** The element wland draws windows into; its owner moves it between hosts. */
	readonly element: HTMLElement;
	readonly windowCount: number;
	onWindowsChange(listener: () => void): () => void;
	dispose(): void;
}

export interface LinuxVmMachine extends StartupScriptHost {
	readonly dataDisk: LinuxVmDataDisk;
	/** Settles once the kernel has exited, however it ended. */
	readonly exited: Promise<LinuxVmExit>;
	write(data: string): void;
	resize(cols: number, rows: number): void;
	/** Starts the Wayland compositor; only for a machine booted with `desktop`. */
	openDesktop(): Promise<LinuxVmDesktop>;
	/** Flushes the guest's disks and stops the kernel; resolves once it has exited. */
	stop(): Promise<void>;
}

export interface LinuxVmSupport {
	readonly ok: boolean;
	readonly problems: readonly string[];
}

export interface LinuxVmEngine {
	checkSupport(): Promise<LinuxVmSupport>;
	boot(request: LinuxVmBootRequest): Promise<LinuxVmMachine>;
	/** Forgets the persistent disk; rejects with LinuxVmDiskBusyError while a tab holds it. */
	resetDisk(): Promise<void>;
}

export class LinuxVmDiskBusyError extends Error {
	constructor() {
		super('The Linux disk is in use by another tab');
		this.name = 'LinuxVmDiskBusyError';
	}
}
