import { cleanup, render, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ChatAgentTags from '../ChatAgentTags.svelte';
import { installResizeObserverHarness, ResizeObserverHarness } from './resize-observer-harness.js';

function animationFrame(): Promise<void> {
	return new Promise((resolve) => requestAnimationFrame(() => resolve()));
}

function requireElement<T extends Element>(element: T | null, description: string): T {
	if (!element) throw new Error(`Expected ${description}`);
	return element;
}

function sharedSizeObserver(target: Element): ResizeObserverHarness {
	const observer = ResizeObserverHarness.instances.find((instance) => instance.observed.has(target));
	if (!observer) throw new Error('Expected the shared size observer');
	return observer;
}

function stubLongTagMeasurements(container: HTMLElement): void {
	const agentMeasure = requireElement(
		container.querySelector<HTMLElement>('[data-chat-agent-tags-agent-measure]'),
		'agent measurement',
	);
	agentMeasure.getBoundingClientRect = () => new DOMRect(0, 0, 48, 16);
	for (const element of container.querySelectorAll<HTMLElement>('[data-chat-agent-tags-tag-measure]')) {
		element.getBoundingClientRect = () => new DOMRect(0, 0, 116, 16);
	}
	for (const element of container.querySelectorAll<HTMLElement>(
		'[data-chat-agent-tags-overflow-measure]',
	)) {
		element.getBoundingClientRect = () => new DOMRect(0, 0, 18, 16);
	}
}

const LONG_TAGS = Array.from({ length: 7 }, (_, index) => `long-tag-${index + 1}`);

describe('ChatAgentTags', () => {
	let restoreResizeObserver: () => void;

	beforeEach(() => {
		restoreResizeObserver = installResizeObserverHarness();
	});

	afterEach(() => {
		cleanup();
		restoreResizeObserver();
		vi.restoreAllMocks();
	});

	it('preserves the flowing default layout for narrow sidebar summaries', () => {
		const { container } = render(ChatAgentTags, {
			agentId: 'claude',
			tags: ['frontend-platform', 'production-support', 'urgent'],
			onManageTags: vi.fn(),
		});
		const root = container.querySelector<HTMLElement>('[data-slot="chat-agent-tags"]');
		if (!root) throw new Error('Expected Chat Agent Tags root');

		expect(root.classList.contains('overflow-hidden')).toBe(false);
		expect(root.classList.contains('whitespace-nowrap')).toBe(false);
		expect(within(root).getByRole('button', { name: '+1' })).toBeTruthy();
	});

	it('keeps explicit single-line board tags clipped to their row', () => {
		const { container } = render(ChatAgentTags, {
			agentId: 'claude',
			tags: ['frontend-platform', 'production-support', 'urgent'],
			wrap: 'none',
		});
		const root = container.querySelector<HTMLElement>('[data-slot="chat-agent-tags"]');
		if (!root) throw new Error('Expected Chat Agent Tags root');

		expect(root.classList.contains('overflow-hidden')).toBe(true);
		expect(root.classList.contains('whitespace-nowrap')).toBe(true);
	});

	it('keeps long agent labels on one clipped line in detailed cards', () => {
		const { container } = render(ChatAgentTags, {
			agentId: 'direct-openai-compatible',
			tags: ['customer-experience', 'release-management'],
			tagLimit: 6,
			wrap: 'two-lines',
		});
		const root = container.querySelector<HTMLElement>('[data-slot="chat-agent-tags"]');
		const agent = root?.firstElementChild;
		if (!(agent instanceof HTMLElement)) throw new Error('Expected rendered agent pill');

		expect(agent.classList.contains('max-w-full')).toBe(true);
		expect(agent.classList.contains('overflow-hidden')).toBe(true);
		expect(agent.classList.contains('text-ellipsis')).toBe(true);
		expect(agent.classList.contains('whitespace-nowrap')).toBe(true);
	});

	it.each([{ tags: [] }, { tags: ['hidden'], tagLimit: 0 }])(
		'skips the measurement rail and observations without visible tags (%o)',
		(props) => {
			const { container } = render(ChatAgentTags, {
				agentId: 'claude',
				wrap: 'two-lines',
				...props,
			});
			expect(container.querySelector('[data-slot="chat-agent-tags-measurement"]')).toBeNull();
			expect(ResizeObserverHarness.instances).toHaveLength(0);
		},
	);

	it('fits tags and the overflow control using the rendered column gap', async () => {
		const { container } = render(ChatAgentTags, {
			agentId: 'claude', tags: ['a', 'b', 'c'], tagLimit: 2, wrap: 'two-lines',
		});
		const root = container.querySelector<HTMLElement>('[data-slot="chat-agent-tags"]')!;
		const rail = container.querySelector('[data-slot="chat-agent-tags-measurement"]')!;
		root.style.columnGap = '5px';
		for (const chip of rail.children) {
			chip.getBoundingClientRect = () => new DOMRect(0, 0, 48, 16);
		}
		ResizeObserverHarness.emit(root, 100);
		await animationFrame();
		await tick();
		expect(root.textContent).toContain('+3');
	});

	it('keeps the measured overflow control visible for long tags in a narrow card', async () => {
		const { container } = render(ChatAgentTags, {
			agentId: 'claude',
			tags: LONG_TAGS,
			tagLimit: 6,
			wrap: 'two-lines',
			onManageTags: vi.fn(),
		});
		await Promise.resolve();
		const root = requireElement(
			container.querySelector<HTMLElement>('[data-slot="chat-agent-tags"]'),
			'Chat Agent Tags root',
		);
		stubLongTagMeasurements(container);

		ResizeObserverHarness.emit(root, 240);
		await animationFrame();
		await tick();

		expect(root.textContent).toContain('long-tag-1');
		expect(root.textContent).toContain('long-tag-2');
		expect(root.textContent).not.toContain('long-tag-3');
		expect(within(root).getByRole('button', { name: '+5' })).toBeTruthy();
	});

	it.each([
		{ box: 'content-box', style: { width: '240px' } },
		{
			box: 'border-box',
			style: {
				boxSizing: 'border-box',
				width: '252px',
				paddingLeft: '4px',
				paddingRight: '4px',
				borderLeftStyle: 'solid',
				borderLeftWidth: '2px',
				borderRightStyle: 'solid',
				borderRightWidth: '2px',
			},
		},
	])('measures the first count from the $box content width in a microtask after mount, before any delivery', async ({ style }) => {
		const { container } = render(ChatAgentTags, {
			agentId: 'claude',
			tags: LONG_TAGS,
			tagLimit: 6,
			wrap: 'two-lines',
			onManageTags: vi.fn(),
		});
		const root = requireElement(
			container.querySelector<HTMLElement>('[data-slot="chat-agent-tags"]'),
			'Chat Agent Tags root',
		);
		Object.assign(root.style, style);
		stubLongTagMeasurements(container);
		const request = vi.spyOn(globalThis, 'requestAnimationFrame');

		await Promise.resolve();
		await tick();

		expect(within(root).getByRole('button', { name: '+5' })).toBeTruthy();
		expect(request).not.toHaveBeenCalled();
	});

	it('measures resizes in the next animation frame, once for the rail and container together', async () => {
		const { container } = render(ChatAgentTags, {
			agentId: 'claude',
			tags: ['one'],
			wrap: 'two-lines',
		});
		await Promise.resolve();
		const root = requireElement(container.querySelector('[data-slot="chat-agent-tags"]'), 'root');
		const rail = requireElement(
			container.querySelector('[data-slot="chat-agent-tags-measurement"]'),
			'measurement rail',
		);
		const tag = requireElement(container.querySelector('[data-chat-agent-tags-tag-measure]'), 'tag');
		const observer = sharedSizeObserver(rail);
		const readTagWidth = vi.spyOn(tag, 'getBoundingClientRect');

		ResizeObserverHarness.emitBatch(observer, [
			{ target: rail, width: 100 },
			{ target: root, width: 80 },
		]);
		expect(readTagWidth).toHaveBeenCalledTimes(0);
		await animationFrame();
		expect(readTagWidth).toHaveBeenCalledTimes(1);

		ResizeObserverHarness.emitFrom(observer, root, 90);
		ResizeObserverHarness.emitFrom(observer, rail, 110);
		expect(readTagWidth).toHaveBeenCalledTimes(1);
		await animationFrame();
		expect(readTagWidth).toHaveBeenCalledTimes(2);
	});

	it('drops an unmounted card from a pending measurement', async () => {
		const first = render(ChatAgentTags, { agentId: 'claude', tags: ['one'], wrap: 'two-lines' });
		const second = render(ChatAgentTags, { agentId: 'claude', tags: ['two'], wrap: 'two-lines' });
		await Promise.resolve();
		const firstRoot = requireElement(first.container.querySelector('[data-slot="chat-agent-tags"]'), 'first root');
		const firstRail = requireElement(
			first.container.querySelector('[data-slot="chat-agent-tags-measurement"]'),
			'first rail',
		);
		const secondRoot = requireElement(second.container.querySelector('[data-slot="chat-agent-tags"]'), 'second root');
		const readFirstTag = vi.spyOn(
			requireElement(first.container.querySelector('[data-chat-agent-tags-tag-measure]'), 'first tag'),
			'getBoundingClientRect',
		);
		const readSecondTag = vi.spyOn(
			requireElement(second.container.querySelector('[data-chat-agent-tags-tag-measure]'), 'second tag'),
			'getBoundingClientRect',
		);
		const observer = sharedSizeObserver(secondRoot);

		ResizeObserverHarness.emit(firstRoot, 80);
		ResizeObserverHarness.emit(secondRoot, 80);
		first.unmount();

		expect(observer.observed.has(firstRoot)).toBe(false);
		expect(observer.observed.has(firstRail)).toBe(false);
		await animationFrame();
		expect(readFirstTag).toHaveBeenCalledTimes(0);
		expect(readSecondTag).toHaveBeenCalledTimes(1);
	});

	it('cancels the pending measurement when the last card unmounts', async () => {
		const { container, unmount } = render(ChatAgentTags, {
			agentId: 'claude',
			tags: ['one'],
			wrap: 'two-lines',
		});
		await Promise.resolve();
		const root = requireElement(container.querySelector('[data-slot="chat-agent-tags"]'), 'root');
		const observer = sharedSizeObserver(root);
		const frame = 123;
		const request = vi.spyOn(globalThis, 'requestAnimationFrame').mockReturnValue(frame);
		const cancel = vi.spyOn(globalThis, 'cancelAnimationFrame');
		try {
			ResizeObserverHarness.emit(root, 80);
			expect(request).toHaveBeenCalledOnce();

			unmount();

			expect(cancel).toHaveBeenCalledWith(frame);
			expect(observer.observed.size).toBe(0);
		} finally {
			request.mockRestore();
			cancel.mockRestore();
		}
	});

	it('retains fractional root width when measurement content resizes', async () => {
		const tags = [
			'customer-experience',
			'release-management',
			'frontend-platform',
			'production-support',
			'quality-assurance',
			'security-review',
			'urgent',
		];
		const { container } = render(ChatAgentTags, {
			agentId: 'claude',
			tags,
			tagLimit: 6,
			wrap: 'two-lines',
			onManageTags: vi.fn(),
		});
		await Promise.resolve();
		const root = container.querySelector<HTMLElement>('[data-slot="chat-agent-tags"]');
		const rail = container.querySelector<HTMLElement>('[data-slot="chat-agent-tags-measurement"]');
		const agentMeasure = container.querySelector<HTMLElement>(
			'[data-chat-agent-tags-agent-measure]',
		);
		if (!root || !rail || !agentMeasure) throw new Error('Expected tag measurement elements');

		Object.defineProperty(root, 'clientWidth', { value: 231 });
		agentMeasure.getBoundingClientRect = () => ({ width: 47.34375 }) as DOMRect;
		const tagWidths = [114.609375, 113.5, 97.890625, 116, 108, 92];
		for (const [index, element] of Array.from(
			container.querySelectorAll<HTMLElement>('[data-chat-agent-tags-tag-measure]'),
		).entries()) {
			element.getBoundingClientRect = () => ({ width: tagWidths[index] ?? 0 }) as DOMRect;
		}
		for (const element of container.querySelectorAll<HTMLElement>(
			'[data-chat-agent-tags-overflow-measure]',
		)) {
			element.getBoundingClientRect = () => ({ width: 11.40625 }) as DOMRect;
		}

		ResizeObserverHarness.emit(root, 230.5);
		await animationFrame();
		await tick();
		expect(within(root).getByRole('button', { name: '+5' })).toBeTruthy();

		ResizeObserverHarness.emit(rail, 600);
		await animationFrame();
		await tick();
		expect(within(root).getByRole('button', { name: '+5' })).toBeTruthy();
	});
});
