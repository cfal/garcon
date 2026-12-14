import type { Attachment } from 'svelte/attachments';

export function retainedLayoutWidth(onWidth: (width: number) => void): Attachment<HTMLElement> {
	return (element) => {
		const report = (width: number) => {
			if (width > 0) onWidth(width);
		};
		report(element.clientWidth);
		if (typeof ResizeObserver === 'undefined') return;
		let frame: number | null = null;
		let latest = 0;
		const observer = new ResizeObserver((entries) => {
			for (const entry of entries) latest = entry.contentRect.width;
			if (frame !== null) return;
			frame = requestAnimationFrame(() => {
				frame = null;
				report(latest);
			});
		});
		observer.observe(element);
		return () => {
			observer.disconnect();
			if (frame !== null) cancelAnimationFrame(frame);
		};
	};
}
