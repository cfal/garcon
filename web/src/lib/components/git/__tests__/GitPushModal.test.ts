import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import GitPushModal from '../GitPushModal.svelte';

afterEach(cleanup);

it('uses the selected remote and applies the same busy guard to keyboard and button', async () => {
	const props = {
		remotes: ['backup', 'origin'].map((name) => ({ name, url: `/repos/${name}` })),
		currentBranch: 'main',
		selectedRemote: 'origin',
		isPushing: false,
		onPush: vi.fn(),
		onClose: vi.fn(),
	};
	const view = render(GitPushModal, props);
	const dialog = await screen.findByRole('dialog', { name: 'Push to remote' });
	expect(dialog.textContent?.replace(/\s+/g, ' ')).toContain('Push main');
	const push = within(dialog).getByRole('button', { name: 'Push' });
	await fireEvent.click(push);
	expect(props.onPush).toHaveBeenCalledOnce();
	await fireEvent.click(within(dialog).getByRole('radio', { name: /backup/ }));
	const close = within(dialog).getByRole('button', { name: 'Close' });
	close.focus();
	await fireEvent.keyDown(close, { key: 'Enter', ctrlKey: true });
	expect(props.onPush).toHaveBeenCalledTimes(2);
	expect(props.onClose).not.toHaveBeenCalled();

	await view.rerender({ ...props, isPushing: true });
	expect(push.hasAttribute('disabled')).toBe(true);
	await fireEvent.keyDown(dialog, { key: 'Enter', metaKey: true });
	expect(props.onPush).toHaveBeenCalledTimes(2);
	await view.rerender({ ...props, currentBranch: '' });
	expect(push.hasAttribute('disabled')).toBe(true);
	await fireEvent.keyDown(dialog, { key: 'Enter', ctrlKey: true });
	expect(props.onPush).toHaveBeenCalledTimes(2);
	await fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }));
	expect(props.onClose).toHaveBeenCalledOnce();
});
