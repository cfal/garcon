import type { ITheme } from '@xterm/xterm';
import { LOCAL_EXECUTOR_ID } from '$shared/executors';
import type { LinuxVmDistro, LinuxVmDistroAsset, LinuxVmSession } from '$shared/linux-vm';
import {
	createLinuxVmSession,
	deleteLinuxVmSession,
	linuxVmSessionUrls,
	type LinuxVmSessionUrls,
} from '$lib/api/linux-vm.js';
import * as m from '$lib/paraglide/messages.js';
import type {
	TerminalRuntime,
	TerminalRuntimeOptions,
} from '$lib/terminal/runtime/terminal-runtime.svelte.js';
import type { PortableSingletonController } from '$lib/workspace/portable-singleton-controller.js';
import {
	parseStartupScript,
	STARTUP_SCRIPT_MAX_LENGTH,
} from '$lib/linux-vm/startup/startup-script.js';
import {
	runStartupScript,
	type StartupCommandResult,
} from '$lib/linux-vm/startup/startup-script-runner.js';
import {
	readStartupScripts,
	saveStartupScripts,
	type StartupScriptPersistence,
	type StartupScripts,
} from '$lib/linux-vm/startup/startup-script-store.js';
import {
	readLinuxVmPreferences,
	saveLinuxVmPreferences,
	type LinuxVmPreferencesPersistence,
} from './linux-vm-preferences.js';
import {
	LinuxVmDiskBusyError,
	type LinuxVmBootProgress,
	type LinuxVmDataDisk,
	type LinuxVmDesktop,
	type LinuxVmEngine,
	type LinuxVmExit,
	type LinuxVmMachine,
	type LinuxVmSupport,
} from './linux-vm-machine.js';

export type LinuxVmPhase =
	'idle' | 'preparing' | 'booting' | 'running' | 'stopping' | 'stopped' | 'failed';

export type LinuxVmView = 'console' | 'desktop';

export type LinuxVmStartupState =
	| { readonly status: 'running'; readonly step: number; readonly total: number }
	| { readonly status: 'succeeded' }
	| { readonly status: 'failed'; readonly step: number; readonly total: number; readonly line: number }
	| { readonly status: 'cancelled' };

/** The console renderer the controller owns; the panel moves it between hosts. */
export type LinuxVmConsole = Pick<
	TerminalRuntime,
	| 'write'
	| 'attach'
	| 'park'
	| 'focus'
	| 'scheduleFit'
	| 'applyTheme'
	| 'applyFontSize'
	| 'applyFontPreference'
	| 'dispose'
> & { readonly terminal: { readonly cols: number; readonly rows: number } };

export interface LinuxVmSessionsPort {
	create(executorId: string, signal: AbortSignal): Promise<LinuxVmSession>;
	remove(sessionId: string): Promise<void>;
	urls(session: LinuxVmSession, distro: LinuxVmDistroAsset): LinuxVmSessionUrls;
}

export interface LinuxVmExecutorsPort {
	networkProxyAvailable(executorId: string): boolean;
	label(executorId: string): string;
}

export interface LinuxVmConsoleTheme {
	readonly theme: ITheme;
	register(runtime: { applyTheme(theme: ITheme): void }): () => void;
}

export interface LinuxVmControllerDeps {
	readonly executors: LinuxVmExecutorsPort;
	readonly theme: LinuxVmConsoleTheme;
	readonly sessions?: LinuxVmSessionsPort;
	readonly loadEngine?: () => Promise<LinuxVmEngine>;
	readonly createConsole?: (options: TerminalRuntimeOptions) => Promise<LinuxVmConsole>;
	readonly preferences?: LinuxVmPreferencesPersistence;
	readonly startupScripts?: StartupScriptPersistence;
}

interface LinuxVmRun {
	readonly abort: AbortController;
	session: LinuxVmSession | null;
	sessionReleased: boolean;
	machine: LinuxVmMachine | null;
	desktop: LinuxVmDesktop | null;
	stopDesktopWatch: (() => void) | null;
	stopping: Promise<void> | null;
	finished: boolean;
}

type RunOutcome =
	| { readonly kind: 'exited'; readonly exit: LinuxVmExit }
	| { readonly kind: 'stopped' }
	| { readonly kind: 'failed'; readonly error: unknown };

const DIM = '\x1b[2m';
const BOLD = '\x1b[1m';
const RED = '\x1b[31m';
const GREEN = '\x1b[32m';
const RESET = '\x1b[0m';

const browserSessions: LinuxVmSessionsPort = {
	create: (executorId, signal) => createLinuxVmSession(executorId, signal),
	remove: (sessionId) => deleteLinuxVmSession(sessionId),
	urls: (session, distro) => linuxVmSessionUrls(session, distro),
};

async function loadUnkernelEngine(): Promise<LinuxVmEngine> {
	const { createUnkernelEngine } = await import('$lib/linux-vm/engine/unkernel-engine.js');
	return createUnkernelEngine();
}

async function createTerminalConsole(options: TerminalRuntimeOptions): Promise<LinuxVmConsole> {
	const { createTerminalRuntime } =
		await import('$lib/terminal/runtime/terminal-runtime.svelte.js');
	return createTerminalRuntime(options);
}

function isAbortError(error: unknown): boolean {
	return error instanceof Error && error.name === 'AbortError';
}

function errorMessage(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

function commandStatus(result: StartupCommandResult | null): string {
	if (result?.exitCode !== null && result?.exitCode !== undefined) {
		return m.linux_vm_exit_code({ code: result.exitCode });
	}
	if (result?.signal !== null && result?.signal !== undefined) {
		return m.linux_vm_exit_signal({ signal: result.signal });
	}
	return m.linux_vm_exit_lost();
}

function distroLabel(distro: LinuxVmDistro): string {
	return distro === 'alpine' ? m.linux_vm_distro_alpine() : m.linux_vm_distro_debian();
}

/**
 * Owns the Linux surface: one in-browser machine at a time, the session that
 * lets it reach its disk images and network, its console and desktop, and the
 * startup script run after each boot. The registry keeps it alive while the
 * surface is hidden or moved, so the machine survives; closing the surface
 * disposes it, which stops the machine and releases the session.
 *
 * Every boot is a run fenced by identity: a stop or a newer boot makes an
 * older run's late session, machine or desktop clean itself up instead of
 * publishing.
 */
export class LinuxVmController implements PortableSingletonController {
	distro = $state<LinuxVmDistro>('alpine');
	executorId = $state<string>(LOCAL_EXECUTOR_ID);
	phase = $state<LinuxVmPhase>('idle');
	view = $state<LinuxVmView>('console');
	progress = $state.raw<LinuxVmBootProgress | null>(null);
	error = $state<string | null>(null);
	lastExit = $state.raw<LinuxVmExit | null>(null);
	dataDisk = $state<LinuxVmDataDisk | null>(null);
	startup = $state.raw<LinuxVmStartupState | null>(null);
	support = $state.raw<LinuxVmSupport | null>(null);
	console = $state.raw<LinuxVmConsole | null>(null);
	desktop = $state.raw<LinuxVmDesktop | null>(null);
	desktopWindowCount = $state(0);
	desktopError = $state<string | null>(null);
	diskResetting = $state(false);
	#startupScripts = $state.raw<StartupScripts>({ alpine: '', debian: '' });
	#run: LinuxVmRun | null = null;
	#disposed = false;
	#engine: Promise<LinuxVmEngine> | null = null;
	#consoleRequest: Promise<LinuxVmConsole> | null = null;
	#consoleSize = { cols: 80, rows: 24 };
	#stopTheme: (() => void) | null = null;
	readonly #deps: LinuxVmControllerDeps;
	readonly #sessions: LinuxVmSessionsPort;

	constructor(deps: LinuxVmControllerDeps) {
		this.#deps = deps;
		this.#sessions = deps.sessions ?? browserSessions;
		this.distro = readLinuxVmPreferences(deps.preferences).distro;
		this.#startupScripts = readStartupScripts(deps.startupScripts);
	}

	get active(): boolean {
		return (
			this.phase === 'preparing' ||
			this.phase === 'booting' ||
			this.phase === 'running' ||
			this.phase === 'stopping'
		);
	}

	get executorAvailable(): boolean {
		return this.#deps.executors.networkProxyAvailable(this.executorId);
	}

	get unsupported(): boolean {
		return this.support?.ok === false;
	}

	get canBoot(): boolean {
		return !this.active && !this.diskResetting && !this.unsupported && this.executorAvailable;
	}

	get canResetDisk(): boolean {
		return !this.active && !this.diskResetting;
	}

	startupScript(distro: LinuxVmDistro): string {
		return this.#startupScripts[distro];
	}

	saveStartupScript(distro: LinuxVmDistro, text: string): void {
		this.#startupScripts = {
			...this.#startupScripts,
			[distro]: text.slice(0, STARTUP_SCRIPT_MAX_LENGTH),
		};
		saveStartupScripts(this.#startupScripts, this.#deps.startupScripts);
	}

	selectDistro(distro: LinuxVmDistro): void {
		if (this.active || distro === this.distro) return;
		this.distro = distro;
		saveLinuxVmPreferences({ distro }, this.#deps.preferences);
	}

	selectExecutor(executorId: string): void {
		if (this.active) return;
		this.executorId = executorId;
	}

	showView(view: LinuxVmView): void {
		this.view = view === 'desktop' && !this.desktop ? 'console' : view;
	}

	setProjectState(): void {}

	setPresentationVisible(visible: boolean): void {
		if (visible && !this.support) void this.#checkSupport().catch(() => undefined);
	}

	async boot(): Promise<void> {
		if (!this.canBoot || this.#disposed) return;
		const run: LinuxVmRun = {
			abort: new AbortController(),
			session: null,
			sessionReleased: false,
			machine: null,
			desktop: null,
			stopDesktopWatch: null,
			stopping: null,
			finished: false,
		};
		const { distro, executorId } = this;
		this.#run = run;
		this.phase = 'preparing';
		this.progress = { stage: 'session' };
		this.error = null;
		this.lastExit = null;
		this.dataDisk = null;
		this.startup = null;
		this.desktopError = null;
		try {
			const engine = await this.#loadEngine();
			const support = await this.#checkSupport();
			if (!support.ok) throw new Error(m.linux_vm_unsupported());
			const terminal = await this.#ensureConsole();
			this.#throwIfStale(run);
			run.session = await this.#sessions.create(executorId, run.abort.signal);
			this.#throwIfStale(run);
			const asset = run.session.release.distros.find((entry) => entry.name === distro);
			if (!asset) throw new Error(m.linux_vm_distro_unavailable({ distro: distroLabel(distro) }));
			const urls = this.#sessions.urls(run.session, asset);
			const { kernel } = run.session.release;
			this.phase = 'booting';
			terminal.write(
				`\r\n${BOLD}${m.linux_vm_console_booting({
					distro: distroLabel(distro),
					executor: this.#deps.executors.label(executorId),
				})}${RESET}\r\n`,
			);
			const decoder = new TextDecoder();
			const machine = await engine.boot({
				distro,
				kernelUrl: urls.kernel,
				kernelKey: `${run.session.release.version}/${kernel.file}/${kernel.size}`,
				distroUrl: urls.distro,
				networkUrl: urls.network,
				consoleSize: this.#consoleSize,
				desktop: distro === 'debian',
				signal: run.abort.signal,
				onOutput: (bytes) => {
					if (this.#run === run) terminal.write(decoder.decode(bytes, { stream: true }));
				},
				onProgress: (progress) => {
					if (this.#run === run && this.phase === 'booting') this.progress = progress;
				},
			});
			run.machine = machine;
			void machine.exited.then(
				(exit) => this.#finishRun(run, { kind: 'exited', exit }),
				(error: unknown) => this.#finishRun(run, { kind: 'failed', error }),
			);
			if (this.#run !== run) {
				void machine.stop().catch(() => undefined);
				return;
			}
			this.phase = 'running';
			this.progress = null;
			this.dataDisk = machine.dataDisk;
			machine.resize(this.#consoleSize.cols, this.#consoleSize.rows);
			if (distro === 'debian') void this.#openDesktop(run, machine);
			void this.#runStartupScript(run, machine, distro, terminal);
		} catch (error) {
			if (this.#run !== run || run.abort.signal.aborted || isAbortError(error)) {
				this.#releaseRun(run);
				return;
			}
			this.#finishRun(run, { kind: 'failed', error });
		}
	}

	stop(): Promise<void> {
		const run = this.#run;
		if (!run) return Promise.resolve();
		run.stopping ??= this.#stopRun(run);
		return run.stopping;
	}

	async #stopRun(run: LinuxVmRun): Promise<void> {
		run.abort.abort();
		const machine = run.machine;
		if (!machine) {
			this.#finishRun(run, { kind: 'stopped' });
			return;
		}
		this.phase = 'stopping';
		try {
			await machine.stop();
		} catch (error) {
			console.warn('Linux VM stop failed', error);
		}
		this.#finishRun(run, { kind: 'stopped' });
	}

	async restart(): Promise<void> {
		await this.stop();
		await this.boot();
	}

	/** Forgets the persistent disk; rejects with a displayable message. */
	async resetDisk(): Promise<void> {
		if (!this.canResetDisk) return;
		this.diskResetting = true;
		try {
			const engine = await this.#loadEngine();
			await engine.resetDisk();
		} catch (error) {
			throw new Error(
				error instanceof LinuxVmDiskBusyError ? m.linux_vm_disk_busy() : errorMessage(error),
				{ cause: error },
			);
		} finally {
			this.diskResetting = false;
		}
	}

	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		const run = this.#run;
		this.#run = null;
		if (run) {
			run.abort.abort();
			const machine = run.machine;
			if (machine) {
				// Releases the session only after the machine stops using its network.
				void machine
					.stop()
					.catch(() => undefined)
					.finally(() => this.#releaseRun(run));
			} else {
				this.#releaseRun(run);
			}
		}
		this.#stopTheme?.();
		this.#stopTheme = null;
		this.console?.dispose();
		this.console = null;
		this.desktop = null;
	}

	#loadEngine(): Promise<LinuxVmEngine> {
		this.#engine ??= (this.#deps.loadEngine ?? loadUnkernelEngine)().catch((error: unknown) => {
			this.#engine = null;
			throw error;
		});
		return this.#engine;
	}

	async #checkSupport(): Promise<LinuxVmSupport> {
		if (this.support) return this.support;
		const support = await (await this.#loadEngine()).checkSupport();
		this.support = support;
		return support;
	}

	#ensureConsole(): Promise<LinuxVmConsole> {
		this.#consoleRequest ??= (this.#deps.createConsole ?? createTerminalConsole)({
			initialTheme: this.#deps.theme.theme,
			onInput: (data) => this.#run?.machine?.write(data),
			onResize: (size) => {
				this.#consoleSize = size;
				this.#run?.machine?.resize(size.cols, size.rows);
			},
			onOutputDrained: () => undefined,
		}).then(
			(terminal) => {
				if (this.#disposed) {
					terminal.dispose();
					throw new DOMException('The Linux surface was closed', 'AbortError');
				}
				this.#stopTheme = this.#deps.theme.register(terminal);
				this.#consoleSize = { cols: terminal.terminal.cols, rows: terminal.terminal.rows };
				this.console = terminal;
				return terminal;
			},
			(error: unknown) => {
				this.#consoleRequest = null;
				throw error;
			},
		);
		return this.#consoleRequest;
	}

	#throwIfStale(run: LinuxVmRun): void {
		if (this.#run !== run || run.abort.signal.aborted) {
			throw new DOMException('The Linux boot was superseded', 'AbortError');
		}
	}

	async #openDesktop(run: LinuxVmRun, machine: LinuxVmMachine): Promise<void> {
		let desktop: LinuxVmDesktop;
		try {
			desktop = await machine.openDesktop();
		} catch (error) {
			if (this.#run === run) this.desktopError = errorMessage(error);
			return;
		}
		if (this.#run !== run || run.finished) {
			desktop.dispose();
			return;
		}
		run.desktop = desktop;
		this.desktop = desktop;
		this.desktopWindowCount = desktop.windowCount;
		let shownOnce = false;
		run.stopDesktopWatch = desktop.onWindowsChange(() => {
			if (this.#run !== run) return;
			this.desktopWindowCount = desktop.windowCount;
			// The first window of a boot brings the desktop forward; later ones leave the view alone.
			if (!shownOnce && desktop.windowCount > 0) {
				shownOnce = true;
				this.view = 'desktop';
			}
		});
	}

	async #runStartupScript(
		run: LinuxVmRun,
		machine: LinuxVmMachine,
		distro: LinuxVmDistro,
		terminal: LinuxVmConsole,
	): Promise<void> {
		const commands = parseStartupScript(this.#startupScripts[distro]);
		if (commands.length === 0) return;
		const total = commands.length;
		const decoder = new TextDecoder();
		this.startup = { status: 'running', step: 1, total };
		const outcome = await runStartupScript(
			commands,
			machine,
			(event) => {
				if (this.#run !== run) return;
				if (event.type === 'output') {
					terminal.write(decoder.decode(event.bytes, { stream: true }));
					return;
				}
				this.startup = { status: 'running', step: event.index + 1, total };
				terminal.write(
					`\r\n${DIM}${m.linux_vm_console_startup_step({
						step: event.index + 1,
						total,
						command: event.command.command,
					})}${RESET}\r\n`,
				);
			},
			run.abort.signal,
		);
		if (this.#run !== run) return;
		if (outcome.status === 'succeeded') {
			this.startup = { status: 'succeeded' };
			terminal.write(`${GREEN}${m.linux_vm_console_startup_done()}${RESET}\r\n`);
		} else if (outcome.status === 'failed') {
			const step = commands.indexOf(outcome.command) + 1;
			this.startup = { status: 'failed', step, total, line: outcome.command.line };
			const status = outcome.error ?? commandStatus(outcome.result);
			terminal.write(
				`${RED}${m.linux_vm_console_startup_failed({ step, total, line: outcome.command.line, status })}${RESET}\r\n`,
			);
		} else {
			this.startup = { status: 'cancelled' };
		}
	}

	#finishRun(run: LinuxVmRun, outcome: RunOutcome): void {
		if (run.finished) {
			this.#releaseRun(run);
			return;
		}
		run.finished = true;
		run.abort.abort();
		this.#releaseRun(run);
		if (this.#run !== run) return;
		this.#run = null;
		this.progress = null;
		this.desktop = null;
		this.desktopWindowCount = 0;
		this.view = 'console';
		if (this.startup?.status === 'running') this.startup = { status: 'cancelled' };
		if (outcome.kind === 'failed') {
			this.phase = 'failed';
			this.error = errorMessage(outcome.error);
			return;
		}
		this.phase = 'stopped';
		// A requested stop is not news; an exit the guest chose (poweroff, a panic) is.
		if (outcome.kind === 'exited' && !run.stopping) this.lastExit = outcome.exit;
	}

	/** Releases what a run holds; safe to call again as late resources arrive. */
	#releaseRun(run: LinuxVmRun): void {
		run.stopDesktopWatch?.();
		run.stopDesktopWatch = null;
		run.desktop?.dispose();
		run.desktop = null;
		if (run.session && !run.sessionReleased) {
			run.sessionReleased = true;
			void this.#sessions.remove(run.session.sessionId).catch(() => undefined);
		}
	}
}
