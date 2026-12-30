import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ModelSelectorPopoverHost from './ModelSelectorPopoverHost.svelte';
import type { ModelSelectorRecentOption } from '../model-selector-types';
import { DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID } from '$shared/agents';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';

let originalMatchMedia: typeof window.matchMedia | undefined;

function clearBitsDismissableLayers(): void {
	(
		globalThis as typeof globalThis & {
			bitsDismissableLayers?: Map<unknown, unknown>;
		}
	).bitsDismissableLayers?.clear();
}

function installMatchMedia(matchesCompact: boolean): void {
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		writable: true,
		value: vi.fn((query: string) => ({
			matches: query.startsWith('(max-width:') ? matchesCompact : false,
			media: query,
			onchange: null,
			addEventListener: vi.fn(),
			removeEventListener: vi.fn(),
			addListener: vi.fn(),
			removeListener: vi.fn(),
			dispatchEvent: vi.fn(),
		})),
	});
}

function installViewport(width: number): void {
	vi.mocked(window.matchMedia).mockImplementation((query) => ({
		matches: width <= Number(/max-width:\s*(\d+)px/.exec(query)?.[1]),
		media: query,
		onchange: null,
		addEventListener: vi.fn(),
		removeEventListener: vi.fn(),
		addListener: vi.fn(),
		removeListener: vi.fn(),
		dispatchEvent: vi.fn(),
	}));
}

async function closePopoverByOutsideClick(): Promise<void> {
	await waitFor(() => {
		expect(
			document.querySelector('[data-popover-content]') ??
				document.querySelector('[data-slot="dialog-content"]'),
		).toBeTruthy();
	});
	await new Promise((resolve) => setTimeout(resolve, 20));
	await fireEvent.pointerDown(document.documentElement, {
		button: 0, clientX: -1, clientY: -1, pointerType: 'mouse',
	});
	await new Promise((resolve) => setTimeout(resolve, 20));
	expect(screen.getByRole('listbox', { name: 'Model' })).toBeTruthy();
	const overlay = document.querySelector('[data-dialog-overlay]');
	const outsideTarget = overlay ?? document.createElement('button');
	if (!overlay) document.body.append(outsideTarget);
	await fireEvent.pointerDown(outsideTarget, {
		button: 0,
		clientX: -1,
		clientY: -1,
		pointerType: 'mouse',
	});
	try {
		await waitFor(() => {
			expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();
		});
	} finally {
		if (!overlay) outsideTarget.remove();
	}
}

async function openPopover(): Promise<void> {
	await fireEvent.click(document.querySelector('[data-slot="model-selector-trigger"]')!);
}

function popoverContent(): HTMLElement {
	const content = document.querySelector('[data-popover-content], [data-dialog-content]');
	expect(content).not.toBeNull();
	return content as HTMLElement;
}

async function chooseCodexModelInCompactLayout(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
	await fireEvent.click(await screen.findByRole('button', { name: 'Codex' }));
	await fireEvent.click(await screen.findByText('Codex Model 0'));
}

function codexRecent(
	overrides: Partial<ModelSelectorRecentOption> = {},
): ModelSelectorRecentOption {
	return {
		id: 'codex:gpt-5',
		agentId: 'codex',
		modelValue: 'codex-model-1',
		model: 'codex-model-1',
		apiProviderId: null,
		modelEndpointId: null,
		modelProtocol: null,
		agentLabel: 'Codex',
		sourceLabel: 'OpenAI',
		modelLabel: 'Codex Model 1',
		displayLabel: 'Codex · OpenAI OAuth · Codex Model 1',
		...overrides,
	};
}

function claudeRecent(
	overrides: Partial<ModelSelectorRecentOption> = {},
): ModelSelectorRecentOption {
	return {
		id: 'claude:model-0',
		agentId: 'claude',
		modelValue: 'model-0',
		model: 'model-0',
		apiProviderId: null,
		modelEndpointId: null,
		modelProtocol: null,
		agentLabel: 'Claude',
		sourceLabel: 'Claude OAuth',
		modelLabel: 'Model 0',
		displayLabel: 'Claude · Claude OAuth · Model 0',
		...overrides,
	};
}

function endpointRecent(): ModelSelectorRecentOption {
	return codexRecent({
		id: 'claude:acme:endpoint-model',
		agentId: 'claude',
		modelValue: 'acme-claude:endpoint-model',
		model: 'endpoint-model',
		apiProviderId: 'acme',
		modelEndpointId: 'acme-claude',
		modelProtocol: 'anthropic-messages',
		agentLabel: 'Claude',
		sourceLabel: 'Acme',
		modelLabel: 'Endpoint Model',
		displayLabel: 'Claude · Acme · Endpoint Model',
	});
}

function directRecent(): ModelSelectorRecentOption {
	return {
		id: 'direct-openai-responses-compatible:responses-model',
		agentId: 'direct-openai-responses-compatible',
		modelValue: 'responses-model',
		model: 'responses-model',
		apiProviderId: null,
		modelEndpointId: null,
		modelProtocol: null,
		agentLabel: 'Direct (Responses)',
		sourceLabel: 'Direct (Responses)',
		modelLabel: 'Responses Model',
		displayLabel: 'Direct (Responses) · Responses Model',
	};
}

function buttonForText(container: HTMLElement, text: string): HTMLElement {
	const button = within(container).getByText(text).closest('button');
	expect(button).toBeTruthy();
	return button as HTMLElement;
}

describe('ModelSelectorPopover', () => {
	beforeEach(() => {
		clearBitsDismissableLayers();
		originalMatchMedia = window.matchMedia;
		installMatchMedia(false);
	});

	afterEach(() => {
		cleanup();
		clearBitsDismissableLayers();
		vi.restoreAllMocks();
		if (originalMatchMedia) {
			Object.defineProperty(window, 'matchMedia', {
				configurable: true,
				writable: true,
				value: originalMatchMedia,
			});
		} else {
			Reflect.deleteProperty(window, 'matchMedia');
		}
	});

	for (const committedExecutor of [localExecutor, remoteExecutor]) {
		it(`keeps the ${committedExecutor.label} trigger unchanged while browsing another executor`, async () => {
			const onChange = vi.fn();
			render(ModelSelectorPopoverHost, {
				value: { executorId: committedExecutor.id, agentId: 'claude', model: 'model-0' },
				mode: { executor: 'select', agent: 'select', source: 'select', surface: 'composer' },
				onChange,
				executors: [localExecutor, remoteExecutor],
			});
			const trigger = screen.getByRole('button', { name: 'Claude Model 0' });
			const label = trigger.textContent;
			expect(label).toBe('Claude Model 0');
			expect(trigger.querySelector('svg')).toBeNull();
			await fireEvent.click(trigger);
			const destination = committedExecutor.id === 'local' ? remoteExecutor : localExecutor;
			await fireEvent.click(await screen.findByRole('button', { name: destination.label }));
			await waitFor(() => {
				expect(screen.getByRole('button', { name: destination.label }).getAttribute('aria-pressed')).toBe('true');
			});
			expect(document.querySelector('[data-slot="model-selector-columns"]')?.firstElementChild?.querySelector('[data-slot="model-selector-executors"]')).toBeTruthy();
			expect(trigger.textContent).toBe(label);
			expect(onChange).not.toHaveBeenCalled();
		});
	}

	it('offers shared Retry beside a model catalog failure without showing loading', async () => {
		const onRetryCatalog = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'composer' },
			onChange: vi.fn(),
			catalogError: 'Failed to fetch model catalog: 502',
			catalogValidated: false,
			catalogEmpty: true,
			onRetryCatalog,
		});
		await openPopover();
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain('Failed to fetch model catalog: 502');
		expect(screen.queryByText('Loading models...')).toBeNull();
		await view.rerender({ catalogRefreshing: true });
		const retrying = within(alert).getByRole('button', { name: 'Retrying...' });
		expect(retrying.getAttribute('aria-busy')).toBe('true');
		await view.rerender({ catalogRefreshing: false });
		const retry = within(alert).getByRole('button', { name: 'Retry' });
		expect(retry.hasAttribute('aria-busy')).toBe(false);
		await fireEvent.click(retry);
		expect(onRetryCatalog).toHaveBeenCalledOnce();
	});

	it.each([false, true])('shows loading instead of empty model content (compact %s)', async compact => {
		installMatchMedia(compact);
		const onChange = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'composer' },
			onChange,
			catalogValidated: false,
			catalogEmpty: true,
		});
		await openPopover();
		const loading = await screen.findAllByRole('status');
		if (!compact) expect(loading).toHaveLength(1);
		expect(loading.some(element => element.textContent?.trim() === 'Loading models...')).toBe(true);
		expect(loading.some(element => element.querySelector('.animate-spin'))).toBe(true);
		expect(screen.queryByText('No models available')).toBeNull();
		const content = popoverContent();
		if (!compact) expect(content?.className).toContain('h-[26rem]');
		await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
		await view.rerender({
			catalogValidated: true,
			catalogEmpty: false,
			mode: { agent: 'select', source: 'select', surface: 'composer' },
		});
		await within(content).findByText('Model 0');
		expect(screen.queryByText('Loading models...')).toBeNull();
		if (!compact) expect(content?.className).toContain('h-[26rem]');
		if (!compact) {
			const input = content?.querySelector('[data-slot="model-selector-search-input"]');
			expect(input).not.toBeNull();
			await waitFor(() => expect(document.activeElement).toBe(input));
			await fireEvent.keyDown(input as HTMLInputElement, { key: 'ArrowDown' });
			await fireEvent.keyDown(input as HTMLInputElement, { key: 'Enter' });
			expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ agentId: 'claude', model: 'model-1' }));
		}
	});

	it('resets the active row after cold hydration without stealing executor focus', async () => {
		installMatchMedia(false);
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-5' },
			mode: { executor: 'select', agent: 'select', source: 'select', surface: 'composer' },
			executors: [localExecutor, remoteExecutor],
			catalogValidated: false,
			catalogEmpty: true,
			onChange: vi.fn(),
		});
		await openPopover();
		const executorButton = await screen.findByRole('button', { name: 'Local' });
		executorButton.focus();
		await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
		await view.rerender({ catalogValidated: true, catalogEmpty: false });
		const content = popoverContent();
		const input = content?.querySelector('[data-slot="model-selector-search-input"]');
		expect(input).not.toBeNull();
		await waitFor(() => expect(input?.getAttribute('aria-activedescendant')).toMatch(/-option-5$/));
		expect(document.activeElement).toBe(executorButton);
	});

	it('preserves the active row across an equivalent ready inventory update', async () => {
		installMatchMedia(false);
		const onChange = vi.fn();
		const { component } = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { executor: 'select', agent: 'select', source: 'select', surface: 'composer' },
			executors: [localExecutor, remoteExecutor],
			onChange,
		});
		await openPopover();
		const content = popoverContent();
		const input = content.querySelector('[data-slot="model-selector-search-input"]')!;
		await waitFor(() => expect(document.activeElement).toBe(input));
		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		await waitFor(() => expect(input.getAttribute('aria-activedescendant')).toMatch(/-option-1$/));
		component.applyExecutors([localExecutor, remoteExecutor]);
		await Promise.resolve();
		await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
		expect(input.getAttribute('aria-activedescendant')).toMatch(/-option-1$/);
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ agentId: 'claude', model: 'model-1' }));
	});

	it.each([
		{ name: 'shifts', initial: ['model-0', 'model-1', 'model-2'], replacement: ['model-1', 'model-2'] },
		{ name: 'shrinks', initial: ['model-0', 'model-1'], replacement: ['model-1'] },
	])('keeps the highlighted model active when an ordinary refresh $name the list', async ({ initial, replacement }) => {
		installMatchMedia(false);
		const onChange = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'composer' },
			includeDuplicateModel: false,
			claudeModelValues: initial,
			catalogVersion: 1,
			onChange,
		});
		await openPopover();
		const input = popoverContent().querySelector('[data-slot="model-selector-search-input"]')!;
		await waitFor(() => expect(document.activeElement).toBe(input));
		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		await waitFor(() => expect(input.getAttribute('aria-activedescendant')).toMatch(/-option-1$/));
		await view.rerender({ claudeModelValues: replacement, catalogVersion: 2 });
		await waitFor(() => expect(input.getAttribute('aria-activedescendant')).toMatch(/-option-0$/));
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ agentId: 'claude', model: 'model-1' }));
	});

	it('updates the active option when live committed selection changes while open untouched', async () => {
		installMatchMedia(false);
		const onChange = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-5' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			includeEndpointModel: true,
			onChange,
		});
		await openPopover();
		const input = popoverContent().querySelector('[data-slot="model-selector-search-input"]')!;
		await waitFor(() => expect(document.activeElement).toBe(input));
		await waitFor(() => expect(input.getAttribute('aria-activedescendant')).toMatch(/-option-5$/));

		await view.rerender({
			value: {
				agentId: 'claude',
				model: 'endpoint-model',
				apiProviderId: 'acme',
				modelEndpointId: 'acme-claude',
				modelProtocol: 'anthropic-messages',
			},
		});
		await waitFor(() => expect(input.getAttribute('aria-activedescendant')).toMatch(/-option-0$/));

		await view.rerender({
			value: { agentId: 'codex', model: 'codex-model-1' },
		});
		await waitFor(() => expect(input.getAttribute('aria-activedescendant')).toMatch(/-option-1$/));
		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		await waitFor(() => expect(input.getAttribute('aria-activedescendant')).toMatch(/-option-2$/));
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ agentId: 'codex', model: 'codex-model-2' }));
	});

	it('keeps fixed composer height stable through cold-to-warm hydration', async () => {
		installMatchMedia(false);
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'composer' },
			catalogValidated: false,
			catalogEmpty: true,
			onChange: vi.fn(),
		});
		await openPopover();
		const content = popoverContent();
		expect(content?.className).toContain('h-[26rem]');
		await view.rerender({ catalogValidated: true, catalogEmpty: false });
		await within(content).findByText('Model 0');
		expect(content?.className).toContain('h-[26rem]');
	});

	it('keeps cached models browsable during an unvalidated warm refresh', async () => {
		const onChange = vi.fn();
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'composer' },
			onChange,
			catalogValidated: false,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		expect(screen.queryByText('Loading models...')).toBeNull();
		await fireEvent.click(await screen.findByText('Model 1'));
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ model: 'model-1' }));
	});

	it.each([false, true])('preserves a cold custom provider when dismissing after catalog hydration (compact %s)', async compact => {
		installMatchMedia(compact);
		const onChange = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: {
				agentId: 'claude', model: 'endpoint-model', apiProviderId: 'acme',
				modelEndpointId: 'acme-claude', modelProtocol: 'anthropic-messages',
			},
			mode: { agent: 'fixed', source: 'select', surface: 'composer' },
			includeEndpointModel: true,
			catalogValidated: false,
			catalogEmpty: true,
			onChange,
		});
		await openPopover();
		await view.rerender({ catalogValidated: true, catalogEmpty: false });
		const content = popoverContent();
		expect(await within(content).findByText('Endpoint Model')).toBeTruthy();
		if (compact) {
			const doneButton = screen.getByRole<HTMLButtonElement>('button', { name: 'Done' });
			expect(doneButton.disabled).toBe(false);
			await fireEvent.click(doneButton);
		} else await closePopoverByOutsideClick();
		await waitFor(() => {
			expect(document.querySelector('[data-popover-content], [data-dialog-content], [data-slot="dialog-content"]')).toBeNull();
		});
		expect(onChange).not.toHaveBeenCalled();
	});

	it('preserves a cold custom provider when changing only thinking effort after hydration', async () => {
		const onChange = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: {
				agentId: 'claude', model: 'endpoint-model', apiProviderId: 'acme',
				modelEndpointId: 'acme-claude', modelProtocol: 'anthropic-messages', thinkingMode: 'none',
			},
			mode: { agent: 'fixed', source: 'select', surface: 'settings', effort: 'select' },
			includeEndpointModel: true,
			catalogValidated: false,
			catalogEmpty: true,
			onChange,
		});
		await openPopover();
		expect(screen.queryByRole('button', { name: /High Thorough reasoning/ })).toBeNull();
		await view.rerender({ catalogValidated: true, catalogEmpty: false });
		const content = popoverContent();
		await within(content).findByText('Endpoint Model');
		const high = await screen.findByRole('button', { name: /High Thorough reasoning/ });
		await fireEvent.click(high);
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({
			modelValue: 'acme-claude:endpoint-model',
			model: 'endpoint-model',
			apiProviderId: 'acme',
			modelEndpointId: 'acme-claude',
			modelProtocol: 'anthropic-messages',
			thinkingMode: 'high',
		}));
	});

	it('derives the source from a live native-to-endpoint value update while untouched', async () => {
		const onChange = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0', thinkingMode: 'none' },
			mode: { agent: 'fixed', source: 'select', surface: 'settings', effort: 'select' },
			includeEndpointModel: true,
			onChange,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await view.rerender({ value: {
			agentId: 'claude', model: 'endpoint-model', apiProviderId: 'acme',
			modelEndpointId: 'acme-claude', modelProtocol: 'anthropic-messages', thinkingMode: 'none',
		} });
		const content = popoverContent();
		const acme = await within(content).findByRole('button', { name: 'Acme' });
		expect(acme.getAttribute('aria-pressed')).toBe('true');
		await within(content).findByText('Endpoint Model');
		await fireEvent.click(screen.getByRole('button', { name: /High Thorough reasoning/ }));
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({
			agentId: 'claude', modelValue: 'acme-claude:endpoint-model', model: 'endpoint-model',
			apiProviderId: 'acme', modelEndpointId: 'acme-claude',
			modelProtocol: 'anthropic-messages', thinkingMode: 'high',
		}));
	});

	it('pairs an untouched live value update with an effort-only edit', async () => {
		const onChange = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0', thinkingMode: 'none' },
			mode: { agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			onChange,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await view.rerender({ value: { agentId: 'codex', model: 'codex-model-1', thinkingMode: 'none' } });
		const content = popoverContent();
		await within(content).findByText('Codex Model 1');
		await fireEvent.click(screen.getByRole('button', { name: /High Thorough reasoning/ }));
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({
			agentId: 'codex', modelValue: 'codex-model-1', model: 'codex-model-1', thinkingMode: 'high',
		}));
	});

	it('pairs an untouched live value update with a subsequent model selection', async () => {
		const onChange = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			onChange,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await view.rerender({ value: { agentId: 'codex', model: 'codex-model-1' } });
		const content = popoverContent();
		await fireEvent.click(await within(content).findByText('Codex Model 2'));
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({
			agentId: 'codex', modelValue: 'codex-model-2', model: 'codex-model-2',
		}));
	});

	it('uses a live effort update for a subsequent model-only edit', async () => {
		const onChange = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0', thinkingMode: 'none' },
			mode: { agent: 'fixed', source: 'select', surface: 'settings', effort: 'select' },
			onChange,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await view.rerender({ value: { agentId: 'claude', model: 'model-0', thinkingMode: 'high' } });
		const high = await screen.findByRole('button', { name: /High Thorough reasoning/ });
		expect(high.getAttribute('aria-pressed')).toBe('true');
		await fireEvent.click(await screen.findByText('Model 1'));
		await closePopoverByOutsideClick();
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({
			agentId: 'claude', modelValue: 'model-1', model: 'model-1', thinkingMode: 'high',
		}));
	});

	it('preserves a live agent update when switching executors', async () => {
		const onChange = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { executor: 'select', agent: 'select', source: 'select', surface: 'composer' },
			executors: [localExecutor, remoteExecutor],
			onChange,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await view.rerender({ value: { agentId: 'codex', model: 'codex-model-1' } });
		await fireEvent.click(await screen.findByRole('button', { name: remoteExecutor.label }));
		await waitFor(() => {
			expect(screen.getByRole('button', { name: remoteExecutor.label }).getAttribute('aria-pressed')).toBe('true');
		});
		const content = popoverContent();
		await fireEvent.click(await within(content).findByText('Codex Model 2'));
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({
			executorId: remoteExecutor.id, agentId: 'codex', modelValue: 'codex-model-2', model: 'codex-model-2',
		}));
	});

	it('does not normalize unsupported saved persistent effort on passive dismissal', async () => {
		const onChange = vi.fn();
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-1', thinkingMode: 'persistent' },
			mode: { agent: 'fixed', source: 'select', surface: 'settings', effort: 'select' },
			onChange,
		});
		await openPopover();
		await closePopoverByOutsideClick();
		expect(onChange).not.toHaveBeenCalled();
	});

	function renderCompactColdPane(pane: 'agent' | 'source' | 'recent') {
		installMatchMedia(true);
		return render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: pane === 'source'
				? { agent: 'fixed' as const, source: 'select' as const, surface: 'composer' as const }
				: {
						agent: 'select' as const,
						source: pane === 'agent' ? 'hidden' as const : 'select' as const,
						surface: 'composer' as const,
					},
			includeEndpointModel: pane === 'source',
			recents: pane === 'recent' ? [claudeRecent(), codexRecent()] : [],
			preferRecentsOnOpen: pane === 'recent',
			onChange: vi.fn(),
		});
	}

	it.each([
		{ pane: 'agent', label: 'Codex' },
		{ pane: 'source', label: 'Claude OAuth' },
		{ pane: 'recent', label: 'Codex · OpenAI OAuth · Codex Model 1' },
	] as const)('shows loading in a compact $pane pane that becomes empty', async ({ pane, label }) => {
		const view = renderCompactColdPane(pane);
		await openPopover();
		if (pane !== 'recent') await fireEvent.click(await screen.findByRole('button', { name: 'Back' }));
		expect(await screen.findByText(label)).toBeTruthy();
		await view.rerender({ catalogValidated: false, catalogEmpty: true });
		expect((await screen.findByRole('status')).textContent?.trim()).toBe('Loading models...');
		expect(screen.queryByText(label)).toBeNull();
	});

	it('shows a single desktop loading status for cold recents', async () => {
		installMatchMedia(false);
		const view = render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			recents: [claudeRecent(), codexRecent()],
			preferRecentsOnOpen: true,
			onChange: vi.fn(),
		});
		await openPopover();
		expect(await screen.findByText('Codex · OpenAI OAuth · Codex Model 1')).toBeTruthy();
		await view.rerender({ catalogValidated: false, catalogEmpty: true });
		expect(await screen.findAllByRole('status')).toHaveLength(1);
	});

	it('commits normal model selection immediately and closes', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'composer' },
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		const input = await screen.findByPlaceholderText('Filter models...');
		await fireEvent.input(input, { target: { value: 'model-119' } });
		await fireEvent.click(await screen.findByText('Model 119'));

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledWith({
				executorId: 'local',
				agentId: 'claude',
				modelValue: 'model-119',
				model: 'model-119',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
			});
		});
		await waitFor(() => {
			expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();
		});
	});

	it('closes an open fixed-executor picker when its enclosing target changes', async () => {
		const onChange = vi.fn();
		const view = render(ModelSelectorPopoverHost, {
			value: { executorId: 'local', agentId: 'claude', model: 'model-0' },
			mode: { executor: 'fixed', agent: 'select', source: 'select', surface: 'composer' },
			onChange, executors: [localExecutor, remoteExecutor],
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		expect(document.querySelector('[data-slot="model-selector-executors"]')).toBeNull();
		await view.rerender({ value: { executorId: remoteExecutor.id, agentId: 'claude', model: 'model-0' } });
		await waitFor(() => expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull());
		expect(onChange).not.toHaveBeenCalled();
	});

	it('does not submit a surrounding form when the compact provider selector opens', async () => {
		installMatchMedia(true);
		const onSubmit = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			onChange: vi.fn(),
			wrapInForm: true,
			onFormSubmit: onSubmit,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Back' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Codex' }));

		expect(onSubmit).not.toHaveBeenCalled();
		expect(screen.getByText('Codex Model 0')).toBeTruthy();
	});

	it('keeps Persistent when browsing sources without choosing a different model', async () => {
		const onChange = vi.fn();
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0', thinkingMode: 'persistent' },
			mode: { agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			includeEndpointModel: true,
			onChange,
		});
		const open = () => fireEvent.click(screen.getByRole('button', { description: /Model 0 .* Persistent/ }));
		await open();
		await fireEvent.click(await screen.findByRole('button', { name: 'Acme' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Claude OAuth' }));
		await closePopoverByOutsideClick();
		expect(onChange).not.toHaveBeenCalled();
		await open();
		await fireEvent.click(await screen.findByText('Model 1'));
		await closePopoverByOutsideClick();
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ model: 'model-1', thinkingMode: 'none' }));
	});

	it('stages a desktop generation model until an effort is selected', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0', thinkingMode: 'none' },
			mode: { agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { description: /Claude .* Model 0 .* Default/ }));
		const input = await screen.findByPlaceholderText('Filter models...');
		await fireEvent.input(input, { target: { value: 'model-119' } });
		await fireEvent.click(await screen.findByText('Model 119'));

		expect(onChange).not.toHaveBeenCalled();
		expect(
			screen.getByRole('button', { name: /Ultra Highest available reasoning effort/ }),
		).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: /Max Maximum reasoning depth/ }));

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledWith({
				executorId: 'local',
				agentId: 'claude',
				modelValue: 'model-119',
				model: 'model-119',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				thinkingMode: 'max',
			});
		});
	});

	it('omits effort selection for an agent that advertises no reasoning modes', async () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'amp', model: 'medium', thinkingMode: 'none' },
			mode: { agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			includeManagedAgent: true,
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Amp Amp Medium' }));

		expect(screen.queryByText('Effort')).toBeNull();
		expect(screen.queryByRole('button', { name: /Default Provider default effort/ })).toBeNull();
	});

	it('preserves a stale endpoint when another endpoint exposes the same model', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: {
				agentId: 'claude',
				model: 'endpoint-model',
				apiProviderId: 'custom-provider',
				modelEndpointId: 'custom-endpoint',
				modelProtocol: 'anthropic-messages',
				thinkingMode: 'none',
			},
			mode: { agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			includeEndpointModel: true,
			onChange,
		});

		await fireEvent.click(
			screen.getByRole('button', { description: /Claude .* endpoint-model .* Default/ }),
		);
		await fireEvent.click(screen.getByRole('button', { name: /High Thorough reasoning/ }));

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledWith({
				executorId: 'local',
				agentId: 'claude',
				modelValue: 'endpoint-model',
				model: 'endpoint-model',
				apiProviderId: 'custom-provider',
				modelEndpointId: 'custom-endpoint',
				modelProtocol: 'anthropic-messages',
				thinkingMode: 'high',
			});
		});
	});

	it('preserves a stale native source when an endpoint exposes the same model', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: {
				agentId: 'claude',
				model: 'endpoint-model',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				thinkingMode: 'none',
			},
			mode: { agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			includeEndpointModel: true,
			onChange,
		});

		await fireEvent.click(
			screen.getByRole('button', { description: /Claude .* endpoint-model .* Default/ }),
		);
		await fireEvent.click(screen.getByRole('button', { name: /High Thorough reasoning/ }));

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledWith({
				executorId: 'local',
				agentId: 'claude',
				modelValue: 'endpoint-model',
				model: 'endpoint-model',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				thinkingMode: 'high',
			});
		});
	});

	it.each([false, true])('allows explicit native replacement of an unavailable same-named endpoint (compact %s)', async (compact) => {
		installMatchMedia(compact);
		const onChange = vi.fn();
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0', modelEndpointId: 'unavailable', apiProviderId: 'provider', modelProtocol: 'anthropic-messages' },
			mode: { executor: 'fixed', agent: 'select', source: 'select', surface: 'composer' },
			onChange,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude model-0' }));
		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		await fireEvent.click(within(listbox).getByText('Model 0'));
		await waitFor(() => expect(onChange).toHaveBeenCalledWith(expect.objectContaining({
			agentId: 'claude', model: 'model-0', modelEndpointId: null, apiProviderId: null, modelProtocol: null,
		})));
	});

	it.each([
		{ apiProviderId: 'wrong-provider', modelProtocol: 'anthropic-messages' as const },
		{ apiProviderId: 'acme', modelProtocol: 'openai-compatible' as const },
	])('repairs mismatched routing when explicitly reselecting the displayed model: %j', async routing => {
		const onChange = vi.fn();
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'endpoint-model', modelEndpointId: 'acme-claude', ...routing },
			mode: { agent: 'select', source: 'select', surface: 'settings' },
			includeEndpointModel: true, onChange,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Endpoint Model' }));
		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		await fireEvent.click(within(listbox).getByText('Endpoint Model'));
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({
			model: 'endpoint-model', apiProviderId: 'acme',
			modelEndpointId: 'acme-claude', modelProtocol: 'anthropic-messages',
		}));
	});

	it.each(['endpoint-model', 'acme-claude:endpoint-model'])('does not emit when reselecting correct endpoint routing: %s', async model => {
		const onChange = vi.fn();
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model, apiProviderId: 'acme', modelEndpointId: 'acme-claude', modelProtocol: 'anthropic-messages' },
			mode: { agent: 'select', source: 'select', surface: 'settings' },
			includeEndpointModel: true, onChange,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Endpoint Model' }));
		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		await fireEvent.click(within(listbox).getByText('Endpoint Model'));
		expect(onChange).not.toHaveBeenCalled();
	});

	it('allows explicitly selecting the live endpoint for a stale model name', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: {
				agentId: 'claude',
				model: 'endpoint-model',
				apiProviderId: 'custom-provider',
				modelEndpointId: 'custom-endpoint',
				modelProtocol: 'anthropic-messages',
				thinkingMode: 'none',
			},
			mode: { agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			includeEndpointModel: true,
			onChange,
		});

		await fireEvent.click(
			screen.getByRole('button', { description: /Claude .* endpoint-model .* Default/ }),
		);
		await fireEvent.click(await screen.findByRole('button', { name: 'Acme' }));
		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		await fireEvent.click(within(listbox).getByText('Endpoint Model'));
		await fireEvent.click(screen.getByRole('button', { name: /High Thorough reasoning/ }));

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledWith({
				executorId: 'local',
				agentId: 'claude',
				modelValue: 'acme-claude:endpoint-model',
				model: 'endpoint-model',
				apiProviderId: 'acme',
				modelEndpointId: 'acme-claude',
				modelProtocol: 'anthropic-messages',
				thinkingMode: 'high',
			});
		});
	});

	it('allows effort changes for a saved agent outside the catalog', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: {
				agentId: DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
				model: 'removed-from-catalog',
				apiProviderId: 'custom-provider',
				modelEndpointId: 'custom-endpoint',
				modelProtocol: 'anthropic-messages',
				thinkingMode: 'none',
			},
			mode: { agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			onChange,
		});

		await fireEvent.click(
			screen.getByRole('button', {
				description: /Direct \(Anthropic\) .* removed-from-catalog .* Default/,
			}),
		);
		await fireEvent.click(screen.getByRole('button', { name: /High Thorough reasoning/ }));

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledWith({
				executorId: 'local',
				agentId: DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
				modelValue: 'removed-from-catalog',
				model: 'removed-from-catalog',
				apiProviderId: 'custom-provider',
				modelEndpointId: 'custom-endpoint',
				modelProtocol: 'anthropic-messages',
				thinkingMode: 'high',
			});
		});
	});

	it('leaves an open compact executor pane when only Local remains without changing selection', async () => {
		installMatchMedia(true);
		const onChange = vi.fn();
		const { component } = render(ModelSelectorPopoverHost, {
			value: { executorId: remoteExecutor.id, agentId: 'claude', model: 'model-0' },
			mode: { executor: 'select', agent: 'fixed', source: 'hidden', surface: 'settings' },
			executors: [localExecutor, remoteExecutor],
			onChange,
		});
		const trigger = screen.getByRole('button', { name: 'Claude Model 0' });
		await fireEvent.click(trigger);
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		expect(screen.getByRole('button', { name: 'Local' })).toBeTruthy();

		component.applyExecutors([localExecutor]);

		await waitFor(() => {
			expect(document.querySelector('[data-slot="model-selector-executors"]')).toBeNull();
		});
		expect(screen.getByPlaceholderText('Filter models...')).toBeTruthy();
		expect(screen.getByRole('button', { description: /Unavailable executor.*Claude.*Model 0/ })).toBe(trigger);
		expect(onChange).not.toHaveBeenCalled();
	});

	it('resets the compact effort pane when changing executors', async () => {
		installMatchMedia(true);
		const onChange = vi.fn();
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0', thinkingMode: 'none' },
			mode: { executor: 'select', agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			executors: [localExecutor, remoteExecutor], onChange,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(within(await screen.findByRole('listbox', { name: 'Model' })).getByText('Model 1'));
		expect(screen.getByRole('button', { name: /Ultra Highest available reasoning effort/ })).toBeTruthy();
		for (let i = 0; i < 3; i++) await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(screen.getByRole('button', { name: remoteExecutor.label }));
		expect(screen.queryByRole('button', { name: /Ultra Highest available reasoning effort/ })).toBeNull();
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Done' }).disabled).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Claude' }));
		await fireEvent.click(within(await screen.findByRole('listbox', { name: 'Model' })).getByText('Model 2'));
		await fireEvent.click(screen.getByRole('button', { name: /Ultra Highest available reasoning effort/ }));
		expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ executorId: remoteExecutor.id, model: 'model-2', thinkingMode: 'ultra' }));
	});

	it('resets compact recents after selecting an executor with no recent models', async () => {
		installMatchMedia(true);
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { executor: 'select', agent: 'select', source: 'select', surface: 'composer' },
			executors: [localExecutor, remoteExecutor], recents: [claudeRecent(), codexRecent()],
			preferRecentsOnOpen: true, onChange: vi.fn(),
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		expect(await screen.findByText('Recent models')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(screen.getByRole('button', { name: remoteExecutor.label }));
		expect(screen.queryByText('Recent models')).toBeNull();
		expect(screen.getByRole('button', { name: 'Claude' })).toBeTruthy();
	});

	it('advances compact generation selection from model to effort', async () => {
		installMatchMedia(true);
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0', thinkingMode: 'low' },
			mode: { agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { description: /Claude .* Model 0 .* Low/ }));
		await chooseCodexModelInCompactLayout();

		expect(onChange).not.toHaveBeenCalled();
		expect(await screen.findByText('Effort')).toBeTruthy();
		const selectedEffort = screen.getByRole('button', { name: /Low Light reasoning/ });
		await waitFor(() => expect(document.activeElement).toBe(selectedEffort));
		await fireEvent.click(
			screen.getByRole('button', { name: /Ultra Highest available reasoning effort/ }),
		);

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledWith(
				expect.objectContaining({
					agentId: 'codex',
					modelValue: 'codex-model-0',
					thinkingMode: 'ultra',
				}),
			);
		});
	});

	it('uses the wider compact breakpoint when the effort column is enabled', async () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0', thinkingMode: 'none' },
			mode: { agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			onChange: vi.fn(),
		});

		await waitFor(() => {
			expect(window.matchMedia).toHaveBeenCalledWith('(max-width: 899px)');
		});
	});

	it.each([
		{ width: 800, executors: [localExecutor] },
		{ width: 1000, executors: [localExecutor, remoteExecutor] },
	])('keeps the compact dialog mounted when draft effort support changes at $width px', async ({ width, executors }) => {
		installViewport(width);
		const onChange = vi.fn();
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0', thinkingMode: 'none' },
			mode: { executor: 'select', agent: 'select', source: 'select', surface: 'settings', effort: 'select' },
			includeManagedAgent: true,
			executors,
			onChange,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		const dialog = screen.getByRole('dialog');
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Amp' }));

		expect(screen.getByRole('dialog')).toBe(dialog);
		expect(document.querySelector('[data-slot="model-selector-compact"]')).toBeTruthy();
		const input = screen.getByPlaceholderText('Filter models...');
		await waitFor(() => expect(document.activeElement).toBe(input));
		expect(onChange).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByText('Amp Medium'));
		await waitFor(() => expect(onChange).toHaveBeenCalledWith(expect.objectContaining({
			agentId: 'amp', model: 'medium', executorId: 'local',
		})));
	});

	it('renders a bounded unfiltered model catalog slice', async () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'composer' },
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		const listbox = await screen.findByRole('listbox', { name: 'Model' });

		expect(within(listbox).getByText('Model 0')).toBeTruthy();
		expect(within(listbox).queryByText('Model 119')).toBeNull();
		expect(within(listbox).getAllByRole('option').length).toBeLessThan(40);
	});

	it('uses a non-zooming font size for the compact search input', async () => {
		installMatchMedia(true);

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'composer' },
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		const input = await screen.findByPlaceholderText('Filter models...');

		expect(input.className).toContain('text-[16px]');
		expect(input.className).not.toContain('text-sm');
	});

	it('keeps agent navigation draft-only until a model is selected', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'hidden', surface: 'composer' },
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(await screen.findByRole('button', { name: /Codex/ }));

		expect(onChange).not.toHaveBeenCalled();

		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(within(listbox).getByText('Codex Model 0')).toBeTruthy();
		expect(within(listbox).queryByText('Model 0')).toBeNull();
		expect(listbox.querySelector('.lucide-check')).toBeNull();

		await fireEvent.click(within(listbox).getByText('Codex Model 0'));

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledTimes(1);
			expect(onChange).toHaveBeenCalledWith(
				expect.objectContaining({
					agentId: 'codex',
					modelValue: 'codex-model-0',
					model: 'codex-model-0',
				}),
			);
		});
		await waitFor(() => {
			expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();
		});
	});

	it('keeps the trigger display on the committed selection while browsing another agent', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'hidden', surface: 'composer' },
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(await screen.findByRole('button', { name: /Codex/ }));

		expect(onChange).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'Claude Model 0' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Codex Codex Model 0' })).toBeNull();
	});

	it('does not commit agent navigation without a model selection', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'hidden', surface: 'composer' },
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(await screen.findByRole('button', { name: /Codex/ }));

		await closePopoverByOutsideClick();

		expect(onChange).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'Claude Model 0' })).toBeTruthy();
	});

	it('keeps provider source navigation draft-only until a model is selected', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'select', surface: 'settings' },
			includeEndpointModel: true,
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Acme' }));

		expect(onChange).not.toHaveBeenCalled();

		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(within(listbox).getByText('Endpoint Model')).toBeTruthy();
		expect(listbox.querySelector('.lucide-check')).toBeNull();

		await fireEvent.click(within(listbox).getByText('Endpoint Model'));

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledTimes(1);
			expect(onChange).toHaveBeenCalledWith({
				executorId: 'local',
				agentId: 'claude',
				modelValue: 'acme-claude:endpoint-model',
				model: 'endpoint-model',
				apiProviderId: 'acme',
				modelEndpointId: 'acme-claude',
				modelProtocol: 'anthropic-messages',
			});
		});
		await waitFor(() => {
			expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();
		});
	});

	it('does not commit provider navigation without a model selection', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'select', surface: 'settings' },
			includeEndpointModel: true,
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Acme' }));

		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(within(listbox).getByText('Endpoint Model')).toBeTruthy();
		expect(listbox.querySelector('.lucide-check')).toBeNull();

		await closePopoverByOutsideClick();

		expect(onChange).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'Claude Model 0' })).toBeTruthy();
	});

	it('hides the desktop provider column for a single agent-managed source', async () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			includeManagedAgent: true,
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		expect(await screen.findByText('Provider')).toBeTruthy();
		expect(document.querySelector('[data-popover-content]')?.getAttribute('class')).toContain(
			'w-[50rem]',
		);

		await fireEvent.click(await screen.findByRole('button', { name: 'Amp' }));

		await waitFor(() => {
			expect(screen.queryByText('Provider')).toBeNull();
		});
		expect(document.querySelector('[data-popover-content]')?.getAttribute('class')).toContain(
			'w-[50rem]',
		);
		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(within(listbox).getByText('Amp Medium')).toBeTruthy();
	});

	it('shows desktop checkmarks only on committed model rows', async () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			includeEndpointModel: true,
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));

		expect(
			screen.getByRole('button', { name: 'Claude' }).querySelector('.lucide-check'),
		).toBeNull();
		expect(
			screen.getByRole('button', { name: 'Claude OAuth' }).querySelector('.lucide-check'),
		).toBeNull();
		let listbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(buttonForText(listbox, 'Model 0').querySelector('.lucide-check')).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Codex' }));

		listbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(within(listbox).getByText('Codex Model 0')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Codex' }).querySelector('.lucide-check')).toBeNull();
		expect(listbox.querySelector('.lucide-check')).toBeNull();
	});

	it('does not show recent or model checkmarks without a committed model', async () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: '' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			recents: [claudeRecent(), codexRecent()],
			preferRecentsOnOpen: true,
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: /Claude/ }));

		expect(await screen.findByText('Recent models')).toBeTruthy();
		expect(
			screen
				.getByRole('button', { name: 'Claude · Claude OAuth · Model 0' })
				.querySelector('.lucide-check'),
		).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: 'Claude' }));

		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(within(listbox).getByText('Model 0')).toBeTruthy();
		expect(listbox.querySelector('.lucide-check')).toBeNull();
	});

	it('renders desktop recents above the agent header and commits a recent immediately', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			recents: [codexRecent()],
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		const recentsButton = await screen.findByRole('button', { name: 'Recents' });
		const agentHeader = screen.getByText('Agents');

		expect(
			recentsButton.compareDocumentPosition(agentHeader) & Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();

		await fireEvent.click(recentsButton);

		expect(screen.getByText('Recent models')).toBeTruthy();
		expect(recentsButton.querySelector('.lucide-check')).toBeNull();
		expect(screen.queryByRole('listbox', { name: 'Provider' })).toBeNull();
		expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();

		await fireEvent.click(
			screen.getByRole('button', { name: 'Codex · OpenAI OAuth · Codex Model 1' }),
		);

		expect(onChange).toHaveBeenCalledWith({
			executorId: 'local',
			agentId: 'codex',
			modelValue: 'codex-model-1',
			model: 'codex-model-1',
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
		});
		await waitFor(() => {
			expect(screen.queryByText('Recent models')).toBeNull();
		});
	});

	it('renders desktop Direct and Agents groups after recents in the required order', async () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			includeDirectAgents: true,
			recents: [codexRecent()],
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));

		const recentsButton = await screen.findByRole('button', { name: 'Recents' });
		const groupHeaders = Array.from(
			document.querySelectorAll<HTMLElement>('[data-slot="model-selector-agent-group"]'),
		);
		expect(groupHeaders.map((header) => header.textContent?.trim())).toEqual(['Direct', 'Agents']);
		expect(
			recentsButton.compareDocumentPosition(groupHeaders[0]) & Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Chat Completions' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Responses' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Anthropic' })).toBeTruthy();
	});

	it('keeps direct trigger labels qualified while grouped options stay short', async () => {
		render(ModelSelectorPopoverHost, {
			value: {
				agentId: 'direct-openai-responses-compatible',
				model: 'responses-model',
			},
			mode: { agent: 'select', source: 'select', surface: 'settings' },
			includeDirectAgents: true,
			onChange: vi.fn(),
		});

		const trigger = screen.getByRole('button', {
			name: /Direct \(Responses\).*Responses Model/,
		});
		await fireEvent.click(trigger);

		expect(await screen.findByRole('button', { name: 'Responses' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Direct (Responses)' })).toBeNull();
	});

	it('filters ineligible direct groups and recents', async () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			includeDirectAgents: true,
			selectableAgentIds: ['claude', 'codex'],
			recents: [directRecent(), codexRecent()],
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));

		expect(
			document.querySelector('[data-slot="model-selector-agent-group"][data-group="direct"]'),
		).toBeNull();
		await fireEvent.click(await screen.findByRole('button', { name: 'Recents' }));
		expect(screen.queryByRole('button', { name: directRecent().displayLabel })).toBeNull();
		expect(screen.getByRole('button', { name: codexRecent().displayLabel })).toBeTruthy();
	});

	it('opens desktop selection at recents when requested with multiple recents', async () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			recents: [claudeRecent(), codexRecent()],
			preferRecentsOnOpen: true,
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));

		expect(await screen.findByText('Recent models')).toBeTruthy();
		const currentRecent = screen.getByRole('button', {
			name: 'Claude · Claude OAuth · Model 0',
		});
		expect(
			screen.getByRole('button', { name: 'Codex · OpenAI OAuth · Codex Model 1' }),
		).toBeTruthy();
		expect(currentRecent.querySelector('.lucide-check')).toBeTruthy();
		expect(screen.queryByRole('listbox', { name: 'Provider' })).toBeNull();
		expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();
	});

	it('keeps desktop selection on the selected model when only one recent exists', async () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			recents: [codexRecent()],
			preferRecentsOnOpen: true,
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));

		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(within(listbox).getByText('Model 0')).toBeTruthy();
		expect(screen.queryByText('Recent models')).toBeNull();
	});

	it('preserves endpoint metadata when committing a recent', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			recents: [endpointRecent()],
			includeEndpointModel: true,
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Recents' }));
		await fireEvent.click(
			await screen.findByRole('button', { name: 'Claude · Acme · Endpoint Model' }),
		);

		expect(onChange).toHaveBeenCalledWith({
			executorId: 'local',
			agentId: 'claude',
			modelValue: 'acme-claude:endpoint-model',
			model: 'endpoint-model',
			apiProviderId: 'acme',
			modelEndpointId: 'acme-claude',
			modelProtocol: 'anthropic-messages',
		});
	});

	it('shows only the agent when no model is available', () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: '' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'settings' },
			modelCount: 0,
			includeDuplicateModel: false,
			onChange: vi.fn(),
		});

		const trigger = screen.getByRole('button', { name: /Claude/ });
		expect(trigger.textContent).toBe('Claude');
		expect(trigger.childElementCount).toBe(0);
	});

	it('uses a compact drill-down layout on narrow screens starting from the selected model', async () => {
		installMatchMedia(true);

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			includeEndpointModel: true,
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));

		expect(document.querySelector('[data-slot="model-selector-compact"]')).toBeTruthy();
		expect(document.querySelector('[data-popover-content]')).toBeNull();
		const contentClass = document
			.querySelector('[data-slot="dialog-content"]')
			?.getAttribute('class');
		expect(contentClass).toContain('top-[var(--app-viewport-center-y,50%)]');
		expect(contentClass).toContain('translate-y-[-50%]');
		expect(contentClass).toContain('safe-viewport-dialog');
		expect(contentClass).toContain('h-[min(36rem,calc(var(--app-height)-1rem))]');
		expect(contentClass).toContain('overflow-hidden');
		expect(contentClass).toContain('p-0');
		expect(contentClass).not.toContain('top-auto');
		expect(contentClass).not.toContain('bottom-0');
		expect(contentClass).not.toContain('max-h-(--bits-popover-content-available-height)');
		const initialListbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(within(initialListbox).getByText('Model 0')).toBeTruthy();
		expect(buttonForText(initialListbox, 'Model 0').querySelector('.lucide-check')).toBeTruthy();
		const header = document.querySelector('[data-slot="model-selector-compact"] header');
		const footer = document.querySelector('[data-slot="model-selector-compact-footer"]');
		expect(header).toBeTruthy();
		expect(footer).toBeTruthy();
		expect(within(header as HTMLElement).queryByRole('button', { name: 'Back' })).toBeNull();
		expect(within(footer as HTMLElement).getByRole('button', { name: 'Back' })).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));

		expect(screen.getByText('Claude Providers')).toBeTruthy();
		expect(document.querySelector('[data-slot="model-selector-compact-subtitle"]')).toBeNull();
		expect(screen.getByRole('button', { name: 'Back' })).toBeTruthy();
		const providerButton = screen.getByRole('button', { name: 'Claude OAuth' });
		expect(providerButton.getAttribute('class')).toContain('px-2');
		expect(providerButton.querySelector('.lucide-check')).toBeNull();
		expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));

		expect(screen.getByText('Agent')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Back' })).toBeNull();
		const agentButton = screen.getByRole('button', { name: 'Codex' });
		expect(agentButton.getAttribute('class')).toContain('px-2');
		expect(agentButton.querySelector('.lucide-check')).toBeNull();
	});

	it('renders grouped agents in the compact top-level menu', async () => {
		installMatchMedia(true);

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			includeDirectAgents: true,
			recents: [codexRecent()],
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));

		const groupHeaders = Array.from(
			document.querySelectorAll<HTMLElement>('[data-slot="model-selector-agent-group"]'),
		);
		expect(groupHeaders.map((header) => header.textContent?.trim())).toEqual(['Direct', 'Agents']);
		expect(screen.getByRole('button', { name: 'Chat Completions' })).toBeTruthy();
	});

	it('renders grouped agents in the compact agent pane', async () => {
		installMatchMedia(true);

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			includeDirectAgents: true,
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));

		expect(screen.getByText('Agent')).toBeTruthy();
		const groupHeaders = Array.from(
			document.querySelectorAll<HTMLElement>('[data-slot="model-selector-agent-group"]'),
		);
		expect(groupHeaders.map((header) => header.textContent?.trim())).toEqual(['Direct', 'Agents']);
	});

	it('skips the compact provider pane when the selected agent has one provider', async () => {
		installMatchMedia(true);

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));

		expect(await screen.findByRole('listbox', { name: 'Model' })).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));

		expect(screen.getByText('Agent')).toBeTruthy();
		expect(screen.queryByText('Claude Providers')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Back' })).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: 'Codex' }));

		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(within(listbox).getByText('Codex Model 0')).toBeTruthy();
		expect(screen.queryByText('Codex Providers')).toBeNull();
	});

	it('starts compact selection at agent when no model is selected', async () => {
		installMatchMedia(true);

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: '' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			modelCount: 0,
			includeDuplicateModel: false,
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: /Claude/ }));

		expect(screen.getByText('Agent')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Back' })).toBeNull();
		expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();
	});

	it('opens compact recents from the top-level menu and commits immediately', async () => {
		installMatchMedia(true);
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			recents: [codexRecent()],
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));

		expect(await screen.findByRole('listbox', { name: 'Model' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));

		expect(screen.getByRole('button', { name: 'Codex' })).toBeTruthy();
		await fireEvent.click(await screen.findByRole('button', { name: 'Recents' }));

		expect(screen.getByText('Recent models')).toBeTruthy();
		await fireEvent.click(
			await screen.findByRole('button', { name: 'Codex · OpenAI OAuth · Codex Model 1' }),
		);

		expect(onChange).toHaveBeenCalledWith(
			expect.objectContaining({
				agentId: 'codex',
				modelValue: 'codex-model-1',
				model: 'codex-model-1',
			}),
		);
		await waitFor(() => {
			expect(screen.queryByText('Recent models')).toBeNull();
		});
	});

	it('opens compact selection at recents when requested with multiple recents', async () => {
		installMatchMedia(true);
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			recents: [claudeRecent(), codexRecent()],
			preferRecentsOnOpen: true,
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));

		expect(await screen.findByText('Recent models')).toBeTruthy();
		expect(
			screen.getByRole('button', { name: 'Claude · Claude OAuth · Model 0' }).getAttribute('class'),
		).toContain('px-2');
		expect(
			screen
				.getByRole('button', { name: 'Claude · Claude OAuth · Model 0' })
				.querySelector('.lucide-check'),
		).toBeTruthy();
		expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Recents' }));

		expect(
			screen
				.getByRole('button', { name: 'Claude · Claude OAuth · Model 0' })
				.querySelector('.lucide-check'),
		).toBeTruthy();

		await fireEvent.click(
			await screen.findByRole('button', { name: 'Codex · OpenAI OAuth · Codex Model 1' }),
		);

		expect(onChange).toHaveBeenCalledWith(
			expect.objectContaining({
				agentId: 'codex',
				modelValue: 'codex-model-1',
				model: 'codex-model-1',
			}),
		);
	});

	it('keeps compact recent checkmark after returning from the menu for endpoint recents', async () => {
		installMatchMedia(true);

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'endpoint-model', modelEndpointId: 'acme-claude' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			recents: [endpointRecent(), codexRecent()],
			preferRecentsOnOpen: true,
			includeEndpointModel: true,
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Endpoint Model' }));

		expect(await screen.findByText('Recent models')).toBeTruthy();
		const currentRecent = screen.getByRole('button', { name: 'Claude · Acme · Endpoint Model' });
		expect(currentRecent.querySelector('.lucide-check')).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Recents' }));

		expect(
			screen
				.getByRole('button', { name: 'Claude · Acme · Endpoint Model' })
				.querySelector('.lucide-check'),
		).toBeTruthy();
	});

	it('keeps compact recent checkmark after draft agent and provider navigation', async () => {
		installMatchMedia(true);

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'codex', model: 'codex-model-1' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			recents: [codexRecent(), endpointRecent()],
			preferRecentsOnOpen: true,
			includeEndpointModel: true,
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Codex Codex Model 1' }));

		expect(await screen.findByText('Recent models')).toBeTruthy();
		expect(
			screen
				.getByRole('button', { name: 'Codex · OpenAI OAuth · Codex Model 1' })
				.querySelector('.lucide-check'),
		).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Claude' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Acme' }));
		expect(await screen.findByRole('listbox', { name: 'Model' })).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Recents' }));

		expect(
			screen
				.getByRole('button', { name: 'Codex · OpenAI OAuth · Codex Model 1' })
				.querySelector('.lucide-check'),
		).toBeTruthy();
	});

	it('commits compact model selection immediately', async () => {
		installMatchMedia(true);
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await chooseCodexModelInCompactLayout();

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledTimes(1);
			expect(onChange).toHaveBeenCalledWith(
				expect.objectContaining({
					agentId: 'codex',
					modelValue: 'codex-model-0',
					model: 'codex-model-0',
				}),
			);
		});
		await waitFor(() => {
			expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();
		});
	});

	it('keeps compact Done disabled while agent navigation has no selected model', async () => {
		installMatchMedia(true);

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Codex' }));

		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		const done = screen.getByRole('button', { name: 'Done' });

		expect(within(listbox).getByText('Codex Model 0')).toBeTruthy();
		expect(listbox.querySelector('.lucide-check')).toBeNull();
		expect(done.hasAttribute('disabled')).toBe(true);
	});

	it('discards compact navigation from Cancel or outside close', async () => {
		installMatchMedia(true);
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'select', source: 'select', surface: 'composer' },
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Codex' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

		expect(onChange).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'Claude Model 0' })).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Codex' }));
		await closePopoverByOutsideClick();

		expect(onChange).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'Claude Model 0' })).toBeTruthy();
	});

	it('renders matching model rows as a single visible label', async () => {
		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'composer' },
			onChange: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		const input = await screen.findByPlaceholderText('Filter models...');
		await fireEvent.input(input, { target: { value: 'same-model' } });

		expect(await screen.findAllByText('same-model')).toHaveLength(1);
	});

	it('filters against the full catalog beyond the mounted slice', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'composer' },
			modelCount: 600,
			includeDuplicateModel: false,
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		const input = await screen.findByPlaceholderText('Filter models...');
		await fireEvent.input(input, { target: { value: 'model-599' } });
		await fireEvent.click(await screen.findByText('Model 599'));

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledWith(
				expect.objectContaining({
					agentId: 'claude',
					modelValue: 'model-599',
					model: 'model-599',
				}),
			);
		});
		await waitFor(() => {
			expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();
		});
	});

	it('selects an offscreen model through keyboard navigation', async () => {
		const onChange = vi.fn();

		render(ModelSelectorPopoverHost, {
			value: { agentId: 'claude', model: 'model-0' },
			mode: { agent: 'fixed', source: 'hidden', surface: 'composer' },
			modelCount: 600,
			includeDuplicateModel: false,
			onChange,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Model 0' }));
		const input = await screen.findByPlaceholderText('Filter models...');

		await fireEvent.keyDown(input, { key: 'ArrowDown', isComposing: true });
		await fireEvent.keyDown(input, { key: 'Enter', isComposing: true });
		await fireEvent.keyDown(input, { key: 'Enter', keyCode: 229 });
		expect(onChange).not.toHaveBeenCalled();
		expect(screen.queryByRole('listbox', { name: 'Model' })).not.toBeNull();

		await fireEvent.keyDown(input, { key: 'End' });
		await fireEvent.keyDown(input, { key: 'Enter' });

		await waitFor(() => {
			expect(onChange).toHaveBeenCalledWith(
				expect.objectContaining({
					agentId: 'claude',
					modelValue: 'model-599',
					model: 'model-599',
				}),
			);
		});
		await waitFor(() => {
			expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();
		});
	});
});
