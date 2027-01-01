import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { tick, type ComponentProps } from 'svelte';
import { buildPermissionOptions, buildThinkingOptions } from '$lib/chat/composer/composer-controls';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '../../../shared/__tests__/resize-observer-harness';
import ComposerBottomBar from '../ComposerBottomBar.svelte';

vi.mock('$lib/components/permissions/ChatScriptPicker.svelte', async () => ({
	default: (await import('./ChatScriptPickerStub.svelte')).default,
}));

function controls() {
	return {
		image: { supported: true, unavailableReason: '', onSelect: vi.fn() },
		onOpenSnippetPalette: vi.fn(),
		onOpenExpandedEditor: vi.fn(),
		onRefinePrompt: vi.fn(),
		canRefinePrompt: true,
		permission: {
			options: buildPermissionOptions(['default', 'bypassPermissions']),
			selected: 'default',
			onSelect: vi.fn(),
		},
		effort: {
			options: buildThinkingOptions(['none', 'high']),
			selected: 'high',
			onSelect: vi.fn(),
		},
		send: { enabled: true, title: 'Send', onSend: vi.fn() },
	} satisfies ComponentProps<typeof ComposerBottomBar>;
}

async function resize(container: HTMLElement, width: number) {
	const toolbar = container.querySelector<HTMLElement>('[data-composer-toolbar]')!;
	ResizeObserverHarness.emit(toolbar, width);
	await tick();
	return toolbar;
}

describe('ComposerBottomBar', () => {
	let restoreObserver: () => void;
	beforeAll(() => {
		restoreObserver = installResizeObserverHarness();
	});
	afterAll(() => restoreObserver());
	afterEach(cleanup);

	it('fits fractional rem measurements and retains the last visible ruler width', async () => {
		const props = controls();
		const { container } = render(ComposerBottomBar, {
			image: props.image,
			onOpenSnippetPalette: props.onOpenSnippetPalette,
			send: props.send,
			permission: { ...props.permission, options: [] },
			effort: { ...props.effort, options: [] },
		});
		const row = await resize(container, 150);
		const ruler = row.previousElementSibling!;
		const snippet = () =>
			container.querySelector('button[data-composer-control="snippet"]:not([hidden])');
		const rem = 20.125;
		ResizeObserverHarness.emit(ruler, rem);
		await tick();
		expect(snippet()).toBeNull();
		ResizeObserverHarness.emit(ruler, 0);
		await tick();
		expect(snippet()).toBeNull();
		await resize(container, 7.5 * rem);
		expect(snippet()).toBeTruthy();
	});

	it('promotes image and snippet out of Add, then returns focus when a shortcut folds', async () => {
		const props = controls();
		const { container } = render(ComposerBottomBar, props);
		await resize(container, 800);
		expect(
			[
				...container.querySelectorAll<HTMLElement>(
					'[data-composer-group="prompt"] button:not([hidden])',
				),
			].map((button) => button.dataset.composerControl),
		).toEqual(['snippet', 'image', 'refine', 'expand']);
		const image = screen.getByRole('button', { name: 'Add image' });
		await fireEvent.click(image);
		expect(props.image.onSelect).toHaveBeenCalledOnce();
		expect(screen.getByRole('button', { name: 'Add to message' })).toBeTruthy();
		image.focus();
		await resize(container, 122);
		const plus = screen.getByRole('button', { name: 'More composer actions' });
		expect(document.activeElement).toBe(plus);
		await fireEvent.click(plus);
		expect(screen.getAllByRole('menuitem').map((item) => item.dataset.composerControl)).toEqual([
			'snippet',
			'image',
			'refine',
			'expand',
		]);
		await fireEvent.click(screen.getByRole('menuitem', { name: /Add to message/ }));
		expect(props.onOpenSnippetPalette).toHaveBeenCalledOnce();
	});

	it('keeps the image explanation reachable when every actionable button fits', async () => {
		const props = controls();
		const { container, rerender } = render(ComposerBottomBar, {
			...props,
			image: { ...props.image, supported: false, unavailableReason: 'Attachments are unavailable.' },
		});
		await resize(container, 800);
		expect(screen.queryByRole('button', { name: 'Add image' })).toBeNull();
		const add = screen.getByRole('button', { name: 'More composer actions' });
		await fireEvent.keyDown(add, { key: 'Enter' });
		const image = await screen.findByRole('menuitem', { name: /Add image.*Attachments are unavailable/ });
		expect(image.getAttribute('aria-disabled')).toBe('true');
		expect(screen.getAllByRole('menuitem')).toEqual([image]);
		await fireEvent.click(image);
		expect(props.image.onSelect).not.toHaveBeenCalled();

		await rerender({ image: props.image });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		expect(screen.getByRole('button', { name: 'Add image' })).toBeTruthy();
	});

	it('keeps both group orders and Send last when the local preference changes', async () => {
		const { container, rerender } = render(ComposerBottomBar, controls());
		const row = await resize(container, 800);
		const groups = () =>
			[...row.querySelectorAll<HTMLElement>('[data-composer-group]')].map(
				(g) => g.dataset.composerGroup,
			);
		const send = screen.getByRole('button', { name: 'Send' });
		expect(groups()).toEqual(['settings', 'prompt']);
		await rerender({ modelControlsLeft: false });
		expect(groups()).toEqual(['prompt', 'settings']);
		expect(row.lastElementChild).toBe(send);
	});

	it('returns focus to a promoted action even when other actions still overflow', async () => {
		const { container } = render(ComposerBottomBar, controls());
		await resize(container, 115);
		await fireEvent.click(screen.getByRole('button', { name: 'More composer actions' }));
		screen.getByRole('menuitem', { name: 'Open expanded composer' }).focus();
		await resize(container, 200);
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		expect(document.activeElement).toBe(
			screen.getByRole('button', { name: 'Open expanded composer' }),
		);
	});

	it.each([
		['More composer actions', 'Add to message'],
		['More model settings', 'Thinking effort: High'],
	])(
		'keeps focus in the group when %s disappears without a highlighted item',
		async (name, first) => {
			const { container } = render(ComposerBottomBar, controls());
			await resize(container, 115);
			await fireEvent.click(screen.getByRole('button', { name }));
			const menu = screen.getByRole('menu', { name });
			expect(menu.textContent).toContain(name);
			menu.focus();
			await resize(container, 800);
			await waitFor(() =>
				expect(document.activeElement).toBe(screen.getByRole('button', { name: first })),
			);
		},
	);

	it('uses the same live executor choices in overflow and never refreshes on resize', async () => {
		const offline = { ...remoteExecutor, availability: 'offline' as const };
		const read = vi.fn(async () => [localExecutor, offline]);
		const executors = new ExecutorsStore(read);
		executors.applySnapshot([localExecutor, offline]);
		const onSelect = vi.fn();
		const { container, rerender } = render(ComposerBottomBar, {
			...controls(),
			executor: { executors, executorId: offline.id, onSelect },
		});
		await resize(container, 800);
		screen.getByRole('button', { name: 'Thinking effort: High' }).focus();
		await resize(container, 160);
		expect(screen.getByRole('button', { name: 'Executor: Worker' })).toBeTruthy();
		expect(document.activeElement).toBe(
			screen.getByRole('button', { name: 'More model settings' }),
		);
		await resize(container, 115);
		await fireEvent.click(screen.getByRole('button', { name: 'More model settings' }));
		const host = screen.getByRole('menuitem', { name: 'Executor: Worker' });
		expect(host.textContent).toContain('Worker');
		expect(read).not.toHaveBeenCalled();
		await fireEvent.keyDown(host, { key: 'ArrowRight' });
		const selected = await screen.findByRole('menuitemradio', { name: /Worker/ });
		expect(screen.getByRole('menu', { name: 'Executor' }).textContent).toContain('Executor');
		expect(selected.getAttribute('aria-checked')).toBe('true');
		expect(selected.getAttribute('aria-disabled')).toBe('true');
		const local = screen.getByRole('menuitemradio', { name: 'Local' });
		await rerender({ settingsDisabled: true });
		expect(local.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(local);
		expect(onSelect).not.toHaveBeenCalled();
		await rerender({ settingsDisabled: false });
		await fireEvent.click(local);
		expect(read).toHaveBeenCalledOnce();
		expect(onSelect).toHaveBeenCalledExactlyOnceWith('local');
	});

	it('restores keyboard focus when the last remote disappears from the open Executor submenu', async () => {
		const snapshot = [localExecutor, remoteExecutor];
		const executors = new ExecutorsStore(async () => snapshot);
		executors.applySnapshot(snapshot);
		const { container } = render(ComposerBottomBar, {
			...controls(),
			executor: { executors, executorId: 'local', onSelect: vi.fn() },
		});
		await resize(container, 115);
		const more = screen.getByRole('button', { name: 'More model settings' });
		await fireEvent.click(more);
		const host = screen.getByRole('menuitem', { name: 'Executor: Local' });
		await fireEvent.keyDown(host, { key: 'ArrowRight' });
		(await screen.findByRole('menuitemradio', { name: 'Local' })).focus();
		executors.applySnapshot([localExecutor]);
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		expect(document.activeElement).toBe(more);
	});

	it('enables agent settings only when the group is unlocked and changes can be applied', async () => {
		const defaults = { ownerId: 'sample-agent', schemaVersion: 1, values: { review: false } };
		const agentSettings = {
			descriptors: [{ key: 'review', type: 'boolean', label: 'Review changes' }],
			envelope: defaults,
			defaults,
		} as const;
		const { rerender } = render(ComposerBottomBar, { ...controls(), agentSettings });
		const trigger = screen.getByRole('button', { name: 'Review changes: Off' });
		expect(trigger).toHaveProperty('disabled', true);
		await rerender({ agentSettings: { ...agentSettings, onChange: vi.fn() } });
		expect(trigger).toHaveProperty('disabled', false);
		await rerender({ settingsDisabled: true });
		expect(trigger).toHaveProperty('disabled', true);
	});

	it.each(['inline', 'overflow'])('locks an open %s permission menu during admission', async (placement) => {
		const props = controls();
		const { container, rerender } = render(ComposerBottomBar, props);
		await resize(container, placement === 'inline' ? 800 : 115);
		if (placement === 'inline') {
			await fireEvent.click(screen.getByRole('button', { name: /^Permission mode:/ }));
		} else {
			await fireEvent.click(screen.getByRole('button', { name: 'More model settings' }));
			await fireEvent.keyDown(screen.getByRole('menuitem', { name: /^Permission mode:/ }), { key: 'ArrowRight' });
		}
		const choice = await screen.findByRole('menuitemradio', { name: /Bypass Permissions/ });
		const menu = screen.getByRole('menu', { name: 'Permission mode' });
		expect(menu.textContent).toContain('Permission mode');
		await rerender({ settingsDisabled: true });
		expect(choice.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(choice);
		expect(props.permission.onSelect).not.toHaveBeenCalled();
		await rerender({ settingsDisabled: false });
		await fireEvent.click(choice);
		expect(props.permission.onSelect).toHaveBeenCalledExactlyOnceWith('bypassPermissions');
	});

	it('exposes hidden bypass and allows cancellation even when other prompt actions are blocked', async () => {
		const props = controls();
		const { container } = render(ComposerBottomBar, {
			...props,
			permission: { ...props.permission, selected: 'bypassPermissions' },
			isPromptRefinementPending: true,
			isPromptTransformPending: true,
			editingDisabled: true,
		});
		await resize(container, 115);
		await fireEvent.click(
			screen.getByRole('button', { name: 'More model settings: Bypass Permissions' }),
		);
		expect(
			screen.getByRole('menuitem', { name: 'Permission mode: Bypass Permissions' }),
		).toBeTruthy();
		await fireEvent.keyDown(screen.getByRole('menu'), { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		await fireEvent.click(screen.getByRole('button', { name: 'More composer actions' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: /Cancel/ }));
		expect(props.onRefinePrompt).toHaveBeenCalledOnce();
		expect(props.send.onSend).not.toHaveBeenCalled();
	});

	it.each([
		['executor', 'composer-agent-setting'],
		['off', 'status-error'],
		['read-only', 'status-info'],
		['standard', 'status-success'],
		['privileged', 'status-warning'],
		[{ rules: {} }, 'tag-indigo'],
	] as const)('colors the entire Script button with %s selected', async (value, tone) => {
		const { container } = render(ComposerBottomBar, {
			...controls(),
			scriptPermission: { value, resetKey: 'chat-1', onChange: vi.fn() },
		});
		await resize(container, 800);
		const button = screen.getByRole('button', { name: /^Script permissions:/ });
		expect(button.classList).toContain(`bg-${tone}`);
		expect(button.classList).toContain(`border-${tone}-border`);
		expect(button.classList).toContain(`text-${tone}-foreground`);
		expect(button.firstElementChild?.localName).toBe('svg');
	});

	it('keeps folded bypass and privileged Script indicators distinct in one button', async () => {
		const props = controls();
		const { container } = render(ComposerBottomBar, {
			...props,
			permission: { ...props.permission, selected: 'bypassPermissions' },
			scriptPermission: { value: 'privileged', resetKey: 'chat-1', onChange: vi.fn() },
		});
		await resize(container, 115);
		const button = screen.getByRole('button', {
			name: /Bypass Permissions.*Script permissions: privileged/,
		});
		const icons = button.querySelectorAll('svg');
		expect(icons).toHaveLength(2);
		expect(icons[0].innerHTML).not.toBe(icons[1].innerHTML);
		for (const icon of icons) expect(icon.classList).toContain('size-3.5');
	});

	it('opens folded Script permissions as a keyboard submenu and returns focus after selection', async () => {
		const onChange = vi.fn();
		const onRefresh = vi.fn();
		const { container, rerender } = render(ComposerBottomBar, {
			...controls(),
			scriptPermission: {
				value: 'executor',
				resetKey: 'chat-1:view-1:epoch-1',
				onRefresh,
				onChange,
			},
		});
		await resize(container, 800);
		screen.getByRole('button', { name: 'Script permissions: executor' }).focus();
		await resize(container, 115);
		const more = screen.getByRole('button', { name: 'More model settings' });
		expect(document.activeElement).toBe(more);
		await fireEvent.keyDown(more, { key: 'Enter' });
		const item = await screen.findByRole('menuitem', { name: /Script permissions/ });
		await fireEvent.keyDown(item, { key: 'ArrowRight' });
		expect(await screen.findByRole('menu', { name: 'Script permissions' })).toBeTruthy();
		expect(screen.getByRole('menuitemradio', { name: /^Use executor settings/ }).getAttribute('aria-checked')).toBe('true');
		expect(screen.getByRole('menuitemradio', { name: /^Custom/ }).getAttribute('aria-disabled')).toBe('true');
		expect(onRefresh).toHaveBeenCalledOnce();
		await fireEvent.click(screen.getByRole('menuitemradio', { name: /^Off\b/ }));
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		await waitFor(() => expect(document.activeElement).toBe(more));
		expect(onChange).toHaveBeenCalledExactlyOnceWith('off');

		await rerender({
			scriptPermission: {
				value: 'executor',
				disabled: true,
				resetKey: 'chat-1:view-1:epoch-1',
				onRefresh,
				onChange,
			},
		});
		await resize(container, 800);
		const disabled = screen.getByRole('button', { name: 'Script permissions: executor' });
		expect(disabled).toHaveProperty('disabled', true);
		await fireEvent.click(disabled);
		expect(screen.queryByRole('dialog', { name: 'Script permissions' })).toBeNull();
	});

	it('refreshes before inline opening and retries a failed policy read', async () => {
		const onRefresh = vi.fn();
		const onRetryLimits = vi.fn();
		const onChange = vi.fn();
		const { container, rerender } = render(ComposerBottomBar, {
			...controls(),
			scriptPermission: {
				value: 'executor',
				resetKey: 'chat-1:view-1:epoch-1',
				onRefresh,
				onChange,
			},
		});
		await resize(container, 800);
		await fireEvent.click(screen.getByRole('button', {
			name: 'Script permissions: executor',
		}));
		expect(onRefresh).toHaveBeenCalledOnce();
		expect(await screen.findByRole('dialog', { name: 'Script permissions' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', {
			name: 'Script permissions: executor',
		}));

		await rerender({
			scriptPermission: {
				value: 'executor',
				disabled: true,
				error: 'Synthetic policy read failure',
				resetKey: 'chat-1:view-1:epoch-1',
				onRefresh,
				onRetryLimits,
				onChange,
			},
		});
		const retry = screen.getByRole('button', { name: /Synthetic policy read failure.*Retry/ });
		expect(retry).toHaveProperty('disabled', false);
		await fireEvent.click(retry);
		expect(onRefresh).toHaveBeenCalledOnce();
		expect(onRetryLimits).toHaveBeenCalledOnce();
		expect(screen.queryByRole('dialog', { name: 'Script permissions' })).toBeNull();
		expect(onChange).not.toHaveBeenCalled();
	});

	it('hides controls the agent cannot configure', () => {
		render(ComposerBottomBar, {
			permission: {
				options: buildPermissionOptions(['bypassPermissions']),
				selected: 'bypassPermissions',
				onSelect: vi.fn(),
			},
			effort: { options: buildThinkingOptions(['none']), selected: 'none', onSelect: vi.fn() },
		});

		expect(
			screen.queryByRole('button', { name: 'Permission mode: Bypass Permissions' }),
		).toBeNull();
		expect(screen.queryByRole('button', { name: /Thinking effort/ })).toBeNull();
	});

});
