import { describe, expect, it, vi } from 'vitest';
import { LinuxVmDiskBusyError } from '../linux-vm-machine.js';
import { linuxVmHarness as harness } from './linux-vm-test-harness.js';

describe('LinuxVmController', () => {
	it('boots through a minted session, then stops and releases it', async () => {
		const h = harness();
		const boot = h.controller.boot();
		expect(h.controller.phase).toBe('preparing');
		await boot;
		expect(h.controller.phase).toBe('running');
		expect(h.created).toEqual(['local']);
		const request = h.bootRequests[0]!;
		expect(request).toMatchObject({
			distro: 'alpine',
			desktop: false,
			kernelKey: 'synthetic/unkernel.wasm/10',
			consoleSize: { cols: 100, rows: 30 },
		});
		expect(request.distroUrl).toMatch(/alpine\.erofs$/);
		expect(request.networkUrl).toMatch(/^wss:\/\/garcon\.test\/s\/.*\/network\/$/);
		expect(h.output()).toContain('Booting Alpine, online through Local');
		expect(h.controller.dataDisk).toBe('persistent');

		request.onOutput(new TextEncoder().encode('Welcome to Alpine'));
		expect(h.output()).toContain('Welcome to Alpine');
		h.consoleOptions().onInput('ls\r');
		h.consoleOptions().onResize({ cols: 120, rows: 40 });
		const machine = h.machines[0]!;
		expect(machine.written).toEqual(['ls\r']);
		expect(machine.resized.at(-1)).toEqual([120, 40]);

		await h.controller.stop();
		expect(machine.stops).toBe(1);
		expect(h.controller.phase).toBe('stopped');
		expect(h.controller.lastExit).toBeNull();
		expect(h.removed).toEqual([h.bootRequests[0]!.networkUrl.split('/')[4]]);
	});

	it('reports an exit the guest chose and releases the session', async () => {
		const h = harness();
		await h.controller.boot();
		h.machines[0]!.powerOff();
		await vi.waitFor(() => expect(h.controller.phase).toBe('stopped'));
		expect(h.controller.lastExit).toEqual({ code: 0, reason: 'halt' });
		expect(h.removed).toHaveLength(1);
	});

	it('runs the startup script after boot and stops at the failing line', async () => {
		const h = harness({
			startup: '# setup\nRUN apk add htop\nRUN false\nRUN echo never',
			results: { false: { exitCode: 1, signal: null } },
		});
		await h.controller.boot();
		await vi.waitFor(() => expect(h.controller.startup?.status).toBe('failed'));
		expect(h.machines[0]!.commands).toEqual(['apk add htop', 'false']);
		expect(h.controller.startup).toEqual({ status: 'failed', step: 2, total: 3, line: 3 });
		expect(h.output()).toContain('Startup command 1 of 3: apk add htop');
		expect(h.output()).toContain('ran apk add htop');
		expect(h.output()).toContain('Startup command 2 of 3 failed (line 3): exit code 1');
	});

	it('cancels a boot whose session is still being minted and releases the late session', async () => {
		const h = harness();
		h.holdSessions();
		const boot = h.controller.boot();
		await vi.waitFor(() => expect(h.created).toHaveLength(1));
		await h.controller.stop();
		expect(h.controller.phase).toBe('stopped');
		h.releaseSession();
		await boot;
		expect(h.engine.boot).not.toHaveBeenCalled();
		expect(h.removed).toHaveLength(1);
		expect(h.controller.phase).toBe('stopped');
	});

	it('stops a kernel that finished booting after its run was stopped', async () => {
		const h = harness();
		const gate = h.gateBoot();
		const boot = h.controller.boot();
		await vi.waitFor(() => expect(h.controller.phase).toBe('booting'));
		expect(h.controller.progress).toEqual({ stage: 'download', loaded: 5, total: 10 });
		const stop = h.controller.stop();
		gate.resolve();
		await Promise.all([boot, stop]);
		expect(h.controller.phase).toBe('stopped');
		expect(h.removed).toHaveLength(1);
	});

	it('marks a failed boot and releases its session', async () => {
		const h = harness();
		h.engine.boot.mockRejectedValueOnce(new Error('kernel download failed'));
		await h.controller.boot();
		expect(h.controller.phase).toBe('failed');
		expect(h.controller.error).toBe('kernel download failed');
		expect(h.removed).toHaveLength(1);
		expect(h.controller.canBoot).toBe(true);
	});

	it('refuses to boot without JSPI or without a network executor', async () => {
		const unsupported = harness({ supported: false });
		unsupported.controller.setPresentationVisible(true);
		await vi.waitFor(() => expect(unsupported.controller.unsupported).toBe(true));
		expect(unsupported.controller.canBoot).toBe(false);
		await unsupported.controller.boot();
		expect(unsupported.created).toEqual([]);

		const offline = harness({ available: false });
		expect(offline.controller.canBoot).toBe(false);
		await offline.controller.boot();
		expect(offline.created).toEqual([]);
	});

	it('opens the Debian desktop, shows it for the first window, and closes it on stop', async () => {
		const h = harness({ distro: 'debian' });
		await h.controller.boot();
		expect(h.bootRequests[0]!.desktop).toBe(true);
		await vi.waitFor(() => expect(h.controller.desktop).not.toBeNull());
		expect(h.controller.view).toBe('console');
		const desktop = h.machines[0]!.desktop;
		desktop.openWindow();
		expect(h.controller.view).toBe('desktop');
		expect(h.controller.desktopWindowCount).toBe(1);
		await h.controller.stop();
		expect(desktop.disposed).toBe(true);
		expect(h.controller.desktop).toBeNull();
		expect(h.controller.view).toBe('console');
	});

	it('keeps the selection fixed while a machine runs and persists the distribution', async () => {
		const h = harness();
		h.controller.selectDistro('debian');
		expect(h.preferences()).toBe(JSON.stringify({ distro: 'debian' }));
		await h.controller.boot();
		h.controller.selectDistro('alpine');
		h.controller.selectExecutor('worker');
		expect(h.controller.distro).toBe('debian');
		expect(h.controller.executorId).toBe('local');
		expect(h.controller.canResetDisk).toBe(false);
	});

	it('stops the machine and releases the session when disposed', async () => {
		const h = harness();
		await h.controller.boot();
		h.controller.dispose();
		expect(h.machines[0]!.stops).toBe(1);
		expect(h.consoleDisposed()).toBe(true);
		await vi.waitFor(() => expect(h.removed).toHaveLength(1));
	});

	it('explains a disk reset another tab blocks', async () => {
		const h = harness();
		h.engine.resetDisk.mockRejectedValueOnce(new LinuxVmDiskBusyError());
		await expect(h.controller.resetDisk()).rejects.toThrow(
			'Another browser tab is using the Linux disk',
		);
		expect(h.controller.diskResetting).toBe(false);
		await expect(h.controller.resetDisk()).resolves.toBeUndefined();
		expect(h.engine.resetDisk).toHaveBeenCalledTimes(2);
	});
});
