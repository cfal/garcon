import { describe, expect, it, vi } from 'vitest';
import { CompositeRendererProvider } from '../composite-renderer-provider.js';
import { SurfaceFrameBridge } from '../surface-frame-context.js';

function child(primary = false) {
	return { primary, attach: vi.fn(), detach: vi.fn(), focusPrimary: vi.fn() };
}

describe('CompositeRendererProvider', () => {
	it('registers once with the frame bridge and delegates attach and detach to visible children', async () => {
		const bridge = new SurfaceFrameBridge();
		const composite = new CompositeRendererProvider();
		const editor = child(true);
		const graph = child();
		composite.register(editor);
		composite.register(graph);
		const release = bridge.provideRenderer(composite);
		await bridge.activate();
		expect(editor.attach).toHaveBeenCalledTimes(1);
		expect(graph.attach).toHaveBeenCalledTimes(1);
		bridge.deactivate();
		expect(editor.detach).toHaveBeenCalledTimes(1);
		expect(graph.detach).toHaveBeenCalledTimes(1);
		release();
	});

	it('attaches a child mounted after activation and detaches it when it unmounts', async () => {
		const composite = new CompositeRendererProvider();
		await composite.attach();
		const late = child();
		const unregister = composite.register(late);
		await vi.waitFor(() => expect(late.attach).toHaveBeenCalledTimes(1));
		unregister();
		expect(late.detach).toHaveBeenCalledTimes(1);
		composite.detach();
		expect(late.detach).toHaveBeenCalledTimes(1);
	});

	it('does not attach children while hidden', () => {
		const composite = new CompositeRendererProvider();
		const hidden = child();
		composite.register(hidden);
		expect(hidden.attach).not.toHaveBeenCalled();
	});

	it('defers primary focus until the primary child is registered', async () => {
		const composite = new CompositeRendererProvider();
		await composite.attach();
		composite.focusPrimary();
		const editor = child(true);
		composite.register(editor);
		await vi.waitFor(() => expect(editor.focusPrimary).toHaveBeenCalledTimes(1));
	});

	it('keeps a single bridge registration when children change', async () => {
		const bridge = new SurfaceFrameBridge();
		const composite = new CompositeRendererProvider();
		const editor = child(true);
		bridge.provideRenderer(composite);
		await bridge.activate();
		const unregister = composite.register(editor);
		await vi.waitFor(() => expect(editor.attach).toHaveBeenCalledTimes(1));
		unregister();
		composite.register(editor);
		await vi.waitFor(() => expect(editor.attach).toHaveBeenCalledTimes(2));
		expect(bridge.focusPrimary()).toBe(true);
		expect(editor.focusPrimary).toHaveBeenCalled();
	});
});
