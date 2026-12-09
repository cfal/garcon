import { vi } from 'vitest';
import type { LinuxVmSession } from '$shared/linux-vm';
import type { TerminalRuntimeOptions } from '$lib/terminal/runtime/terminal-runtime.svelte.js';
import {
	LinuxVmController,
	type LinuxVmConsole,
	type LinuxVmSessionsPort,
} from '../linux-vm-controller.svelte.js';
import type {
	LinuxVmBootRequest,
	LinuxVmDesktop,
	LinuxVmEngine,
	LinuxVmExit,
	LinuxVmMachine,
} from '../linux-vm-machine.js';
import type { StartupCommandResult } from '$lib/linux-vm/startup/startup-script-runner.js';

function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (error: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

function sessionFor(executorId: string, index: number): LinuxVmSession {
	const sessionId = index.toString(16).padStart(64, '0');
	return {
		sessionId,
		executorId,
		assetsPath: `/s/${sessionId}/assets/`,
		networkPath: `/s/${sessionId}/network/`,
		release: {
			version: 'synthetic',
			kernel: { file: 'unkernel.wasm', size: 10 },
			distros: [
				{ name: 'alpine', file: 'alpine.erofs', size: 20 },
				{ name: 'debian', file: 'debian.erofs', size: 30 },
			],
		},
	};
}

export class FakeDesktop implements LinuxVmDesktop {
	readonly element = document.createElement('div');
	windowCount = 0;
	disposed = false;
	#listeners = new Set<() => void>();

	onWindowsChange(listener: () => void): () => void {
		this.#listeners.add(listener);
		return () => this.#listeners.delete(listener);
	}

	openWindow(): void {
		this.windowCount += 1;
		for (const listener of this.#listeners) listener();
	}

	dispose(): void {
		this.disposed = true;
	}
}

export class FakeMachine implements LinuxVmMachine {
	readonly dataDisk = 'persistent' as const;
	readonly #exit = deferred<LinuxVmExit>();
	readonly exited = this.#exit.promise;
	readonly written: string[] = [];
	readonly resized: [number, number][] = [];
	readonly commands: string[] = [];
	readonly desktop = new FakeDesktop();
	results: Record<string, StartupCommandResult> = {};
	stops = 0;

	write(data: string): void {
		this.written.push(data);
	}

	resize(cols: number, rows: number): void {
		this.resized.push([cols, rows]);
	}

	async run(command: string, onOutput: (bytes: Uint8Array) => void): Promise<StartupCommandResult> {
		this.commands.push(command);
		onOutput(new TextEncoder().encode(`ran ${command}\n`));
		return this.results[command] ?? { exitCode: 0, signal: null };
	}

	async openDesktop(): Promise<LinuxVmDesktop> {
		return this.desktop;
	}

	async stop(): Promise<void> {
		this.stops += 1;
		this.#exit.resolve({ code: 0, reason: 'stopped' });
	}

	powerOff(): void {
		this.#exit.resolve({ code: 0, reason: 'halt' });
	}
}

export function linuxVmHarness(
	options: {
		supported?: boolean;
		available?: boolean;
		startup?: string;
		distro?: string;
		results?: Record<string, StartupCommandResult>;
	} = {},
) {
	let sessionCount = 0;
	const created: string[] = [];
	const removed: string[] = [];
	const pendingSessions: ReturnType<typeof deferred<LinuxVmSession>>[] = [];
	let holdSessions = false;
	const sessions = {
		create: vi.fn(async (executorId: string) => {
			created.push(executorId);
			const session = sessionFor(executorId, ++sessionCount);
			if (!holdSessions) return session;
			const pending = deferred<LinuxVmSession>();
			pendingSessions.push(pending);
			return pending.promise.then(() => session);
		}),
		remove: vi.fn(async (sessionId: string) => {
			removed.push(sessionId);
		}),
		urls: (session, distro) => ({
			kernel: `https://garcon.test${session.assetsPath}${session.release.kernel.file}`,
			distro: `https://garcon.test${session.assetsPath}${distro.file}`,
			network: `wss://garcon.test${session.networkPath}`,
		}),
	} satisfies LinuxVmSessionsPort;
	const machines: FakeMachine[] = [];
	const bootRequests: LinuxVmBootRequest[] = [];
	let bootGate: ReturnType<typeof deferred<void>> | null = null;
	const engine = {
		checkSupport: vi.fn(async () => ({
			ok: options.supported ?? true,
			problems: options.supported === false ? ['no JSPI'] : [],
		})),
		boot: vi.fn(async (request: LinuxVmBootRequest) => {
			bootRequests.push(request);
			request.onProgress({ stage: 'download', loaded: 5, total: 10 });
			if (bootGate) await bootGate.promise;
			if (request.signal.aborted) throw new DOMException('aborted', 'AbortError');
			const machine = new FakeMachine();
			machine.results = options.results ?? {};
			machines.push(machine);
			return machine;
		}),
		resetDisk: vi.fn(async () => undefined),
	} satisfies LinuxVmEngine;
	const output: string[] = [];
	let consoleDisposed = false;
	let consoleOptions: TerminalRuntimeOptions | null = null;
	const terminal = {
		terminal: { cols: 100, rows: 30 },
		write: (data: string) => {
			output.push(data);
			return true;
		},
		attach: () => ({ lease: 1, ready: Promise.resolve() }),
		park: () => undefined,
		focus: () => undefined,
		scheduleFit: () => undefined,
		applyTheme: () => undefined,
		applyFontSize: () => undefined,
		applyFontPreference: () => undefined,
		dispose: () => {
			consoleDisposed = true;
		},
	} satisfies LinuxVmConsole;
	let stored = JSON.stringify({ alpine: options.startup ?? '', debian: options.startup ?? '' });
	let preferences = options.distro ? JSON.stringify({ distro: options.distro }) : null;
	const controller = new LinuxVmController({
		executors: {
			networkProxyAvailable: (id) => (options.available ?? true) && id === 'local',
			label: (id) => (id === 'local' ? 'Local' : id),
		},
		theme: { theme: {}, register: () => () => undefined },
		sessions,
		loadEngine: async () => engine,
		createConsole: async (consoleOpts) => {
			consoleOptions = consoleOpts;
			return terminal;
		},
		preferences: {
			read: () => preferences,
			write: (value) => {
				preferences = value;
			},
		},
		startupScripts: {
			read: () => stored,
			write: (value) => {
				stored = value;
			},
		},
	});
	return {
		controller,
		engine,
		sessions,
		created,
		removed,
		machines,
		bootRequests,
		output: () => output.join(''),
		consoleDisposed: () => consoleDisposed,
		consoleOptions: () => consoleOptions!,
		preferences: () => preferences,
		holdSessions(): void {
			holdSessions = true;
		},
		releaseSession(): void {
			pendingSessions.shift()!.resolve(undefined as never);
		},
		gateBoot(): ReturnType<typeof deferred<void>> {
			bootGate = deferred<void>();
			return bootGate;
		},
	};
}
