import { apiPost, type ApiFetchOptions } from './client.js';
import {
	normalizeExpandPreambleResponse,
	type ExpandPreambleRequest,
	type ExpandPreambleResponse,
} from '$shared/preambles';

export async function expandPreamble(
	request: ExpandPreambleRequest,
	options?: ApiFetchOptions,
): Promise<ExpandPreambleResponse> {
	const response = normalizeExpandPreambleResponse(
		await apiPost<unknown>('/api/v1/preambles/expand', request, options),
	);
	if (!response) throw new Error('Invalid preamble expansion response');
	return response;
}
