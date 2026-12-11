import type { Attachment } from 'svelte/attachments';

export function retainedLayoutWidth(onWidth: (width: number) => void): Attachment<HTMLElement> {
	return (element) => {
		const report = (width: number) => {
			if (width > 0) onWidth(width);
		};
		report(element.clientWidth);
		if (typeof ResizeObserver === 'undefined') return;
		const observer = new ResizeObserver((entries) => {
			for (const entry of entries) report(entry.contentRect.width);
		});
		observer.observe(element);
		return () => observer.disconnect();
	};
}
