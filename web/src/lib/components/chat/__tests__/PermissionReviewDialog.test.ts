import { fireEvent, render, screen } from '@testing-library/svelte';
import { expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import { PermissionReviews } from '$lib/chat/conversation/permission-review.svelte.js';
import type { PermissionConfirmation } from '$shared/permission-review';
import PermissionReviewDialog from '../PermissionReviewDialog.svelte';

const source = {
	agentId: 'source',
	executorId: 'local',
	projectPath: '/first',
	model: 'one',
	apiProviderId: null,
	modelEndpointId: null,
	modelProtocol: null,
	providerRevision: null,
	permissionMode: 'default',
} as const;
const expected: PermissionConfirmation = {
	operation: 'switch',
	chatId: 'chat',
	requestId: 'request',
	agentOwnershipEpoch: 'epoch',
	source,
	target: {
		...source,
		agentId: 'amp',
		projectPath: '/second',
		permissionMode: 'bypassPermissions',
	},
};

function open(supportedModes: string[]) {
	const reviews = new PermissionReviews();
	render(PermissionReviewDialog, { reviews });
	const challenge = new ApiError(409, 'Review', 'PERMISSION_REVIEW_REQUIRED', undefined, false, {
		permissionReview: { confirmation: expected, supportedModes },
	});
	const send = vi.fn().mockRejectedValueOnce(challenge).mockResolvedValue('accepted');
	const result = reviews.submit({ expected, current: () => true, changeMode: true }, send);
	return { result, send };
}

it('shows both folders and cancels a bypass-only switch without a retry', async () => {
	const { result, send } = open(['bypassPermissions']);
	const cancelled = expect(result).rejects.toMatchObject({
		errorCode: 'PERMISSION_REVIEW_CANCELLED',
	});
	const dialog = await screen.findByRole('dialog');
	expect(dialog.textContent).toContain('/first');
	expect(dialog.textContent).toContain('/second');
	expect(screen.queryByRole('button', { name: /instead/ })).toBeNull();
	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
	await cancelled;
	expect(send).toHaveBeenCalledTimes(1);
});

it('selects the safer mode without attaching bypass approval', async () => {
	const { result, send } = open(['default', 'bypassPermissions']);
	await fireEvent.click(await screen.findByRole('button', { name: /Use Default instead/ }));
	await expect(result).resolves.toBe('accepted');
	expect(send).toHaveBeenLastCalledWith(
		{
			...expected,
			target: { ...expected.target, permissionMode: 'default' },
		},
		'default',
	);
});

it('approves the displayed destination once', async () => {
	const { result, send } = open(['bypassPermissions']);
	const approve = await screen.findByRole('button', {
		name: /Continue with amp using Bypass Permissions/,
	});
	await fireEvent.click(approve);
	await expect(result).resolves.toBe('accepted');
	expect(send).toHaveBeenCalledTimes(2);
	expect(send).toHaveBeenLastCalledWith(expected);
});
