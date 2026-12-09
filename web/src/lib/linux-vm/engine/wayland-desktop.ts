import type { KernelHandle, ShmFile } from 'unkernel/web';
import { createStreamLink, createWland, type HandleSource, type Wland } from 'wland/client';
import type { LinuxVmDesktop } from '$lib/linux-vm/session/linux-vm-machine.js';

/** The host vsock port the guest's relay dials (`wlandr --link vsock:2:1023`). */
const WAYLAND_PORT = 1023;

/**
 * Reads the relay's buffers from guest memory. Without a cross-origin isolated
 * page the kernel worker's memory is not shared, so `inPlace` is false and
 * every damaged span is copied through the worker; views stay as the fast path
 * for an isolated page. Follows the SDK's Wayland guide:
 * https://github.com/pithings/unkernel/blob/0de96fdaf0eb216e63bee9013f7e59dd2b897eb8/docs/1.sdk/13.wayland.md
 */
function guestBuffers(shm: NonNullable<KernelHandle['shm']>): HandleSource<ShmFile> {
	return {
		open: (handle) => {
			// The guest's relay exports through /dev/kwshm; procfd handles belong to a host relay.
			if (handle.kind !== 'kwshm')
				throw new Error(`Unsupported Wayland buffer handle: ${handle.kind}`);
			return shm.openId(handle.id);
		},
		view(file, offset, length) {
			if (!file.inPlace) return null;
			try {
				return file.views(offset, length);
			} catch {
				// EAGAIN: the guest is replacing the pages; wland falls back to read().
				return null;
			}
		},
		read: async (file, offset, dst) => dst.set(await file.read(offset, dst.length)),
		close: (file) => void file.close(),
	};
}

export async function openWaylandDesktop(
	vm: Pick<KernelHandle, 'vsock' | 'shm'>,
): Promise<LinuxVmDesktop> {
	if (!vm.vsock || !vm.shm) throw new Error('The kernel has no vsock or shared memory');
	const element = document.createElement('div');
	element.style.cssText = 'position:relative;width:100%;height:100%;overflow:hidden';
	element.dataset.linuxVmDesktop = '';
	const listeners = new Set<() => void>();
	const listener = vm.vsock.listen(WAYLAND_PORT);
	let started: Wland;
	try {
		started = await createWland({
			container: element,
			link: createStreamLink(listener),
			buffers: guestBuffers(vm.shm),
			onWindowsChange: () => {
				for (const notify of listeners) notify();
			},
		});
	} catch (error) {
		listener.close();
		throw error;
	}
	return {
		element,
		get windowCount() {
			return started.windows().length;
		},
		onWindowsChange(notify) {
			listeners.add(notify);
			return () => listeners.delete(notify);
		},
		dispose() {
			listeners.clear();
			// Disposing wland closes its link, and with it the vsock listener.
			started.dispose();
			element.remove();
		},
	};
}
