import { ApiError } from '$lib/api/client.js';

export function isExecutionControlAdmissionConflict(error: unknown): boolean {
	return (
		error instanceof ApiError
		&& error.retryable
		&& error.errorCode === 'SESSION_BUSY'
	);
}
