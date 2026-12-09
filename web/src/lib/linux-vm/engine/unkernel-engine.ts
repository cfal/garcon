import {
	bundledBoot,
	checkSupport,
	createKernel,
	loadKernelModule,
	resetDataDisk,
	type BootProgress,
	type DownloadProgress,
	type KernelHandle,
	type PtyEnd,
} from 'unkernel/web';
import {
	LinuxVmDiskBusyError,
	type LinuxVmBootProgress,
	type LinuxVmBootRequest,
	type LinuxVmDataDisk,
	type LinuxVmDesktop,
	type LinuxVmEngine,
	type LinuxVmExit,
	type LinuxVmMachine,
	type LinuxVmSupport,
} from '$lib/linux-vm/session/linux-vm-machine.js';
import type { StartupCommandResult } from '$lib/linux-vm/startup/startup-script-runner.js';
import { acquireDataDiskLock, type DataDiskLock } from './data-disk-lock.js';

/** The IndexedDB store of the persistent disk, kept apart from other unkernel pages on the origin. */
const DATA_DISK_NAME = 'garcon-linux-vm';
/** How long a startup command waits for the guest's terminal server, which starts late in a cold boot. */
const GUEST_READY_TIMEOUT_MS = 120_000;
const STOP_SYNC_TIMEOUT_MS = 5_000;

// Session URLs carry a per-boot capability, so the HTTP cache never reuses the
// kernel; compiled modules are kept for the page's lifetime instead.
const kernelModules = new Map<string, Promise<WebAssembly.Module>>();

function loadKernel(
	request: LinuxVmBootRequest,
	onDownload: (progress: DownloadProgress) => void,
): Promise<WebAssembly.Module> {
	const cached = kernelModules.get(request.kernelKey);
	if (cached) return cached;
	const loading = loadKernelModule(request.kernelUrl, {
		what: 'kernel',
		onProgress: onDownload,
		signal: request.signal,
	});
	kernelModules.set(request.kernelKey, loading);
	loading.catch(() => {
		if (kernelModules.get(request.kernelKey) === loading) kernelModules.delete(request.kernelKey);
	});
	return loading;
}

function bootProgress(progress: BootProgress): LinuxVmBootProgress | null {
	switch (progress.stage) {
		case 'download':
			return { stage: 'download', loaded: progress.loaded, total: progress.total };
		case 'compile':
			return { stage: 'compile' };
		case 'worker':
			return { stage: 'worker' };
		case 'memory':
			return { stage: 'memory' };
		case 'instantiate':
		case 'start':
			return { stage: 'start' };
		default:
			return null;
	}
}

function bootCommandLine(module: WebAssembly.Module, desktop: boolean): string {
	const bundled = bundledBoot(module).cmdline;
	if (!bundled) throw new Error('The Linux kernel carries no boot command line');
	// The `cmdline` option replaces the bundled one, so the Wayland flag is appended
	// to it, as unkernel's own page does:
	// https://github.com/pithings/unkernel/blob/0de96fdaf0eb216e63bee9013f7e59dd2b897eb8/web/src/boot.ts#L1842-L1850
	return desktop ? `${bundled} kw.wayland=1` : bundled;
}

function commandResult(end: PtyEnd): StartupCommandResult {
	if (end.type === 'exit') return { exitCode: end.code, signal: null };
	if (end.type === 'signal') return { exitCode: null, signal: end.signal };
	return { exitCode: null, signal: null };
}

async function pump(stream: ReadableStream<Uint8Array>, onOutput: (bytes: Uint8Array) => void) {
	const reader = stream.getReader();
	try {
		for (;;) {
			const { done, value } = await reader.read();
			if (done) return;
			onOutput(value);
		}
	} finally {
		reader.releaseLock();
	}
}

class UnkernelMachine implements LinuxVmMachine {
	readonly exited: Promise<LinuxVmExit>;

	constructor(
		private readonly vm: KernelHandle,
		readonly dataDisk: LinuxVmDataDisk,
		private readonly desktop: boolean,
	) {
		this.exited = vm.exited.then(({ code, reason }) => ({ code, reason }));
	}

	write(data: string): void {
		this.vm.write(data);
	}

	resize(cols: number, rows: number): void {
		this.vm.resize(cols, rows);
	}

	async run(
		command: string,
		onOutput: (bytes: Uint8Array) => void,
		signal: AbortSignal,
	): Promise<StartupCommandResult> {
		const program = await this.vm.spawn('sh', ['-c', command], {
			pty: false,
			user: 'root',
			timeout: GUEST_READY_TIMEOUT_MS,
			signal,
		});
		const kill = () => program.kill('KILL');
		signal.addEventListener('abort', kill, { once: true });
		try {
			// Both pipes share one connection, so both are read until the program exits.
			await Promise.all([pump(program.stdout, onOutput), pump(program.stderr, onOutput)]);
			return commandResult(await program.ended);
		} finally {
			signal.removeEventListener('abort', kill);
		}
	}

	async openDesktop(): Promise<LinuxVmDesktop> {
		if (!this.desktop) throw new Error('This machine was booted without a desktop');
		const { openWaylandDesktop } = await import('./wayland-desktop.js');
		return openWaylandDesktop(this.vm);
	}

	async stop(): Promise<void> {
		// stop() does not shut the guest down, so its file systems are flushed first.
		await this.vm.sync({ timeout: STOP_SYNC_TIMEOUT_MS }).catch(() => false);
		await this.vm.stop({ reason: 'stopped' });
	}
}

/**
 * Boots unkernel in a Web Worker, so a busy guest never blocks Garcon's page.
 * Garcon is not cross-origin isolated, so the worker gets one CPU and talks to
 * the page through messages; the data disk, the Wisp network and the Wayland
 * buffers all work over that transport. The persistent disk lives in IndexedDB
 * rather than OPFS so the page can reset it without a worker of its own.
 */
class UnkernelEngine implements LinuxVmEngine {
	async checkSupport(): Promise<LinuxVmSupport> {
		const report = await checkSupport();
		return { ok: report.ok, problems: report.problems };
	}

	async boot(request: LinuxVmBootRequest): Promise<LinuxVmMachine> {
		const lock = await acquireDataDiskLock(DATA_DISK_NAME);
		try {
			const machine = await this.#boot(request, lock);
			void machine.exited.finally(() => lock.release());
			return machine;
		} catch (error) {
			lock.release();
			throw error;
		}
	}

	async #boot(request: LinuxVmBootRequest, lock: DataDiskLock): Promise<UnkernelMachine> {
		const onProgress = (progress: BootProgress) => {
			const mapped = bootProgress(progress);
			if (mapped) request.onProgress(mapped);
		};
		const module = await loadKernel(request, (progress) => {
			onProgress(progress);
			if (progress.done) request.onProgress({ stage: 'compile' });
		});
		const vm = await createKernel({
			worker: true,
			kernel: module,
			cmdline: bootCommandLine(module, request.desktop),
			distro: request.distroUrl,
			disks: [
				{
					kind: 'data',
					template: 'bundled',
					name: DATA_DISK_NAME,
					mode: lock.held ? 'persistent' : 'snapshot',
				},
			],
			net: { kind: 'net', backend: { kind: 'wisp', servers: [request.networkUrl] } },
			shm: request.desktop,
			consoleSize: { cols: request.consoleSize.cols, rows: request.consoleSize.rows },
			onOutput: request.onOutput,
			onProgress,
			signal: request.signal,
			log: (line) => console.debug(line),
		});
		return new UnkernelMachine(vm, lock.held ? 'persistent' : 'memory', request.desktop);
	}

	async resetDisk(): Promise<void> {
		const lock = await acquireDataDiskLock(DATA_DISK_NAME);
		if (!lock.held) throw new LinuxVmDiskBusyError();
		try {
			await resetDataDisk({ name: DATA_DISK_NAME });
		} finally {
			lock.release();
		}
	}
}

export function createUnkernelEngine(): LinuxVmEngine {
	return new UnkernelEngine();
}
