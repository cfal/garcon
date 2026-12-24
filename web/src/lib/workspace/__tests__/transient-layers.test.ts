import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { WorkspaceInteractionGate } from '../workspace-interaction-gate.svelte';
import { TransientLayerRegistry } from '../transient-layers.svelte';
import TransientLayerRegistrationHost from './TransientLayerRegistrationHost.svelte';

afterEach(() => {
	vi.useRealTimers();
});

function keyboardEscape(options: KeyboardEventInit = {}): KeyboardEvent {
	return new KeyboardEvent('keydown', { key: 'Escape', cancelable: true, ...options });
}

describe('TransientLayerRegistry', () => {
	it('does not subscribe a registering effect to internal layer mutations', async () => {
		const onRun = vi.fn();
		render(TransientLayerRegistrationHost, {
			layers: new TransientLayerRegistry(new WorkspaceInteractionGate()),
			onRun,
		});
		await Promise.resolve();

		expect(onRun).toHaveBeenCalledOnce();
	});

	it('stops making the workspace inert as soon as a mounted layer closes', async () => {
		const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
		const onRun = vi.fn();
		render(TransientLayerRegistrationHost, { layers, onRun });
		await waitFor(() => expect(screen.getByTestId('main-inert').textContent).toBe('true'));

		await fireEvent.click(screen.getByTestId('close-layer'));

		expect(screen.getByTestId('main-inert').textContent).toBe('false');
		expect(onRun).toHaveBeenCalledOnce();
	});

	it('reports a visible layer only while one is on screen', () => {
		const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
		const menu = document.createElement('div');
		document.body.append(menu);
		let open = true;
		const unregister = layers.register({
			id: 'menu',
			kind: 'menu',
			modality: 'nonmodal',
			isOpen: () => open,
			element: () => menu,
			onEscape: () => true,
			restoreFocus: () => undefined,
		});

		expect(layers.hasVisibleLayer).toBe(true);
		open = false;
		expect(layers.hasVisibleLayer).toBe(false);
		open = true;
		menu.remove();
		expect(layers.hasVisibleLayer).toBe(false);
		unregister();
	});

	it('cancels application drag before the workspace becomes inert', () => {
		vi.useFakeTimers();
		const gate = new WorkspaceInteractionGate();
		const cancel = vi.fn();
		gate.register({ cancelApplicationDrag: cancel });
		const layers = new TransientLayerRegistry(gate);
		let inertDuringMutation = false;

		layers.open('main-inert', () => {
			inertDuringMutation = layers.makesMainInert;
		});
		expect(cancel).toHaveBeenCalledOnce();
		expect(inertDuringMutation).toBe(true);
		expect(layers.makesMainInert).toBe(true);

		const element = document.createElement('div');
		document.body.append(element);
		const unregister = layers.register({
			id: 'dialog',
			kind: 'application-dialog',
			modality: 'main-inert',
			isOpen: () => true,
			element: () => element,
			onEscape: () => true,
			restoreFocus: () => undefined,
		});
		vi.runAllTimers();
		expect(layers.hasPendingMainInert).toBe(false);
		expect(layers.makesMainInert).toBe(true);

		unregister();
		element.remove();
		expect(layers.makesMainInert).toBe(false);
	});

	it('releases a failed-to-mount pending layer on the next task', () => {
		vi.useFakeTimers();
		const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
		layers.open('main-inert', () => undefined);
		expect(layers.makesMainInert).toBe(true);
		vi.runAllTimers();
		expect(layers.makesMainInert).toBe(false);
	});

	it('dispatches Escape to the top priority visible layer only', async () => {
		const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
		const dialog = document.createElement('div');
		const menu = document.createElement('div');
		document.body.append(dialog, menu);
		const closeDialog = vi.fn(() => true);
		const closeMenu = vi.fn(() => true);
		const restoreMenu = vi.fn();
		layers.register({
			id: 'dialog',
			kind: 'application-dialog',
			modality: 'main-inert',
			isOpen: () => true,
			element: () => dialog,
			onEscape: closeDialog,
			restoreFocus: () => undefined,
		});
		layers.register({
			id: 'menu',
			kind: 'menu',
			modality: 'nonmodal',
			isOpen: () => true,
			element: () => menu,
			onEscape: closeMenu,
			restoreFocus: restoreMenu,
		});
		const event = keyboardEscape();

		expect(layers.topVisibleKind()).toBe('menu');
		expect(layers.handleEscape(event)).toBe(true);
		expect(event.defaultPrevented).toBe(true);
		expect(closeMenu).toHaveBeenCalledOnce();
		expect(closeDialog).not.toHaveBeenCalled();
		await Promise.resolve();
		expect(restoreMenu).toHaveBeenCalledOnce();
		dialog.remove();
		menu.remove();
	});

	it('closes a newer dialog before its inline editor and keeps their parent dialog open', async () => {
		const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
		const dialog = document.createElement('div');
		const editor = document.createElement('div');
		const picker = document.createElement('div');
		const editPreambles = document.createElement('button');
		const addTags = document.createElement('button');
		dialog.append(editor, editPreambles, addTags);
		document.body.append(dialog, picker);
		let editorOpen = true;
		let pickerOpen = true;
		const closeDialog = vi.fn(() => true);
		const closeEditor = vi.fn(() => { editorOpen = false; return true; });
		const closePicker = vi.fn(() => { pickerOpen = false; return true; });
		layers.register({
			id: 'new-chat', kind: 'application-dialog', modality: 'main-inert',
			isOpen: () => true, element: () => dialog, onEscape: closeDialog,
			restoreFocus: () => undefined,
		});
		layers.register({
			id: 'tags', kind: 'inline-editor', modality: 'nonmodal',
			isOpen: () => editorOpen, element: () => editor, onEscape: closeEditor,
			restoreFocus: () => addTags.focus(),
		});
		layers.register({
			id: 'preambles', kind: 'application-dialog', modality: 'main-inert',
			isOpen: () => pickerOpen, element: () => picker, onEscape: closePicker,
			restoreFocus: () => editPreambles.focus(),
		});

		expect(layers.topVisibleKind()).toBe('application-dialog');
		expect(layers.handleEscape(keyboardEscape())).toBe(true);
		expect(closePicker).toHaveBeenCalledOnce();
		expect(closeEditor).not.toHaveBeenCalled();
		expect(closeDialog).not.toHaveBeenCalled();
		await Promise.resolve();
		expect(document.activeElement).toBe(editPreambles);
		expect(layers.topVisibleKind()).toBe('inline-editor');

		expect(layers.handleEscape(keyboardEscape())).toBe(true);
		expect(closeEditor).toHaveBeenCalledOnce();
		expect(closeDialog).not.toHaveBeenCalled();
		await Promise.resolve();
		expect(document.activeElement).toBe(addTags);
		expect(layers.topVisibleKind()).toBe('application-dialog');
		dialog.remove();
		picker.remove();
	});
	it.each([{ isComposing: true }, { keyCode: 229 }, { key: 'Process' }])('leaves composing input to the active input method (%j)', (composition) => {
		const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
		const dialog = document.createElement('div');
		document.body.append(dialog);
		const closeDialog = vi.fn(() => true);
		layers.register({
			id: 'dialog',
			kind: 'application-dialog',
			modality: 'main-inert',
			isOpen: () => true,
			element: () => dialog,
			onEscape: closeDialog,
			restoreFocus: () => undefined,
		});
		const event = keyboardEscape(composition);

		expect(layers.handleEscape(event)).toBe(false);
		expect(event.defaultPrevented).toBe(false);
		expect(closeDialog).not.toHaveBeenCalled();
		dialog.remove();
	});

	it('ignores an exiting menu when routing Escape to a newly opened dialog', () => {
		const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
		const dialog = document.createElement('div');
		const menu = document.createElement('div');
		menu.dataset.state = 'closed';
		document.body.append(dialog, menu);
		const closeDialog = vi.fn(() => true);
		const closeMenu = vi.fn(() => true);
		for (const [id, kind, modality, element, onEscape] of [
			['dialog', 'application-dialog', 'main-inert', dialog, closeDialog],
			['menu', 'menu', 'nonmodal', menu, closeMenu],
		] as const) {
			layers.register({
				id,
				kind,
				modality,
				isOpen: () => true,
				element: () => element,
				onEscape,
				restoreFocus: () => undefined,
			});
		}

		expect(layers.handleEscape(keyboardEscape())).toBe(true);
		expect(closeDialog).toHaveBeenCalledOnce();
		expect(closeMenu).not.toHaveBeenCalled();
		dialog.remove();
		menu.remove();
	});

	it('stacks a prompt transform above its dialog and below a menu', () => {
		const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
		const dialog = document.createElement('div');
		const transform = document.createElement('div');
		const menu = document.createElement('div');
		document.body.append(dialog, transform, menu);
		const closeDialog = vi.fn(() => true);
		const cancelTransform = vi.fn(() => true);
		const closeMenu = vi.fn(() => true);
		layers.register({
			id: 'dialog',
			kind: 'application-dialog',
			modality: 'main-inert',
			isOpen: () => true,
			element: () => dialog,
			onEscape: closeDialog,
			restoreFocus: () => undefined,
		});
		layers.register({
			id: 'transform',
			kind: 'prompt-transform',
			modality: 'nonmodal',
			isOpen: () => true,
			element: () => transform,
			onEscape: cancelTransform,
			restoreFocus: () => undefined,
		});
		const unregisterMenu = layers.register({
			id: 'menu',
			kind: 'menu',
			modality: 'nonmodal',
			isOpen: () => true,
			element: () => menu,
			onEscape: closeMenu,
			restoreFocus: () => undefined,
		});

		expect(layers.handleEscape(keyboardEscape())).toBe(true);
		expect(closeMenu).toHaveBeenCalledOnce();
		expect(cancelTransform).not.toHaveBeenCalled();
		unregisterMenu();
		expect(layers.handleEscape(keyboardEscape())).toBe(true);
		expect(cancelTransform).toHaveBeenCalledOnce();
		expect(closeDialog).not.toHaveBeenCalled();

		dialog.remove();
		transform.remove();
		menu.remove();
	});

	it('recognizes targets only within the top visible modal layer', () => {
		const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
		const dialog = document.createElement('div');
		const dialogInput = document.createElement('input');
		const confirmation = document.createElement('div');
		const confirmationInput = document.createElement('input');
		const menu = document.createElement('div');
		dialog.append(dialogInput);
		confirmation.append(confirmationInput);
		document.body.append(dialog, confirmation, menu);
		for (const [id, kind, modality, element] of [
			['dialog', 'application-dialog', 'main-inert', dialog],
			['confirmation', 'confirmation', 'main-inert', confirmation],
			['menu', 'menu', 'nonmodal', menu],
		] as const) {
			layers.register({
				id,
				kind,
				modality,
				isOpen: () => true,
				element: () => element,
				onEscape: () => true,
				restoreFocus: () => undefined,
			});
		}

		expect(layers.ownsTopModalTarget(dialogInput)).toBe(false);
		expect(layers.ownsTopModalTarget(confirmationInput)).toBe(true);
		expect(layers.ownsTopModalTarget(menu)).toBe(false);

		dialog.remove();
		confirmation.remove();
		menu.remove();
	});
});
