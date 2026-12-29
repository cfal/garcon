import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, expect, it, vi } from 'vitest';
import UserMessageAttachments from '../UserMessageAttachments.svelte';
import { readFileSync } from 'node:fs';

const thumbnailCss = readFileSync('src/lib/components/shared/inline-image-thumbnail.css', 'utf8');

const portrait = { name: 'portrait.png', data: 'data:image/png;base64,AAAA' };
const other = { name: 'other.png', data: 'data:image/png;base64,BBBB' };
const button = (name: string) => screen.getByRole('button', { name });

afterEach(() => {
	vi.restoreAllMocks();
});

it('wraps sized image buttons alongside selectable file chips', () => {
	render(UserMessageAttachments, {
		attachments: [portrait, other, { name: 'document.txt', data: 'data:text/plain;base64,AAAA' }],
	});
	const trigger = button('Open image portrait.png');
	expect(trigger.parentElement?.classList).toContain('flex-wrap');
	expect(trigger.classList).toContain('inline-image-thumbnail');
	expect(trigger.getAttribute('aria-haspopup')).toBe('dialog');
	const image = screen.getByAltText(portrait.name);
	for (const token of ['max-w-full', 'max-h-[var(--inline-image-max-height)]', 'object-contain', 'rounded-lg']) {
		expect(image.classList).toContain(token);
	}
	for (const [size, width, height] of [
		['', '640px', '320px'], ['small', '320px', '180px'],
		['large', '960px', '480px'], ['full', '100%', 'none'],
	]) {
		const selector = size ? `html[data-inline-image-thumbnail-size='${size}'] ` : '';
		const rule = thumbnailCss.split(selector + '.inline-image-thumbnail {')[1].split('}')[0];
		expect(rule).toContain('--inline-image-max-width: ' + width);
		expect(rule).toContain('--inline-image-max-height: ' + height);
	}
	expect(screen.getByText('document.txt').closest('.user-message-attachment')).toBeTruthy();
	expect(screen.getAllByRole('button')).toHaveLength(2);
});

it('isolates gestures without cancelling native image actions and supplies a fallback name', async () => {
	const { container } = render(UserMessageAttachments, { attachments: [{ ...portrait, name: ' ' }] });
	const parent = vi.fn();
	container.addEventListener('pointerdown', parent);
	const context = new MouseEvent('contextmenu', { bubbles: true, cancelable: true });
	const stop = vi.spyOn(context, 'stopPropagation');
	const trigger = button('Open image Image attachment');
	await fireEvent.pointerDown(trigger);
	expect(await fireEvent(trigger, context)).toBe(true);
	expect(stop).toHaveBeenCalled();
	expect(parent).not.toHaveBeenCalled();
	await fireEvent.click(trigger);
	expect(screen.getByRole('dialog', { name: 'Image attachment' })).toBeTruthy();
});

it('fits loaded portrait dimensions, zooms and returns focus to the originating thumbnail', async () => {
	vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(800);
	vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(548);
	render(UserMessageAttachments, { attachments: [other, portrait] });
	const trigger = button('Open image portrait.png');
	await fireEvent.click(trigger);
	const image = screen.getByRole('dialog').querySelector('img')!;
	expect(image.getAttribute('draggable')).toBe('false');
	Object.defineProperties(image, { naturalWidth: { value: 920 }, naturalHeight: { value: 2000 } });
	await fireEvent.load(image);
	const stage = image.parentElement!;
	expect(stage.style.height).toBe('500px');
	expect(stage.style.width).toBe('230px');
	await fireEvent.click(button('Zoom in (+)'));
	expect(stage.style.height).toBe('1000px');
	await fireEvent.click(button('Zoom out (-)'));
	expect(stage.style.height).toBe('500px');
	await fireEvent.click(button('Zoom in (+)'));
	await fireEvent.click(button('Fit to window (0)'));
	expect(screen.getByText('25%')).toBeTruthy();
	await fireEvent.click(button('Close (Escape)'));
	await waitFor(() => expect(document.activeElement).toBe(trigger));
});

it('retains a reopened viewer separately and releases when the image disappears', async () => {
	const first = vi.fn();
	const second = vi.fn();
	let close!: () => void;
	const acquireTransientActivity = vi.fn((dismiss: () => void) => {
		close = dismiss;
		return first;
	});
	const view = render(UserMessageAttachments, { attachments: [portrait], acquireTransientActivity });
	const trigger = button('Open image portrait.png');
	await fireEvent.click(trigger);
	expect(first).not.toHaveBeenCalled();
	acquireTransientActivity.mockReturnValueOnce(second);
	close();
	trigger.click();
	await waitFor(() => expect(first).toHaveBeenCalledOnce());
	expect(second).not.toHaveBeenCalled();
	expect(screen.getByRole('dialog')).toBeTruthy();
	await view.rerender({ attachments: [other] });
	await tick();
	expect(screen.queryByRole('dialog')).toBeNull();
	expect(second).toHaveBeenCalledOnce();
});

it('releases on destroy and immediately fits a cached image', async () => {
	vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(800);
	vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(548);
	vi.spyOn(HTMLImageElement.prototype, 'complete', 'get').mockReturnValue(true);
	vi.spyOn(HTMLImageElement.prototype, 'naturalWidth', 'get').mockReturnValue(920);
	vi.spyOn(HTMLImageElement.prototype, 'naturalHeight', 'get').mockReturnValue(2000);
	const release = vi.fn();
	const view = render(UserMessageAttachments, {
		attachments: [portrait], acquireTransientActivity: () => release,
	});
	await fireEvent.click(button('Open image portrait.png'));
	expect(screen.getByText('25%')).toBeTruthy();
	view.unmount();
	expect(release).toHaveBeenCalledOnce();
});
