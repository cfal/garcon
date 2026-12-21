import { untrack } from 'svelte';
import { observeFontChanges } from '$lib/theme/fonts.js';
import type { Attachment } from 'svelte/attachments';
import type { HTMLTextareaAttributes } from 'svelte/elements';

function fitTextareaToContent(target: HTMLTextAreaElement): void {
	if (target.getClientRects().length === 0) return;
	const { width, marginBottom, overflowY } = target.style;
	const scrollTop = target.scrollTop;
	const styles = getComputedStyle(target);
	const borders =
		styles.boxSizing === 'border-box'
			? (Number.parseFloat(styles.borderTopWidth) || 0) +
				(Number.parseFloat(styles.borderBottomWidth) || 0)
			: 0;
	target.style.width = styles.width;
	target.style.marginBottom = `calc(${styles.marginBottom} + ${target.offsetHeight}px)`;
	target.style.overflowY = 'hidden';
	target.style.height = 'auto';
	target.style.height = `${target.scrollHeight + borders}px`;
	target.style.overflowY = overflowY;
	target.style.marginBottom = marginBottom;
	target.style.width = width;
	target.scrollTop = scrollTop;
}

export function contentSizedTextarea(
	getValue: () => HTMLTextareaAttributes['value'],
	isVisible: () => boolean = () => true,
): Attachment<HTMLTextAreaElement> {
	return (target) => {
		const initialHeight = target.style.height;
		let width = -1;
		let frame: number | null = null;
		function scheduleResize(): void {
			if (frame !== null || !isVisible()) return;
			frame = requestAnimationFrame(() => {
				frame = null;
				if (isVisible()) fitTextareaToContent(target);
			});
		}
		$effect(() => {
			if (!isVisible()) return;
			getValue();
			untrack(() => fitTextareaToContent(target));
		});
		const observer = new ResizeObserver(([entry]) => {
			if (!entry || entry.contentRect.width === width) return;
			width = entry.contentRect.width;
			scheduleResize();
		});
		observer.observe(target);
		window.addEventListener('resize', scheduleResize);
		const stopObservingFonts = observeFontChanges(target.ownerDocument, scheduleResize, [
			'data-theme-appearance',
			'data-interface-font',
			'data-interface-font-size',
		]);
		return () => {
			observer.disconnect();
			stopObservingFonts();
			window.removeEventListener('resize', scheduleResize);
			if (frame !== null) cancelAnimationFrame(frame);
			target.style.height = initialHeight;
		};
	};
}
