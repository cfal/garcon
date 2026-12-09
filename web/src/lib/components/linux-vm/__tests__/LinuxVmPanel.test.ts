import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor } from '$lib/executors/__tests__/fixtures';
import { linuxVmHarness } from '$lib/linux-vm/session/__tests__/linux-vm-test-harness';
import { LinuxVmDiskBusyError } from '$lib/linux-vm/session/linux-vm-machine';
import { SurfaceFrameBridge } from '$lib/workspace/surface-frame-context';
import * as m from '$lib/paraglide/messages.js';
import LinuxVmPanel from '../LinuxVmPanel.svelte';

const executors = new ExecutorsStore(async () => [localExecutor]);
const notifications = { info: vi.fn() };
vi.mock('$lib/context', async (original) => ({
	...(await original<typeof import('$lib/context')>()),
	getExecutors: () => executors,
	getNotifications: () => notifications,
	getLocalSettings: () => ({ terminalFontSize: '13', terminalFont: 'default' }),
}));
vi.mock('$lib/workspace/surface-frame-context.js', async (original) => ({
	...(await original<typeof import('$lib/workspace/surface-frame-context.js')>()),
	getSurfaceFrameBridge: () => new SurfaceFrameBridge(),
}));

afterEach(() => {
	cleanup();
	notifications.info.mockReset();
});

function renderPanel(options: Parameters<typeof linuxVmHarness>[0] = {}) {
	const h = linuxVmHarness(options);
	render(LinuxVmPanel, { controller: h.controller, presentation: 'window-main' });
	h.controller.setPresentationVisible(true);
	return h;
}

describe('LinuxVmPanel', () => {
	it('boots from the toolbar and offers Stop and Restart while running', async () => {
		const h = renderPanel({ startup: 'RUN true' });
		expect(screen.getByText(m.linux_vm_idle())).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.linux_vm_boot() }));
		await screen.findByText(m.linux_vm_status_running());
		expect(screen.getByRole('button', { name: m.linux_vm_stop() })).toBeTruthy();
		expect(screen.queryByRole('button', { name: m.linux_vm_boot() })).toBeNull();
		await screen.findByText(m.linux_vm_startup_succeeded());
		await fireEvent.click(screen.getByRole('button', { name: m.linux_vm_stop() }));
		await screen.findByText(m.linux_vm_status_stopped());
		expect(h.removed).toHaveLength(1);
	});

	it('explains why it cannot boot', async () => {
		renderPanel({ supported: false });
		await screen.findByText(m.linux_vm_unsupported());
		expect(screen.getByRole('button', { name: m.linux_vm_boot() }).hasAttribute('disabled')).toBe(
			true,
		);
		cleanup();

		executors.applySnapshot([localExecutor]);
		renderPanel({ available: false });
		expect(screen.getByText(m.linux_vm_executor_unavailable({ executor: 'Local' }))).toBeTruthy();
		expect(screen.getByRole('button', { name: m.linux_vm_boot() }).hasAttribute('disabled')).toBe(
			true,
		);
	});

	it('edits and saves the startup script for the selected distribution', async () => {
		const h = renderPanel();
		await fireEvent.click(screen.getByRole('button', { name: m.linux_vm_startup_script() }));
		const editor = await screen.findByLabelText(m.linux_vm_startup_script_label());
		await fireEvent.input(editor, { target: { value: 'RUN apk add htop' } });
		await fireEvent.click(screen.getByRole('button', { name: m.linux_vm_startup_script_save() }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(h.controller.startupScript('alpine')).toBe('RUN apk add htop');
	});

	it('confirms a disk reset in-app and keeps a refusal in the dialog', async () => {
		const h = renderPanel();
		h.engine.resetDisk.mockRejectedValueOnce(new LinuxVmDiskBusyError());
		await fireEvent.click(screen.getByRole('button', { name: m.linux_vm_reset_disk() }));
		const dialog = await screen.findByRole('dialog');
		const confirm = () =>
			screen
				.getAllByRole('button', { name: m.linux_vm_reset_disk() })
				.find((button) => dialog.contains(button))!;
		await fireEvent.click(confirm());
		await screen.findByText(m.linux_vm_disk_busy());
		await fireEvent.click(confirm());
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(h.engine.resetDisk).toHaveBeenCalledTimes(2);
		expect(notifications.info).toHaveBeenCalledWith(m.linux_vm_reset_disk_done());
	});
});
